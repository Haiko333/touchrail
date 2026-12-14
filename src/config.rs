use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::{fs, io};

pub const DEFAULT_CONFIG: &str = include_str!("../config.example.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    pub edge: Edge,
    pub width_percent: f64,
    pub step_distance_percent: f64,
    pub cmd_up: String,
    pub cmd_down: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub device: Option<String>,
    #[serde(default = "default_threshold")]
    pub threshold_percent: f64,
    #[serde(default = "default_dead_corner")]
    pub dead_corner_percent: f64,
    #[serde(rename = "zone", default)]
    pub zones: Vec<Zone>,
}

fn default_threshold() -> f64 {
    3.0
}

fn default_dead_corner() -> f64 {
    10.0
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        let in_range = |name: &str, v: f64, lo: f64, hi: f64| {
            if v.is_finite() && v >= lo && v <= hi {
                Ok(())
            } else {
                Err(format!("{name} = {v} is out of range ({lo}..={hi})"))
            }
        };
        in_range("threshold_percent", self.threshold_percent, 0.0, 100.0)?;
        in_range("dead_corner_percent", self.dead_corner_percent, 0.0, 49.0)?;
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

/// Read the config, writing the default one first if the file does not exist.
pub fn load_or_create(path: &Path) -> Result<Config, String> {
    if !path.exists() {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        fs::write(path, DEFAULT_CONFIG).map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!("touchrail: wrote default config to {}", path.display());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses_with_volume_left_and_brightness_right() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.zones.len(), 2);
        assert_eq!(c.zones[0].edge, Edge::Left);
        assert!(c.zones[0].cmd_up.contains("wpctl"));
        assert_eq!(c.zones[1].edge, Edge::Right);
        assert!(c.zones[1].cmd_up.contains("brightnessctl"));
        assert_eq!(c.device, None);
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
    fn rejects_out_of_range_values() {
        assert!(Config::parse("dead_corner_percent = 50.0").is_err());
        assert!(Config::parse("threshold_percent = -1.0").is_err());
        let zero_step = "[[zone]]\nedge = \"left\"\nwidth_percent = 5.0\nstep_distance_percent = 0.0\ncmd_up = \"a\"\ncmd_down = \"b\"\n";
        assert!(Config::parse(zero_step).is_err());
    }
}
