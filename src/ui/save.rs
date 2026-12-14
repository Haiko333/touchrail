//! Writing a config edited in the page back to config.toml, keeping the user's comments
//! and layout for everything that did not change, then telling the daemon to reload.

use crate::config::Config;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table, Value};

const ARRAYS: [&str; 2] = ["zone", "corner"];

/// `existing` with the values of `cfg`. Unchanged values keep their exact text and
/// comments; changed ones keep their surrounding comments.
pub fn merge(existing: &str, cfg: &Config) -> Result<String, String> {
    let fresh: DocumentMut = toml::to_string(cfg)
        .map_err(|e| e.to_string())?
        .parse()
        .map_err(|e: toml_edit::TomlError| e.to_string())?;
    // A file that no longer parses gets a clean copy rather than a guess.
    let Ok(mut doc) = existing.parse::<DocumentMut>() else {
        return Ok(fresh.to_string());
    };
    merge_table(doc.as_table_mut(), fresh.as_table(), &ARRAYS);
    for name in ARRAYS {
        merge_array(&mut doc, &fresh, name);
    }
    Ok(doc.to_string())
}

fn bare(v: &Value) -> String {
    let mut v = v.clone();
    v.decor_mut().clear();
    v.to_string()
}

fn merge_table(old: &mut Table, new: &Table, skip: &[&str]) {
    let gone: Vec<String> = old
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !skip.contains(&k.as_str()) && !new.contains_key(k))
        .collect();
    for k in gone {
        old.remove(&k);
    }
    for (k, item) in new.iter() {
        let Some(nv) = item.as_value().filter(|_| !skip.contains(&k)) else {
            continue;
        };
        match old.get_mut(k).and_then(Item::as_value_mut) {
            Some(ov) if bare(ov) == bare(nv) => {}
            Some(ov) => {
                let decor = ov.decor().clone();
                *ov = nv.clone();
                *ov.decor_mut() = decor;
            }
            None => {
                old.insert(k, Item::Value(nv.clone()));
            }
        }
    }
}

fn merge_array(doc: &mut DocumentMut, fresh: &DocumentMut, name: &str) {
    let new: Vec<Table> = fresh
        .get(name)
        .and_then(Item::as_array_of_tables)
        .map(|a| a.iter().cloned().collect())
        .unwrap_or_default();
    let Some(old) = doc.get_mut(name).and_then(Item::as_array_of_tables_mut) else {
        if !new.is_empty() {
            let mut arr = toml_edit::ArrayOfTables::new();
            for t in new {
                arr.push(t);
            }
            doc.insert(name, Item::ArrayOfTables(arr));
        }
        return;
    };
    while old.len() > new.len() {
        old.remove(old.len() - 1);
    }
    for (i, t) in new.into_iter().enumerate() {
        match old.get_mut(i) {
            Some(o) => merge_table(o, &t, &[]),
            None => old.push(t),
        }
    }
    if old.is_empty() {
        doc.remove(name);
    }
}

/// Validate `cfg`, merge it into the file at `path` and replace the file atomically.
pub fn write(path: &Path, cfg: &Config) -> Result<(), String> {
    cfg.validate()?;
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let text = merge(&existing, cfg)?;
    // Re-read what will be saved with the daemon's own parser: never write a file it rejects.
    Config::parse(&text).map_err(|e| format!("internal error, nothing saved: {e}"))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Ask the running daemon to reload: through systemd if it is the service, else with
/// SIGHUP to the other touchrail processes. Returns what happened, for the page.
pub fn reload_daemon() -> String {
    let systemd = crate::action::command("systemctl")
        .args(["--user", "reload", "touchrail.service"])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if systemd {
        return "Saved, touchrail reloaded.".into();
    }
    let me = std::process::id();
    let mut signalled = 0;
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        let comm = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        // Skip ourselves and other `touchrail config` pages: only daemons reload.
        let is_page = cmdline.split(|b| *b == 0).any(|a| a == b"config");
        if pid != me
            && comm.trim() == "touchrail"
            && !is_page
            && kill(Pid::from_raw(pid as i32), Signal::SIGHUP).is_ok()
        {
            signalled += 1;
        }
    }
    if signalled > 0 {
        "Saved, touchrail reloaded.".into()
    } else {
        "Saved. touchrail is not running: start it to use the new config.".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"# My touchpad setup
threshold_percent = 3.0 # small on purpose

# Volume on the left
[[zone]]
edge = "left"
width_percent = 8.0
step_distance_percent = 4.0
action = "volume" # media keys
tap = "mute"
"#;

    fn edited(f: impl FnOnce(&mut Config)) -> String {
        let mut cfg = Config::parse(FILE).unwrap();
        f(&mut cfg);
        merge(FILE, &cfg).unwrap()
    }

    #[test]
    fn unchanged_config_keeps_the_file_byte_for_byte() {
        // dead_corner_percent is written once, as it is always part of the config.
        let out = edited(|_| {});
        assert_eq!(out.replace("dead_corner_percent = 10.0\n", ""), FILE);
    }

    #[test]
    fn a_change_keeps_comments_around_it() {
        let out = edited(|c| c.zones[0].step_distance_percent = 6.0);
        assert!(out.contains("step_distance_percent = 6.0"));
        assert!(out.contains("# My touchpad setup") && out.contains("# Volume on the left"));
        assert!(out.contains("threshold_percent = 3.0 # small on purpose"));
        assert!(out.contains("action = \"volume\" # media keys"));
        Config::parse(&out).unwrap();
    }

    #[test]
    fn rails_and_corners_can_be_added_and_removed() {
        let mut cfg = Config::parse(FILE).unwrap();
        let extra = "[[zone]]\nedge = \"right\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\naction = \"brightness\"\n[[corner]]\nposition = \"top-left\"\ntap = \"play_pause\"\n";
        let more = Config::parse(extra).unwrap();
        cfg.zones.extend(more.zones);
        cfg.corners = more.corners;
        let out = merge(FILE, &cfg).unwrap();
        let back = Config::parse(&out).unwrap();
        assert_eq!((back.zones.len(), back.corners.len()), (2, 1));
        assert!(out.contains("# Volume on the left"));

        cfg.zones.truncate(1);
        cfg.corners.clear();
        let out = merge(&out, &cfg).unwrap();
        let back = Config::parse(&out).unwrap();
        assert_eq!((back.zones.len(), back.corners.len()), (1, 0));
        assert!(!out.contains("[[corner]]"));
    }

    #[test]
    fn removed_keys_disappear() {
        let out = edited(|c| {
            let z = Config::parse(
                "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\naction = \"volume\"\n",
            )
            .unwrap()
            .zones;
            c.zones = z;
        });
        assert!(!out.contains("tap ="));
    }

    #[test]
    fn unreadable_file_is_replaced_by_a_clean_one() {
        let cfg = Config::parse(FILE).unwrap();
        let out = merge("this is [ not toml", &cfg).unwrap();
        assert_eq!(Config::parse(&out).unwrap().zones.len(), 1);
    }

    #[test]
    fn write_refuses_an_invalid_config_and_leaves_the_file_alone() {
        let dir = std::env::temp_dir().join(format!("touchrail-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, FILE).unwrap();
        let mut cfg = Config::parse(FILE).unwrap();
        cfg.zones[0].width_percent = 90.0;
        assert!(write(&path, &cfg).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), FILE);
        cfg.zones[0].width_percent = 10.0;
        write(&path, &cfg).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("width_percent = 10.0")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
