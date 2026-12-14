//! Turns the config into what to do on this machine: press a key, run a command, or
//! nothing (with the reason), and presses keys through a small virtual keyboard.

use crate::action::command;
use crate::catalog::{self, Way};
use crate::config::{Config, Once, Pair};
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode};
use std::collections::HashSet;
use std::io;

#[derive(Clone, Debug, PartialEq)]
pub enum Exec {
    Key(KeyCode),
    Cmd(String),
    Unavailable(String),
}

impl Exec {
    pub fn describe(&self) -> String {
        match self {
            Exec::Key(k) => format!("presses {k:?}"),
            Exec::Cmd(c) => format!("runs `{c}`"),
            Exec::Unavailable(why) => format!("unavailable: {why}"),
        }
    }
}

/// What the machine offers: the compositor, its key binds, and the tools on PATH.
#[derive(Default)]
pub struct Env {
    pub hyprland: bool,
    /// Keys bound without modifiers in Hyprland, by XF86 name.
    pub bound: HashSet<String>,
    pub tools: HashSet<String>,
}

pub fn on_path(program: &str) -> bool {
    command("sh")
        .args(["-c", "command -v \"$1\" >/dev/null", "sh", program])
        .status()
        .is_ok_and(|s| s.success())
}

/// The running Hyprland instance: `$HYPRLAND_INSTANCE_SIGNATURE` if its socket exists,
/// else the newest instance in `$XDG_RUNTIME_DIR/hypr`. Services started before the
/// compositor exported its environment, or kept across a Hyprland restart, need the
/// second case.
fn hyprland_instance() -> Option<String> {
    let dir = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("hypr");
    let alive = |sig: &str| dir.join(sig).join(".socket.sock").exists();
    if let Some(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .ok()
        .filter(|s| alive(s))
    {
        return Some(sig);
    }
    let newest = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .filter(|e| alive(&e.file_name().to_string_lossy()))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())?;
    Some(newest.file_name().to_string_lossy().into_owned())
}

/// Names of the keys bound with no modifier, from `hyprctl binds -j`.
fn parse_binds(json: &str) -> HashSet<String> {
    let Ok(serde_json::Value::Array(binds)) = serde_json::from_str(json) else {
        return HashSet::new();
    };
    binds
        .iter()
        .filter(|b| b["modmask"].as_u64() == Some(0))
        .filter_map(|b| b["key"].as_str().map(str::to_string))
        .collect()
}

pub fn detect() -> Env {
    let instance = hyprland_instance();
    if let Some(sig) = &instance
        && std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().as_ref() != Some(sig)
    {
        // So hyprctl, here and in commands, reaches the running instance.
        // SAFETY: called from the main thread before any other thread exists.
        unsafe { std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", sig) };
    }
    let hyprland = instance.is_some();
    let bound = if hyprland {
        // A hung hyprctl must not stall the daemon.
        command("timeout")
            .args(["2", "hyprctl", "binds", "-j"])
            .output()
            .map(|o| parse_binds(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default()
    } else {
        HashSet::new()
    };
    let tools = catalog::fallback_tools()
        .into_iter()
        .filter(|t| on_path(t))
        .map(|t| t.to_string())
        .collect();
    Env {
        hyprland,
        bound,
        tools,
    }
}

/// How to perform one direction of a built-in action here.
///
/// Outside Hyprland the key is pressed: desktops handle media keys themselves. On
/// Hyprland the key is pressed only if the user bound it, as their keyboard keys then do
/// the same thing; otherwise the fallback command runs.
pub fn resolve(env: &Env, way: Way) -> Exec {
    if let Some(key) = way.key
        && (!env.hyprland || env.bound.contains(key.xf86))
    {
        return Exec::Key(key.code);
    }
    if !env.hyprland {
        return Exec::Unavailable("only built in on Hyprland: use a command here".into());
    }
    // Keys with no fallback (Caps Lock, Print…) act by themselves: press them anyway.
    if let (Some(key), None) = (way.key, way.fallback) {
        return Exec::Key(key.code);
    }
    match (way.fallback, way.key) {
        (Some(f), _) if env.tools.contains(f.needs) => Exec::Cmd(f.cmd.to_string()),
        (Some(f), Some(k)) => Exec::Unavailable(format!(
            "{} is not bound in Hyprland and {} is not installed",
            k.xf86, f.needs
        )),
        (Some(f), None) => Exec::Unavailable(format!("{} is not installed", f.needs)),
        (None, _) => Exec::Unavailable("no way to run it here".into()),
    }
}

pub struct ZonePlan {
    pub up: Exec,
    pub down: Exec,
    pub tap: Option<Exec>,
    pub hold: Option<Exec>,
    pub swipe_in: Option<Exec>,
}

#[derive(Debug, PartialEq)]
pub struct CornerPlan {
    pub tap: Option<Exec>,
    pub hold: Option<Exec>,
}

/// What every gesture of the config does on this machine.
pub struct Plan {
    pub zones: Vec<ZonePlan>,
    pub corners: Vec<CornerPlan>,
    /// The config uses a built-in action. The virtual keyboard is then made at once,
    /// even if every key is currently resolved to a command: a reload may switch to keys,
    /// and a keyboard made at that moment would miss its first presses.
    pub has_actions: bool,
}

fn once(env: &Env, o: &Once) -> Exec {
    match o {
        Once::Action(a) => resolve(env, a.way()),
        Once::Cmd(c) => Exec::Cmd(c.clone()),
    }
}

impl Plan {
    pub fn new(cfg: &Config, env: &Env) -> Plan {
        let zones = cfg
            .zones
            .iter()
            .map(|z| {
                let (up, down) = match z.pair() {
                    Pair::Action(a) => {
                        let (up, down) = a.ways();
                        (resolve(env, up), resolve(env, down))
                    }
                    Pair::Cmd { up, down } => (Exec::Cmd(up), Exec::Cmd(down)),
                };
                ZonePlan {
                    up,
                    down,
                    tap: z.tap().map(|o| once(env, &o)),
                    hold: z.hold().map(|o| once(env, &o)),
                    swipe_in: z.swipe_in().map(|o| once(env, &o)),
                }
            })
            .collect();
        let corners = cfg
            .corners
            .iter()
            .map(|c| CornerPlan {
                tap: c.tap().map(|o| once(env, &o)),
                hold: c.hold().map(|o| once(env, &o)),
            })
            .collect();
        let is_action = |o: Option<Once>| matches!(o, Some(Once::Action(_)));
        let has_actions = cfg.zones.iter().any(|z| {
            matches!(z.pair(), Pair::Action(_))
                || is_action(z.tap())
                || is_action(z.hold())
                || is_action(z.swipe_in())
        }) || cfg
            .corners
            .iter()
            .any(|c| is_action(c.tap()) || is_action(c.hold()));
        Plan {
            zones,
            corners,
            has_actions,
        }
    }

    /// Every exec in the plan, labelled, for `doctor` and `--debug`.
    pub fn describe(&self, cfg: &Config) -> Vec<(String, &Exec)> {
        let mut out = Vec::new();
        for (i, (z, p)) in cfg.zones.iter().zip(&self.zones).enumerate() {
            let edge = crate::daemon::edge_name(z.edge);
            let name = match z.pair() {
                Pair::Action(a) => a.name().to_string(),
                Pair::Cmd { .. } => "commands".into(),
            };
            out.push((format!("zone[{i}] {edge} {name} up"), &p.up));
            out.push((format!("zone[{i}] {edge} {name} down"), &p.down));
            for (what, e) in [
                ("tap", &p.tap),
                ("hold", &p.hold),
                ("swipe_in", &p.swipe_in),
            ] {
                if let Some(e) = e {
                    out.push((format!("zone[{i}] {edge} {what}"), e));
                }
            }
        }
        for (i, (c, p)) in cfg.corners.iter().zip(&self.corners).enumerate() {
            for (what, e) in [("tap", &p.tap), ("hold", &p.hold)] {
                if let Some(e) = e {
                    out.push((format!("corner[{i}] {:?} {what}", c.position), e));
                }
            }
        }
        out
    }
}

/// A virtual keyboard with only the media keys of the catalog.
pub struct Keyboard(VirtualDevice);

impl Keyboard {
    pub fn new() -> io::Result<Keyboard> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for k in catalog::all_keys() {
            keys.insert(k);
        }
        let dev = VirtualDevice::builder()?
            .name("touchrail media keys")
            .input_id(InputId::new(BusType::BUS_VIRTUAL, 0, 0, 1))
            .with_keys(&keys)?
            .build()?;
        Ok(Keyboard(dev))
    }

    /// Press and release `key`, `times` times.
    pub fn press(&mut self, key: KeyCode, times: u32) -> io::Result<()> {
        for _ in 0..times {
            self.0
                .emit(&[InputEvent::new(EventType::KEY.0, key.0, 1)])?;
            self.0
                .emit(&[InputEvent::new(EventType::KEY.0, key.0, 0)])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{OnceAction, PairAction};

    fn env(hyprland: bool, bound: &[&str], tools: &[&str]) -> Env {
        Env {
            hyprland,
            bound: bound.iter().map(|s| s.to_string()).collect(),
            tools: tools.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn other_desktops_press_the_media_key() {
        let e = env(false, &[], &[]);
        let (up, down) = PairAction::Volume.ways();
        assert_eq!(resolve(&e, up), Exec::Key(KeyCode::KEY_VOLUMEUP));
        assert_eq!(resolve(&e, down), Exec::Key(KeyCode::KEY_VOLUMEDOWN));
        assert_eq!(
            resolve(&e, OnceAction::Mute.way()),
            Exec::Key(KeyCode::KEY_MUTE)
        );
    }

    #[test]
    fn hyprland_presses_bound_keys_and_runs_commands_for_the_rest() {
        let e = env(true, &["XF86AudioRaiseVolume"], &["wpctl"]);
        let (up, down) = PairAction::Volume.ways();
        assert_eq!(resolve(&e, up), Exec::Key(KeyCode::KEY_VOLUMEUP));
        assert!(matches!(resolve(&e, down), Exec::Cmd(c) if c.starts_with("wpctl")));
        let (bright, _) = PairAction::Brightness.ways();
        assert!(matches!(resolve(&e, bright), Exec::Unavailable(w) if w.contains("brightnessctl")));
    }

    #[test]
    fn lock_keys_are_pressed_on_hyprland_even_unbound() {
        let e = env(true, &[], &[]);
        assert_eq!(
            resolve(&e, OnceAction::CapsLock.way()),
            Exec::Key(KeyCode::KEY_CAPSLOCK)
        );
        let kbd = resolve(
            &env(true, &[], &["brightnessctl"]),
            OnceAction::KeyboardBacklightToggle.way(),
        );
        assert!(matches!(kbd, Exec::Cmd(c) if c.contains("kbd_backlight")));
    }

    #[test]
    fn workspace_is_built_in_only_on_hyprland() {
        let (next, _) = PairAction::Workspace.ways();
        assert!(matches!(
            resolve(&env(false, &[], &["hyprctl"]), next),
            Exec::Unavailable(_)
        ));
        let on_hypr = resolve(&env(true, &[], &["hyprctl"]), next);
        assert!(matches!(on_hypr, Exec::Cmd(c) if c.contains("dispatch workspace")));
    }

    #[test]
    fn reads_unmodified_binds_from_hyprctl_json() {
        let json = r#"[{"modmask":0,"key":"XF86AudioMute"},
                       {"modmask":4,"key":"XF86AudioRaiseVolume"},
                       {"modmask":0,"key":"XF86MonBrightnessUp"}]"#;
        let b = parse_binds(json);
        assert!(b.contains("XF86AudioMute") && b.contains("XF86MonBrightnessUp"));
        assert!(
            !b.contains("XF86AudioRaiseVolume"),
            "Ctrl+key is not the key"
        );
        assert!(parse_binds("not json").is_empty());
    }

    #[test]
    fn plan_keeps_commands_and_resolves_actions() {
        let cfg = Config::parse(
            "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
             action = \"volume\"\ncmd_tap = \"t\"\n\
             [[corner]]\nposition = \"top-left\"\ntap = \"play_pause\"\n",
        )
        .unwrap();
        let p = Plan::new(&cfg, &env(false, &[], &[]));
        assert_eq!(p.zones[0].up, Exec::Key(KeyCode::KEY_VOLUMEUP));
        assert_eq!(p.zones[0].tap, Some(Exec::Cmd("t".into())));
        assert_eq!(
            p.corners,
            vec![CornerPlan {
                tap: Some(Exec::Key(KeyCode::KEY_PLAYPAUSE)),
                hold: None
            }]
        );
        assert!(p.has_actions);
        assert_eq!(p.describe(&cfg).len(), 4);
    }
}
