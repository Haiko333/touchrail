//! Turns the config into what to do on this machine: press a key, run a command, or
//! nothing (with the reason), and presses keys through a small virtual keyboard.

use crate::action::command;
use crate::catalog::{self, Desktop, Way};
use crate::config::{Config, Once, Pair};
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode};
use std::collections::HashSet;
use std::io;

#[derive(Clone, Debug, PartialEq)]
pub enum Exec {
    /// Keys pressed together, modifiers first.
    Keys(&'static [KeyCode]),
    Cmd(String),
    Unavailable(String),
}

impl Exec {
    pub fn describe(&self) -> String {
        match self {
            Exec::Keys(k) => format!("presses {}", keys_name(k)),
            Exec::Cmd(c) => format!("runs `{c}`"),
            Exec::Unavailable(why) => format!("unavailable: {why}"),
        }
    }
}

/// `KEY_LEFTMETA+KEY_PAGEDOWN`.
pub fn keys_name(keys: &[KeyCode]) -> String {
    let names: Vec<String> = keys.iter().map(|k| format!("{k:?}")).collect();
    names.join("+")
}

/// What the machine offers: the desktop, its key binds, and the tools on PATH.
#[derive(Default)]
pub struct Env {
    pub desktop: Desktop,
    /// On compositors that do nothing with an unbound media key (Hyprland, Sway, niri):
    /// the keys bound without modifiers, by name. `None` where the desktop handles
    /// media keys by itself.
    pub bound: Option<HashSet<String>>,
    pub tools: HashSet<String>,
}

impl Env {
    /// How many media keys the compositor binds, where that decides how actions run.
    pub fn bound_media_keys(&self) -> Option<usize> {
        let bound = self.bound.as_ref()?;
        Some(bound.iter().filter(|k| k.starts_with("XF86")).count())
    }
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

/// The newest live socket in `$XDG_RUNTIME_DIR` named `<prefix>…<suffix>`, or `$var` if
/// it is live. A crashed compositor leaves its socket behind, hence the connect test.
fn compositor_socket(var: &str, prefix: &str) -> Option<std::path::PathBuf> {
    let live = |p: &std::path::Path| std::os::unix::net::UnixStream::connect(p).is_ok();
    if let Some(p) = std::env::var_os(var).map(std::path::PathBuf::from)
        && live(&p)
    {
        return Some(p);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.starts_with(prefix) && n.ends_with(".sock")
        })
        .filter_map(|e| Some((e.metadata().and_then(|m| m.modified()).ok()?, e.path())))
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, p)| p).find(|p| live(p))
}

/// Point `var` at `value`, so commands run by the daemon reach the same compositor.
fn export(var: &str, value: &std::ffi::OsStr) {
    if std::env::var_os(var).as_deref() != Some(value) {
        // SAFETY: called from the main thread before any other thread exists.
        unsafe { std::env::set_var(var, value) };
    }
}

/// KDE and GNOME, from `$XDG_CURRENT_DESKTOP` (`KDE`, `ubuntu:GNOME`…) or
/// `$XDG_SESSION_DESKTOP` (`plasma`, `gnome`).
fn desktop_from_name(name: &str) -> Desktop {
    let has = |want: &str| name.split(':').any(|n| n.eq_ignore_ascii_case(want));
    if has("KDE") || has("plasma") {
        Desktop::Kde
    } else if has("GNOME") {
        Desktop::Gnome
    } else {
        Desktop::Other
    }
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

/// Keys bound with no modifier in Sway's default mode: `bindsym [--flags] KEY command`
/// at the top level, or `KEY command` inside a top-level `bindsym {` block. Binds inside
/// `mode "…" {` only work in that mode, so they do not count.
fn parse_sway_binds(config: &str) -> HashSet<String> {
    // One entry per open block: whether it is a `bindsym {` block.
    let mut blocks: Vec<bool> = Vec::new();
    let mut keys = HashSet::new();
    for line in config.lines().map(str::trim) {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('}') {
            blocks.pop();
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or_default();
        if line.ends_with('{') {
            blocks.push(first == "bindsym");
            continue;
        }
        // Words before the key: `bindsym` at the top level, none inside a bindsym block.
        let skip = match blocks[..] {
            [] if first == "bindsym" => 1,
            [true] => 0,
            _ => continue,
        };
        if let Some(key) = line
            .split_whitespace()
            .skip(skip)
            .find(|w| !w.starts_with("--"))
            && !key.contains('+')
        {
            keys.insert(key.to_string());
        }
    }
    keys
}

/// Every config text in `swaymsg -t get_config -r`, included files too (Sway 1.10+).
fn sway_config_texts(json: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return String::new();
    };
    let mut texts = vec![v["config"].as_str().unwrap_or_default()];
    if let Some(included) = v["included_configs"].as_array() {
        texts.extend(included.iter().filter_map(|c| c["raw_contents"].as_str()));
    }
    texts.join("\n")
}

/// Keys bound with no modifier in a niri config: `KEY [properties] { action; }` lines.
fn parse_niri_binds(config: &str) -> HashSet<String> {
    config
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|w| !w.starts_with("//") && !w.contains('+'))
        .map(|w| w.trim_end_matches('{').to_string())
        .collect()
}

/// The config niri loads: `$NIRI_CONFIG`, the user's, or the system-wide one.
fn niri_config() -> String {
    let user = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))
        .map(|base| base.join("niri/config.kdl"));
    let candidates = [
        std::env::var_os("NIRI_CONFIG").map(std::path::PathBuf::from),
        user,
        Some("/etc/niri/config.kdl".into()),
    ];
    candidates
        .into_iter()
        .flatten()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

/// Output of `program args`, given 2 s at most: a hung compositor must not stall the daemon.
fn output(program: &str, args: &[&str]) -> String {
    command("timeout")
        .arg("2")
        .arg(program)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// The desktop, and on compositors that need binds for media keys, the keys bound.
fn detect_desktop() -> (Desktop, Option<HashSet<String>>) {
    if let Some(sig) = hyprland_instance() {
        // So hyprctl, here and in commands, reaches the running instance.
        export("HYPRLAND_INSTANCE_SIGNATURE", sig.as_ref());
        let binds = parse_binds(&output("hyprctl", &["binds", "-j"]));
        return (Desktop::Hyprland, Some(binds));
    }
    if let Some(sock) = compositor_socket("SWAYSOCK", "sway-ipc.") {
        export("SWAYSOCK", sock.as_os_str());
        let config = sway_config_texts(&output("swaymsg", &["-t", "get_config", "-r"]));
        return (Desktop::Sway, Some(parse_sway_binds(&config)));
    }
    if let Some(sock) = compositor_socket("NIRI_SOCKET", "niri.") {
        export("NIRI_SOCKET", sock.as_os_str());
        return (Desktop::Niri, Some(parse_niri_binds(&niri_config())));
    }
    // A service started without the session's environment may only have the second.
    let desktop = ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP"]
        .into_iter()
        .map(|var| desktop_from_name(&std::env::var(var).unwrap_or_default()))
        .find(|&d| d != Desktop::Other)
        .unwrap_or(Desktop::Other);
    (desktop, None)
}

pub fn detect() -> Env {
    let (desktop, bound) = detect_desktop();
    let tools = catalog::fallback_tools()
        .into_iter()
        .filter(|t| on_path(t))
        .map(|t| t.to_string())
        .collect();
    Env {
        desktop,
        bound,
        tools,
    }
}

/// How to perform one direction of a built-in action here.
///
/// KDE, GNOME and most desktops handle media keys themselves: the key is pressed. On
/// Hyprland, Sway and niri the key is pressed only if the user bound it, as their keyboard
/// keys then do the same thing; otherwise the fallback command runs.
pub fn resolve(env: &Env, way: Way) -> Exec {
    if let Some(key) = way.key
        && env.bound.as_ref().is_none_or(|b| b.contains(key.name))
    {
        return Exec::Keys(key.codes);
    }
    // Keys with no fallback (Caps Lock, Print…) act by themselves: press them anyway.
    if let (Some(key), None) = (way.key, way.fallback) {
        return Exec::Keys(key.codes);
    }
    let desktop = env.desktop.name();
    match (way.fallback, way.key) {
        (Some(f), _) if env.tools.contains(f.needs) => Exec::Cmd(f.cmd.to_string()),
        (Some(f), Some(k)) => Exec::Unavailable(format!(
            "{} is not bound in {desktop} and {} is not installed",
            k.name, f.needs
        )),
        (Some(f), None) => Exec::Unavailable(format!("{} is not installed", f.needs)),
        (None, _) => Exec::Unavailable(format!(
            "not built in on {desktop} (Hyprland, Sway, niri, KDE and GNOME have it): use a command here"
        )),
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
    pub double_tap: Option<Exec>,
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
                        let (up, down) = a.ways(env.desktop);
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
                double_tap: c.double_tap().map(|o| once(env, &o)),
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
            .any(|c| is_action(c.tap()) || is_action(c.hold()) || is_action(c.double_tap()));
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
            for (what, e) in [
                ("tap", &p.tap),
                ("hold", &p.hold),
                ("double_tap", &p.double_tap),
            ] {
                if let Some(e) = e {
                    out.push((format!("corner[{i}] {:?} {what}", c.position), e));
                }
            }
        }
        out
    }
}

/// A virtual keyboard with only the keys of the catalog.
pub struct Keyboard(VirtualDevice);

impl Keyboard {
    pub fn new() -> io::Result<Keyboard> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for k in catalog::all_keys() {
            keys.insert(k);
        }
        let dev = VirtualDevice::builder()?
            .name(crate::device::MEDIA_KEYS_NAME)
            .input_id(InputId::new(BusType::BUS_VIRTUAL, 0, 0, 1))
            .with_keys(&keys)?
            .build()?;
        Ok(Keyboard(dev))
    }

    /// Press `keys` together and release them in reverse order, `times` times.
    pub fn press(&mut self, keys: &[KeyCode], times: u32) -> io::Result<()> {
        let event = |k: &KeyCode, value| InputEvent::new(EventType::KEY.0, k.0, value);
        for _ in 0..times {
            let down = keys.iter().try_for_each(|k| self.0.emit(&[event(k, 1)]));
            // Release even after a failed press: a modifier left down (Super for GNOME's
            // workspace chord) would change every key typed afterwards.
            let up = keys
                .iter()
                .rev()
                .map(|k| self.0.emit(&[event(k, 0)]))
                .fold(Ok(()), Result::and);
            down.and(up)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{OnceAction, PairAction};

    /// `bound`: `None` on desktops that handle media keys themselves.
    fn env(desktop: Desktop, bound: Option<&[&str]>, tools: &[&str]) -> Env {
        Env {
            desktop,
            bound: bound.map(|b| b.iter().map(|s| s.to_string()).collect()),
            tools: tools.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn workspace(e: &Env) -> (Exec, Exec) {
        let (next, previous) = PairAction::Workspace.ways(e.desktop);
        (resolve(e, next), resolve(e, previous))
    }

    #[test]
    fn kde_gnome_and_other_desktops_press_the_media_key() {
        for d in [Desktop::Kde, Desktop::Gnome, Desktop::Other] {
            let e = env(d, None, &[]);
            let (up, down) = PairAction::Volume.ways(d);
            assert_eq!(resolve(&e, up), Exec::Keys(&[KeyCode::KEY_VOLUMEUP]));
            assert_eq!(resolve(&e, down), Exec::Keys(&[KeyCode::KEY_VOLUMEDOWN]));
            assert_eq!(
                resolve(&e, OnceAction::Mute.way()),
                Exec::Keys(&[KeyCode::KEY_MUTE])
            );
        }
    }

    #[test]
    fn compositors_press_bound_keys_and_run_commands_for_the_rest() {
        for d in [Desktop::Hyprland, Desktop::Sway, Desktop::Niri] {
            let e = env(d, Some(&["XF86AudioRaiseVolume"]), &["wpctl"]);
            let (up, down) = PairAction::Volume.ways(d);
            assert_eq!(resolve(&e, up), Exec::Keys(&[KeyCode::KEY_VOLUMEUP]));
            assert!(matches!(resolve(&e, down), Exec::Cmd(c) if c.starts_with("wpctl")));
            let (bright, _) = PairAction::Brightness.ways(d);
            let why = format!("not bound in {}", d.name());
            assert!(
                matches!(resolve(&e, bright), Exec::Unavailable(w) if w.contains("brightnessctl") && w.contains(&why))
            );
        }
    }

    #[test]
    fn lock_keys_are_pressed_even_unbound() {
        let e = env(Desktop::Sway, Some(&[]), &[]);
        assert_eq!(
            resolve(&e, OnceAction::CapsLock.way()),
            Exec::Keys(&[KeyCode::KEY_CAPSLOCK])
        );
        let kbd = resolve(
            &env(Desktop::Hyprland, Some(&[]), &["brightnessctl"]),
            OnceAction::KeyboardBacklightToggle.way(),
        );
        assert!(matches!(kbd, Exec::Cmd(c) if c.contains("kbd_backlight")));
    }

    #[test]
    fn workspace_runs_each_desktops_own_way() {
        let all = ["hyprctl", "swaymsg", "niri", "dbus-send"];
        let (next, _) = workspace(&env(Desktop::Hyprland, Some(&[]), &all));
        assert!(matches!(next, Exec::Cmd(c) if c.contains("dispatch workspace")));
        let (next, prev) = workspace(&env(Desktop::Sway, Some(&[]), &all));
        assert_eq!(
            next,
            Exec::Cmd("swaymsg -q workspace next_on_output".into())
        );
        assert_eq!(
            prev,
            Exec::Cmd("swaymsg -q workspace prev_on_output".into())
        );
        let (next, _) = workspace(&env(Desktop::Niri, Some(&[]), &all));
        assert_eq!(
            next,
            Exec::Cmd("niri msg action focus-workspace-down".into())
        );
        let (next, prev) = workspace(&env(Desktop::Kde, None, &all));
        assert!(matches!(next, Exec::Cmd(c) if c.contains("Switch to Next Desktop")));
        assert!(matches!(prev, Exec::Cmd(c) if c.contains("Switch to Previous Desktop")));
        let (next, _) = workspace(&env(Desktop::Gnome, None, &[]));
        assert_eq!(
            next,
            Exec::Keys(&[KeyCode::KEY_LEFTMETA, KeyCode::KEY_PAGEDOWN])
        );
        let (next, _) = workspace(&env(Desktop::Other, None, &all));
        assert!(matches!(next, Exec::Unavailable(w) if w.contains("use a command")));
        let (next, _) = workspace(&env(Desktop::Kde, None, &[]));
        assert!(matches!(next, Exec::Unavailable(w) if w.contains("dbus-send")));
    }

    #[test]
    fn names_kde_and_gnome_from_xdg_current_desktop() {
        assert_eq!(desktop_from_name("KDE"), Desktop::Kde);
        assert_eq!(desktop_from_name("ubuntu:GNOME"), Desktop::Gnome);
        assert_eq!(desktop_from_name("GNOME-Classic:GNOME"), Desktop::Gnome);
        assert_eq!(desktop_from_name("plasma"), Desktop::Kde);
        assert_eq!(desktop_from_name("XFCE"), Desktop::Other);
        assert_eq!(desktop_from_name(""), Desktop::Other);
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
    fn reads_unmodified_binds_from_sway_config() {
        let config = "set $mod Mod4\n\
                      bindsym --locked XF86AudioRaiseVolume exec wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+\n\
                      \tbindsym XF86AudioMute exec wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle\n\
                      bindsym $mod+XF86AudioLowerVolume exec true\n\
                      # bindsym XF86AudioNext exec playerctl next\n";
        let b = parse_sway_binds(config);
        assert!(b.contains("XF86AudioRaiseVolume") && b.contains("XF86AudioMute"));
        assert!(!b.contains("XF86AudioLowerVolume") && !b.contains("XF86AudioNext"));
    }

    #[test]
    fn sway_binds_in_a_mode_do_not_count_but_bindsym_blocks_do() {
        let config = "mode \"resize\" {\n\
                      \tbindsym XF86AudioMute exec a\n\
                      \tbindsym Left resize shrink width 10px\n\
                      }\n\
                      bindsym --locked {\n\
                      \tXF86AudioNext exec b\n\
                      \t$mod+XF86AudioPrev exec c\n\
                      }\n\
                      bindsym XF86AudioPlay exec d\n";
        let b = parse_sway_binds(config);
        assert!(b.contains("XF86AudioNext") && b.contains("XF86AudioPlay"));
        assert!(!b.contains("XF86AudioMute") && !b.contains("Left"), "{b:?}");
        assert!(!b.contains("XF86AudioPrev"));
    }

    #[test]
    fn sway_includes_count_too() {
        let json = r#"{"config":"bindsym XF86AudioMute exec a\ninclude extra",
                       "included_configs":[{"path":"extra","raw_contents":"bindsym XF86AudioNext exec b"}]}"#;
        let b = parse_sway_binds(&sway_config_texts(json));
        assert!(b.contains("XF86AudioMute") && b.contains("XF86AudioNext"));
        assert!(sway_config_texts("not json").is_empty());
    }

    #[test]
    fn reads_unmodified_binds_from_niri_config() {
        let config = "binds {\n\
                      \x20   Mod+T { spawn \"alacritty\"; }\n\
                      \x20   XF86AudioRaiseVolume allow-when-locked=true { spawn \"wpctl\"; }\n\
                      \x20   XF86AudioMute{ spawn \"wpctl\"; }\n\
                      \x20   // XF86AudioNext { spawn \"playerctl\" \"next\"; }\n\
                      }\n";
        let b = parse_niri_binds(config);
        assert!(b.contains("XF86AudioRaiseVolume") && b.contains("XF86AudioMute"));
        assert!(!b.contains("Mod+T") && !b.contains("XF86AudioNext"));
    }

    #[test]
    fn plan_keeps_commands_and_resolves_actions() {
        let cfg = Config::parse(
            "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
             action = \"volume\"\ncmd_tap = \"t\"\n\
             [[corner]]\nposition = \"top-left\"\ntap = \"play_pause\"\n",
        )
        .unwrap();
        let p = Plan::new(&cfg, &env(Desktop::Other, None, &[]));
        assert_eq!(p.zones[0].up, Exec::Keys(&[KeyCode::KEY_VOLUMEUP]));
        assert_eq!(p.zones[0].tap, Some(Exec::Cmd("t".into())));
        assert_eq!(
            p.corners,
            vec![CornerPlan {
                tap: Some(Exec::Keys(&[KeyCode::KEY_PLAYPAUSE])),
                hold: None,
                double_tap: None
            }]
        );
        assert!(p.has_actions);
        assert_eq!(p.describe(&cfg).len(), 4);
    }

    #[test]
    fn chords_are_named_with_plus() {
        assert_eq!(
            keys_name(&[KeyCode::KEY_LEFTMETA, KeyCode::KEY_PAGEDOWN]),
            "KEY_LEFTMETA+KEY_PAGEDOWN"
        );
    }
}
