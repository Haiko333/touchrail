use crate::catalog::{OnceAction, PairAction};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};

pub const DEFAULT_CONFIG: &str = include_str!("../config.example.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Run a command once per step_distance travelled, while the finger moves.
    #[default]
    Slider,
    /// Run a command once when the finger travels step_distance, then nothing until it lifts.
    Swipe,
}

/// What a slider or swipe does: a built-in action, or a pair of shell commands.
#[derive(Debug, Clone, PartialEq)]
pub enum Pair {
    Action(PairAction),
    Cmd { up: String, down: String },
}

/// What a tap, a hold, an inward swipe or a corner does.
#[derive(Debug, Clone, PartialEq)]
pub enum Once {
    Action(OnceAction),
    Cmd(String),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    pub edge: Edge,
    /// Only while this app has the focus (window class or app id, any case). Such a rail
    /// replaces a rail for every app where both overlap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "is_slider")]
    pub mode: Mode,
    pub width_percent: f64,
    pub step_distance_percent: f64,
    /// Sliders only: 0 keeps one step per distance, higher values add steps on fast moves.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub acceleration: f64,
    /// Where the rail starts and ends along its edge, from the top (left/right edges)
    /// or from the left (top/bottom edges). Default: the edge minus its dead corners.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<PairAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_up: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_down: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tap: Option<OnceAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_tap: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hold: Option<OnceAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_hold: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    swipe_in: Option<OnceAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_swipe_in: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Position {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Corner {
    pub position: Position,
    #[serde(skip_serializing_if = "Option::is_none")]
    tap: Option<OnceAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_tap: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hold: Option<OnceAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_hold: Option<String>,
    /// Two taps in a row. A single tap then waits a moment, in case a second follows.
    #[serde(skip_serializing_if = "Option::is_none")]
    double_tap: Option<OnceAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_double_tap: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default = "default_threshold")]
    pub threshold_percent: f64,
    #[serde(default = "default_dead_corner")]
    pub dead_corner_percent: f64,
    /// Rails and corners let every finger through while the focused window is
    /// fullscreen (games, videos). Hyprland and Sway only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pause_in_fullscreen: bool,
    /// Fingers landing on a rail or corner this soon after a key go to the pointer.
    /// Needs read access to the keyboards; 0 turns it off.
    #[serde(
        default = "default_typing_ms",
        skip_serializing_if = "is_default_typing"
    )]
    pub ignore_after_typing_ms: u64,
    #[serde(rename = "zone", default)]
    pub zones: Vec<Zone>,
    #[serde(rename = "corner", default, skip_serializing_if = "Vec::is_empty")]
    pub corners: Vec<Corner>,
}

/// An action name or a command, never both.
fn one_of(
    what: &str,
    action: Option<OnceAction>,
    cmd: &Option<String>,
) -> Result<Option<Once>, String> {
    match (action, cmd) {
        (Some(_), Some(_)) => Err(format!("set {what} or cmd_{what}, not both")),
        (Some(a), None) => Ok(Some(Once::Action(a))),
        (None, Some(c)) => Ok(Some(Once::Cmd(c.clone()))),
        (None, None) => Ok(None),
    }
}

impl Zone {
    pub fn pair(&self) -> Pair {
        match (&self.action, &self.cmd_up, &self.cmd_down) {
            (Some(a), _, _) => Pair::Action(*a),
            (None, Some(up), Some(down)) => Pair::Cmd {
                up: up.clone(),
                down: down.clone(),
            },
            // validate() rejects every other combination.
            _ => unreachable!("zone without action or commands"),
        }
    }

    pub fn tap(&self) -> Option<Once> {
        one_of("tap", self.tap, &self.cmd_tap).ok().flatten()
    }

    pub fn hold(&self) -> Option<Once> {
        one_of("hold", self.hold, &self.cmd_hold).ok().flatten()
    }

    pub fn swipe_in(&self) -> Option<Once> {
        one_of("swipe_in", self.swipe_in, &self.cmd_swipe_in)
            .ok()
            .flatten()
    }

    /// The rail's extent along its edge, in percent.
    pub fn span(&self, dead_corner: f64) -> (f64, f64) {
        (
            self.from_percent.unwrap_or(dead_corner),
            self.to_percent.unwrap_or(100.0 - dead_corner),
        )
    }

    /// The app this rail is for, lowercased: matching ignores case.
    pub fn app_key(&self) -> Option<String> {
        self.app.as_deref().map(str::to_lowercase)
    }

    fn validate(&self) -> Result<(), String> {
        if let Some(app) = &self.app
            && (app.trim().is_empty() || app.trim() != app || app.chars().any(char::is_control))
        {
            return Err(format!(
                "app = {app:?} must be a window class, like \"mpv\""
            ));
        }
        match (&self.action, &self.cmd_up, &self.cmd_down) {
            (Some(_), None, None) | (None, Some(_), Some(_)) => {}
            (Some(_), _, _) => return Err("set action or cmd_up/cmd_down, not both".into()),
            _ => return Err("needs action, or both cmd_up and cmd_down".into()),
        }
        one_of("tap", self.tap, &self.cmd_tap)?;
        one_of("hold", self.hold, &self.cmd_hold)?;
        one_of("swipe_in", self.swipe_in, &self.cmd_swipe_in)?;
        Ok(())
    }
}

impl Corner {
    pub fn tap(&self) -> Option<Once> {
        one_of("tap", self.tap, &self.cmd_tap).ok().flatten()
    }

    pub fn hold(&self) -> Option<Once> {
        one_of("hold", self.hold, &self.cmd_hold).ok().flatten()
    }

    pub fn double_tap(&self) -> Option<Once> {
        one_of("double_tap", self.double_tap, &self.cmd_double_tap)
            .ok()
            .flatten()
    }
}

fn is_slider(m: &Mode) -> bool {
    *m == Mode::Slider
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// More rails than this cannot fit on four edges in a usable way.
const MAX_ZONES: usize = 16;

/// Below this, corners would be too small to hit.
const MIN_CORNER: f64 = 3.0;

fn default_threshold() -> f64 {
    3.0
}

fn default_dead_corner() -> f64 {
    10.0
}

/// libinput's own delay after a sequence of keys.
const DEFAULT_TYPING_MS: u64 = 500;
const MAX_TYPING_MS: u64 = 5000;

fn default_typing_ms() -> u64 {
    DEFAULT_TYPING_MS
}

fn is_default_typing(v: &u64) -> bool {
    *v == DEFAULT_TYPING_MS
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        let in_range = |name: &str, v: f64, lo: f64, hi: f64| {
            if v.is_finite() && v >= lo && v <= hi {
                Ok(())
            } else {
                Err(format!("{name} = {v} is out of range ({lo}..={hi})"))
            }
        };
        in_range("threshold_percent", self.threshold_percent, 0.0, 100.0)?;
        in_range("dead_corner_percent", self.dead_corner_percent, 0.0, 49.0)?;
        if self.ignore_after_typing_ms > MAX_TYPING_MS {
            return Err(format!(
                "ignore_after_typing_ms = {} is out of range (0..={MAX_TYPING_MS})",
                self.ignore_after_typing_ms
            ));
        }
        for (i, z) in self.zones.iter().enumerate() {
            in_range(
                &format!("zone[{i}].width_percent"),
                z.width_percent,
                0.1,
                50.0,
            )?;
            in_range(
                &format!("zone[{i}].step_distance_percent"),
                z.step_distance_percent,
                0.1,
                100.0,
            )?;
            in_range(
                &format!("zone[{i}].acceleration"),
                z.acceleration,
                0.0,
                10.0,
            )?;
            let (from, to) = z.span(self.dead_corner_percent);
            in_range(&format!("zone[{i}].from_percent"), from, 0.0, 100.0)?;
            in_range(&format!("zone[{i}].to_percent"), to, 0.0, 100.0)?;
            if from >= to {
                return Err(format!("zone[{i}]: from_percent must be below to_percent"));
            }
            z.validate().map_err(|e| format!("zone[{i}]: {e}"))?;
        }
        if self.zones.len() > MAX_ZONES {
            return Err(format!("at most {MAX_ZONES} zones"));
        }
        if !self.corners.is_empty() && self.dead_corner_percent < MIN_CORNER {
            return Err(format!(
                "[[corner]] needs dead_corner_percent >= {MIN_CORNER}: it is the corners' size"
            ));
        }
        for (i, a) in self.zones.iter().enumerate() {
            for (j, b) in self.zones.iter().enumerate().skip(i + 1) {
                let (a0, a1) = a.span(self.dead_corner_percent);
                let (b0, b1) = b.span(self.dead_corner_percent);
                if a.edge == b.edge && a.app_key() == b.app_key() && a0 < b1 && b0 < a1 {
                    return Err(format!(
                        "zone[{i}] and zone[{j}] overlap on the same edge: set from_percent/to_percent, or an app"
                    ));
                }
            }
        }
        for (i, c) in self.corners.iter().enumerate() {
            if self.corners[..i].iter().any(|d| d.position == c.position) {
                return Err(format!("corner[{i}]: two corners at {:?}", c.position));
            }
            let tap = one_of("tap", c.tap, &c.cmd_tap).map_err(|e| format!("corner[{i}]: {e}"))?;
            let hold =
                one_of("hold", c.hold, &c.cmd_hold).map_err(|e| format!("corner[{i}]: {e}"))?;
            let double = one_of("double_tap", c.double_tap, &c.cmd_double_tap)
                .map_err(|e| format!("corner[{i}]: {e}"))?;
            if tap.is_none() && hold.is_none() && double.is_none() {
                return Err(format!(
                    "corner[{i}]: needs a tap, a hold or a double_tap action"
                ));
            }
        }
        Ok(())
    }
}

/// `$XDG_CONFIG_HOME/touchrail/config.toml`, or `~/.config/touchrail/config.toml`.
pub fn default_path() -> io::Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".config"))
            .ok_or_else(|| io::Error::other("neither XDG_CONFIG_HOME nor HOME is set"))?,
    };
    Ok(base.join("touchrail").join("config.toml"))
}

pub fn load(path: &Path) -> Result<Config, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Read the config, writing the default one first if the file does not exist.
pub fn load_or_create(path: &Path) -> Result<Config, String> {
    if !path.exists() {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        fs::write(path, DEFAULT_CONFIG).map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!("touchrail: wrote default config to {}", path.display());
    }
    load(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses_with_volume_left_and_brightness_right() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.zones.len(), 2);
        assert_eq!(c.zones[0].edge, Edge::Left);
        assert_eq!(c.zones[0].pair(), Pair::Action(PairAction::Volume));
        assert_eq!(c.zones[1].edge, Edge::Right);
        assert_eq!(c.zones[1].pair(), Pair::Action(PairAction::Brightness));
        assert_eq!(c.device, None);
        assert!(c.corners.is_empty());
        assert_eq!(c.ignore_after_typing_ms, 500);
        assert!(Config::parse("ignore_after_typing_ms = 0").is_ok());
        assert!(Config::parse("ignore_after_typing_ms = 5001").is_err());
    }

    #[test]
    fn rejects_unknown_edge_and_unknown_keys() {
        let zone = |edge: &str| {
            format!(
                "[[zone]]\nedge = \"{edge}\"\nwidth_percent = 5.0\nstep_distance_percent = 4.0\ncmd_up = \"a\"\ncmd_down = \"b\"\n"
            )
        };
        assert!(Config::parse(&zone("top")).is_ok());
        assert!(Config::parse(&zone("middle")).is_err());
        assert!(Config::parse("treshold_percent = 3.0").is_err());
    }

    #[test]
    fn optional_zone_fields_default_to_a_plain_slider() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.zones[0].mode, Mode::Slider);
        assert_eq!(c.zones[0].acceleration, 0.0);
        assert_eq!(c.zones[0].tap(), None);
        assert_eq!(c.zones[0].span(10.0), (10.0, 90.0));
        let swipe = "[[zone]]\nedge = \"top\"\nmode = \"swipe\"\nwidth_percent = 5.0\nstep_distance_percent = 10.0\ncmd_up = \"a\"\ncmd_down = \"b\"\ncmd_tap = \"c\"\n";
        let c = Config::parse(swipe).unwrap();
        assert_eq!(c.zones[0].mode, Mode::Swipe);
        assert_eq!(c.zones[0].tap(), Some(Once::Cmd("c".into())));
    }

    const ZONE: &str =
        "[[zone]]\nedge = \"left\"\nwidth_percent = 5.0\nstep_distance_percent = 4.0\n";

    #[test]
    fn zone_needs_an_action_or_both_commands() {
        assert!(Config::parse(&format!("{ZONE}action = \"volume\"")).is_ok());
        assert!(Config::parse(&format!("{ZONE}cmd_up = \"a\"\ncmd_down = \"b\"")).is_ok());
        assert!(Config::parse(ZONE).is_err());
        assert!(Config::parse(&format!("{ZONE}cmd_up = \"a\"")).is_err());
        assert!(Config::parse(&format!("{ZONE}action = \"volume\"\ncmd_up = \"a\"")).is_err());
        assert!(Config::parse(&format!("{ZONE}action = \"loudness\"")).is_err());
    }

    #[test]
    fn gestures_take_an_action_or_a_command_not_both() {
        let ok = format!(
            "{ZONE}action = \"volume\"\ntap = \"mute\"\ncmd_hold = \"x\"\nswipe_in = \"play_pause\""
        );
        let z = &Config::parse(&ok).unwrap().zones[0];
        assert_eq!(z.tap(), Some(Once::Action(OnceAction::Mute)));
        assert_eq!(z.hold(), Some(Once::Cmd("x".into())));
        assert_eq!(z.swipe_in(), Some(Once::Action(OnceAction::PlayPause)));
        let both = format!("{ZONE}action = \"volume\"\ntap = \"mute\"\ncmd_tap = \"x\"");
        assert!(Config::parse(&both).is_err());
    }

    #[test]
    fn segments_must_be_ordered_and_corners_need_a_tap() {
        let seg = |from: f64, to: f64| {
            format!("{ZONE}action = \"volume\"\nfrom_percent = {from}\nto_percent = {to}")
        };
        let c = Config::parse(&seg(10.0, 50.0)).unwrap();
        assert_eq!(c.zones[0].span(10.0), (10.0, 50.0));
        assert!(Config::parse(&seg(50.0, 50.0)).is_err());
        assert!(Config::parse(&seg(-1.0, 50.0)).is_err());

        let corner = "[[corner]]\nposition = \"top-left\"\ntap = \"play_pause\"";
        let c = Config::parse(corner).unwrap();
        assert_eq!(c.corners[0].position, Position::TopLeft);
        assert_eq!(
            c.corners[0].tap(),
            Some(Once::Action(OnceAction::PlayPause))
        );
        let hold_only = "[[corner]]\nposition = \"top-left\"\nhold = \"caps_lock\"";
        assert_eq!(
            Config::parse(hold_only).unwrap().corners[0].hold(),
            Some(Once::Action(OnceAction::CapsLock))
        );
        assert!(Config::parse("[[corner]]\nposition = \"top-left\"").is_err());
        let double = "[[corner]]\nposition = \"top-left\"\ncmd_double_tap = \"x\"";
        assert_eq!(
            Config::parse(double).unwrap().corners[0].double_tap(),
            Some(Once::Cmd("x".into()))
        );
        assert!(Config::parse("[[corner]]\nposition = \"middle\"\ntap = \"mute\"").is_err());
    }

    #[test]
    fn rejects_overlapping_rails_duplicate_corners_and_tiny_corners() {
        let two = format!("{ZONE}action = \"volume\"\n{ZONE}action = \"brightness\"\n");
        assert!(Config::parse(&two).unwrap_err().contains("overlap"));
        let split = format!(
            "{ZONE}action = \"volume\"\nto_percent = 50.0\n{ZONE}action = \"brightness\"\nfrom_percent = 50.0\n"
        );
        assert!(Config::parse(&split).is_ok(), "touching is not overlapping");
        let for_app =
            format!("{ZONE}action = \"volume\"\n{ZONE}action = \"track\"\napp = \"mpv\"\n");
        assert!(
            Config::parse(&for_app).is_ok(),
            "an app rail may cover a general one"
        );
        let same_app = format!(
            "{ZONE}action = \"volume\"\napp = \"MPV\"\n{ZONE}action = \"track\"\napp = \"mpv\"\n"
        );
        assert!(Config::parse(&same_app).unwrap_err().contains("overlap"));
        for bad in ["", " mpv", "a\\nb"] {
            let z = format!("{ZONE}action = \"volume\"\napp = \"{bad}\"\n");
            assert!(
                Config::parse(&z).unwrap_err().contains("window class"),
                "{bad:?}"
            );
        }
        let corner = "[[corner]]\nposition = \"top-left\"\ntap = \"mute\"\n";
        assert!(Config::parse(&format!("{corner}{corner}")).is_err());
        assert!(Config::parse(&format!("dead_corner_percent = 0.0\n{corner}")).is_err());
    }

    #[test]
    fn rejects_out_of_range_values() {
        assert!(Config::parse("dead_corner_percent = 50.0").is_err());
        assert!(Config::parse("threshold_percent = -1.0").is_err());
        let zero_step = "[[zone]]\nedge = \"left\"\nwidth_percent = 5.0\nstep_distance_percent = 0.0\ncmd_up = \"a\"\ncmd_down = \"b\"\n";
        assert!(Config::parse(zero_step).is_err());
    }
}
