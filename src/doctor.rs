//! Read-only diagnostics: `touchrail devices`, `touchrail check-config`, `touchrail doctor`.

use crate::action::STEPS_VAR;
use crate::catalog::Desktop;
use crate::config::{self, Config};
use crate::device;
use crate::exec::{self, Exec, Plan};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;

const INPUT_PROP_POINTER: usize = 0;
const ABS_MT_POSITION_X: usize = 0x35;
const RULE_DIRS: [&str; 2] = ["/etc/udev/rules.d", "/usr/lib/udev/rules.d"];
const RULE_FILE: &str = "71-touchrail.rules";
const KEYBOARD_RULE_FILE: &str = "72-touchrail-keyboards.rules";

/// Whether `bit` is set in a sysfs bitmap: hex words, most significant first, each the
/// size of a C long.
fn has_bit(bitmap: &str, bit: usize) -> bool {
    let word_bits = usize::BITS as usize;
    let words: Vec<&str> = bitmap.split_whitespace().rev().collect();
    words
        .get(bit / word_bits)
        .and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> (bit % word_bits) & 1 == 1)
}

pub struct Candidate {
    pub node: PathBuf,
    pub name: String,
    pub virtual_dev: bool,
    pub external: bool,
    pub readable: bool,
}

/// Bus types of `struct input_id`: USB and Bluetooth pads are external.
fn external_bus(bus: &str) -> bool {
    matches!(u16::from_str_radix(bus.trim(), 16), Ok(0x03 | 0x05))
}

/// Every touchpad the kernel knows, readable or not, from sysfs.
pub fn touchpads() -> Vec<Candidate> {
    let Ok(dir) = fs::read_dir("/sys/class/input") else {
        return Vec::new();
    };
    let mut found: Vec<Candidate> = dir
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
        .filter_map(|e| {
            let dev = e.path().join("device");
            let read = |p: &str| fs::read_to_string(dev.join(p)).ok();
            let pointer = has_bit(&read("properties")?, INPUT_PROP_POINTER);
            let mt = has_bit(&read("capabilities/abs")?, ABS_MT_POSITION_X);
            let node = Path::new("/dev/input").join(e.file_name());
            (pointer && mt).then(|| Candidate {
                name: read("name").unwrap_or_default().trim().to_string(),
                virtual_dev: device::is_virtual(&node),
                external: read("id/bustype").is_some_and(|b| external_bus(&b)),
                readable: File::open(&node).is_ok(),
                node,
            })
        })
        .collect();
    found.sort_by(|a, b| a.node.cmp(&b.node));
    found
}

pub fn devices() -> Result<(), String> {
    let found = touchpads();
    if found.is_empty() {
        return Err("no touchpad found".into());
    }
    for c in found {
        let mut notes = vec![if c.readable { "readable" } else { "no access" }];
        if c.external {
            notes.push("external");
        }
        if c.virtual_dev {
            notes.push("virtual, ignored");
        }
        println!("{}  {}  ({})", c.node.display(), c.name, notes.join(", "));
    }
    Ok(())
}

pub fn check_config(path: &Path) -> Result<(), String> {
    let cfg = config::load(path)?;
    println!("{}: ok, {} zone(s)", path.display(), cfg.zones.len());
    Ok(())
}

struct Report {
    failed: bool,
}

impl Report {
    fn ok(&self, msg: impl AsRef<str>) {
        println!("  ok    {}", msg.as_ref());
    }
    fn warn(&self, msg: impl AsRef<str>) {
        println!("  warn  {}", msg.as_ref());
    }
    fn fail(&mut self, msg: impl AsRef<str>) {
        println!("  FAIL  {}", msg.as_ref());
        self.failed = true;
    }
}

fn first_word(cmd: &str) -> Option<&str> {
    cmd.split_whitespace().find(|w| !w.contains('='))
}

pub fn systemctl(verb: &str) -> String {
    Command::new("systemctl")
        .args(["--user", verb, "touchrail.service"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}

pub fn doctor(path: &Path, running: bool) -> Result<(), String> {
    let mut r = Report { failed: false };
    println!("touchrail {}", env!("CARGO_PKG_VERSION"));

    println!("config");
    let cfg = match config::load(path) {
        Ok(cfg) => {
            r.ok(format!("{} ({} zones)", path.display(), cfg.zones.len()));
            Some(cfg)
        }
        Err(e) if !path.exists() => {
            r.warn(format!("{e} (written with defaults on first run)"));
            Config::parse(config::DEFAULT_CONFIG).ok()
        }
        Err(e) => {
            r.fail(e);
            None
        }
    };

    println!("access");
    if std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| !d.is_empty()) {
        r.ok("XDG_RUNTIME_DIR is set");
    } else {
        r.fail("XDG_RUNTIME_DIR is not set: run touchrail inside your login session");
    }
    if !Path::new("/dev/uinput").exists() {
        r.fail("/dev/uinput is missing: sudo modprobe uinput");
    } else if OpenOptions::new().write(true).open("/dev/uinput").is_ok() {
        r.ok("/dev/uinput is writable");
    } else {
        r.fail("/dev/uinput is not writable: install the udev rule (see README, Permissions)");
    }
    match RULE_DIRS
        .iter()
        .map(|d| Path::new(d).join(RULE_FILE))
        .find(|p| p.exists())
    {
        Some(p) => r.ok(format!("udev rule {}", p.display())),
        None => r.warn(format!(
            "{RULE_FILE} not installed: access must come from another rule or the input group"
        )),
    }

    match cfg.as_ref().map(|c| c.ignore_after_typing_ms) {
        Some(0) | None => {}
        Some(ms) => match device::keyboards().len() {
            0 => r.warn(format!(
                "no keyboard is readable: rails also take fingers while typing (optional \
                 rule {KEYBOARD_RULE_FILE}, see README, Ignore rails while typing)"
            )),
            n => r.ok(format!(
                "{n} keyboard(s) readable: rails ignore fingers for {ms} ms after a key"
            )),
        },
    }

    println!("touchpad");
    let pads = touchpads();
    let real: Vec<_> = pads.iter().filter(|c| !c.virtual_dev).collect();
    if real.is_empty() {
        r.fail("no touchpad found (touchrail devices lists what the kernel sees)");
    }
    for c in &real {
        let ext = if c.external { " (external)" } else { "" };
        let msg = format!("{} {}{ext}", c.node.display(), c.name);
        if c.readable {
            r.ok(msg);
        } else {
            r.fail(format!("{msg}: no read access (see README, Permissions)"));
        }
    }
    let selector = cfg.as_ref().and_then(|c| c.device.as_deref());
    match device::find(selector) {
        Ok(Some(pad)) => r.ok(format!("would use {} ({})", pad.name, pad.path.display())),
        Ok(None) if selector.is_some() => r.fail(format!(
            "device = {selector:?} matches no readable touchpad"
        )),
        Ok(None) => {}
        Err(e) => r.fail(format!("device = {selector:?}: {e}")),
    }

    println!("daemon");
    if running {
        r.ok("touchrail is running");
    } else {
        r.warn("touchrail is not running");
    }
    let (active, enabled) = (systemctl("is-active"), systemctl("is-enabled"));
    let service = format!("touchrail.service: {active}, {enabled}");
    if active == "active" {
        r.ok(service);
    } else {
        r.warn(service);
    }

    println!("actions");
    let env = exec::detect();
    let desktop = env.desktop.name();
    match env.bound_media_keys() {
        Some(n) => r.ok(format!(
            "{desktop}: media keys are pressed when bound ({n} bound), commands otherwise"
        )),
        None if env.desktop == Desktop::Other => {
            r.ok("media keys are pressed; your desktop handles them (XFCE, Cinnamon…)")
        }
        None => r.ok(format!(
            "{desktop}: media keys are pressed; it handles them"
        )),
    }
    if let Some(cfg) = &cfg {
        let plan = Plan::new(cfg, &env);
        for (label, e) in plan.describe(cfg) {
            let msg = format!("{label}: {}", e.describe());
            match e {
                Exec::Keys(_) => r.ok(msg),
                Exec::Unavailable(_) => r.warn(msg),
                Exec::Cmd(cmd) => match first_word(cmd) {
                    Some(p) if !exec::on_path(p) => r.fail(format!("{msg} ({p} not found)")),
                    _ if cmd.contains(STEPS_VAR) => r.ok(format!("{msg} (merges steps)")),
                    _ => r.ok(msg),
                },
            }
        }
    }

    if r.failed {
        Err("some checks failed".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sysfs_bitmaps_word_by_word() {
        // The real touchpad's abs bitmap on a 64-bit machine.
        let abs = "2e0800000000003";
        assert!(has_bit(abs, 0) && has_bit(abs, 1));
        assert!(has_bit(abs, ABS_MT_POSITION_X) && has_bit(abs, 0x39));
        assert!(!has_bit(abs, 0x18));
        let two_words = "1 8000000000000000";
        assert!(has_bit(two_words, 63) && has_bit(two_words, 64));
        assert!(!has_bit(two_words, 65) && !has_bit("", 0));
        assert!(has_bit("5", INPUT_PROP_POINTER));
    }

    #[test]
    fn usb_and_bluetooth_are_external() {
        assert!(external_bus("0003\n") && external_bus("0005"));
        assert!(!external_bus("0018") && !external_bus("0011") && !external_bus("x"));
    }

    #[test]
    fn first_word_skips_env_assignments() {
        assert_eq!(first_word("FOO=1 wpctl set-volume"), Some("wpctl"));
        assert_eq!(first_word("  dms ipc call"), Some("dms"));
        assert_eq!(first_word(""), None);
    }
}
