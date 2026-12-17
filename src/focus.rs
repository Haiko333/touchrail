//! Which app has the focus, for rails meant for one app, and which apps there are, for the
//! config page. The focused app is asked of the compositor's socket when a finger lands on
//! such a rail: about a millisecond, never a process. Hyprland, Sway and niri only: KDE and
//! GNOME do not tell other programs which window has the focus.

use crate::catalog::Desktop;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Longer than this, the touch would lag: the rail then acts as for every app.
const TIMEOUT: Duration = Duration::from_millis(150);
/// A Sway tree bigger than this is not a tree.
const MAX_REPLY: usize = 64 << 20;

/// Desktops where rails can be meant for one app.
pub fn knows_focus(desktop: Desktop) -> bool {
    matches!(desktop, Desktop::Hyprland | Desktop::Sway | Desktop::Niri)
}

/// Desktops that tell whether the focused window is fullscreen. niri does not say.
pub fn knows_fullscreen(desktop: Desktop) -> bool {
    matches!(desktop, Desktop::Hyprland | Desktop::Sway)
}

/// The focused window, as far as the desktop tells.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Focus {
    /// Its class (Hyprland, XWayland) or app id (Wayland).
    pub app: Option<String>,
    pub fullscreen: bool,
}

pub fn focused(desktop: Desktop) -> Focus {
    let focus = match desktop {
        Desktop::Hyprland => hyprland("j/activewindow").map(|v| hypr_focus(&v)),
        Desktop::Sway => sway_tree().map(|v| sway_focus(&v)),
        Desktop::Niri => niri("\"FocusedWindow\"").map(|v| Focus {
            app: niri_focused(&v),
            fullscreen: false,
        }),
        _ => None,
    };
    focus.unwrap_or_default()
}

/// Apps with a window open now: their names are exactly what `app` must say.
pub fn open_apps(desktop: Desktop) -> Vec<String> {
    let apps = match desktop {
        Desktop::Hyprland => hyprland("j/clients").map(|v| hypr_clients(&v)),
        Desktop::Sway => sway_tree().map(|v| sway_apps(&v)),
        Desktop::Niri => niri("\"Windows\"").map(|v| niri_windows(&v)),
        _ => None,
    };
    let mut apps = apps.unwrap_or_default();
    apps.sort_by_key(|a| a.to_lowercase());
    apps.dedup_by_key(|a| a.to_lowercase());
    apps
}

fn connect(path: &Path) -> Option<UnixStream> {
    let s = UnixStream::connect(path).ok()?;
    s.set_read_timeout(Some(TIMEOUT)).ok()?;
    s.set_write_timeout(Some(TIMEOUT)).ok()?;
    Some(s)
}

fn hyprland(request: &str) -> Option<Value> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let path = Path::new(&dir).join("hypr").join(sig).join(".socket.sock");
    let mut s = connect(&path)?;
    s.write_all(request.as_bytes()).ok()?;
    let mut reply = Vec::new();
    s.take(MAX_REPLY as u64).read_to_end(&mut reply).ok()?;
    serde_json::from_slice(&reply).ok()
}

/// i3/Sway IPC: "i3-ipc", payload length and type in native byte order, then the payload.
fn sway_tree() -> Option<Value> {
    const GET_TREE: u32 = 4;
    let mut s = connect(&PathBuf::from(std::env::var_os("SWAYSOCK")?))?;
    let mut msg = b"i3-ipc".to_vec();
    msg.extend(0u32.to_ne_bytes());
    msg.extend(GET_TREE.to_ne_bytes());
    s.write_all(&msg).ok()?;
    let mut head = [0u8; 14];
    s.read_exact(&mut head).ok()?;
    let len = u32::from_ne_bytes(head[6..10].try_into().ok()?) as usize;
    if &head[..6] != b"i3-ipc" || len > MAX_REPLY {
        return None;
    }
    let mut body = vec![0; len];
    s.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// niri IPC: one JSON request per line, one JSON reply per line.
fn niri(request: &str) -> Option<Value> {
    let mut s = connect(&PathBuf::from(std::env::var_os("NIRI_SOCKET")?))?;
    s.write_all(format!("{request}\n").as_bytes()).ok()?;
    let mut line = String::new();
    BufReader::new(s.take(MAX_REPLY as u64))
        .read_line(&mut line)
        .ok()?;
    serde_json::from_str(&line).ok()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

fn hypr_active(v: &Value) -> Option<String> {
    text(&v["class"])
}

/// `fullscreen` is a bit mask since Hyprland 0.42 (1 maximized, 2 fullscreen), a bool
/// with `fullscreenMode` (0 fullscreen, 1 maximized) before.
fn hypr_focus(v: &Value) -> Focus {
    let fullscreen = match &v["fullscreen"] {
        Value::Number(n) => n.as_u64().is_some_and(|m| m & 2 != 0),
        Value::Bool(b) => *b && v["fullscreenMode"].as_u64() != Some(1),
        _ => false,
    };
    Focus {
        app: hypr_active(v),
        fullscreen,
    }
}

fn hypr_clients(v: &Value) -> Vec<String> {
    let clients = v.as_array().map(Vec::as_slice).unwrap_or_default();
    clients.iter().filter_map(|c| text(&c["class"])).collect()
}

/// A Sway window's app id (Wayland) or class (XWayland).
fn sway_app(node: &Value) -> Option<String> {
    text(&node["app_id"]).or_else(|| text(&node["window_properties"]["class"]))
}

fn sway_children(node: &Value) -> impl Iterator<Item = &Value> {
    let list = |k: &str| node[k].as_array().map(Vec::as_slice).unwrap_or_default();
    list("nodes").iter().chain(list("floating_nodes"))
}

fn sway_focused_node(node: &Value) -> Option<&Value> {
    if node["focused"].as_bool() == Some(true) {
        return Some(node);
    }
    sway_children(node).find_map(sway_focused_node)
}

/// `fullscreen_mode`: 0 none, 1 fullscreen on its output, 2 global fullscreen.
fn sway_focus(tree: &Value) -> Focus {
    sway_focused_node(tree).map_or_else(Focus::default, |node| Focus {
        app: sway_app(node),
        fullscreen: node["fullscreen_mode"].as_u64().is_some_and(|m| m > 0),
    })
}

fn sway_apps(node: &Value) -> Vec<String> {
    let mut apps: Vec<String> = sway_app(node).into_iter().collect();
    for child in sway_children(node) {
        apps.extend(sway_apps(child));
    }
    apps
}

fn niri_focused(v: &Value) -> Option<String> {
    text(&v["Ok"]["FocusedWindow"]["app_id"])
}

fn niri_windows(v: &Value) -> Vec<String> {
    let windows = v["Ok"]["Windows"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    windows.iter().filter_map(|w| text(&w["app_id"])).collect()
}

/// An installed app, from its `.desktop` file.
#[derive(Debug, PartialEq, Eq)]
pub struct App {
    /// What compositors call its windows: `StartupWMClass`, or the file's name, which
    /// Wayland apps use as their app id.
    pub id: String,
    pub name: String,
}

/// Apps shown in menus, from `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`, the user's first.
pub fn installed_apps() -> Vec<App> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let dirs = home.into_iter().chain(system.split(':').map(PathBuf::from));
    let mut apps: Vec<App> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir.join("applications")) else {
            continue;
        };
        for path in entries.flatten().map(|e| e.path()) {
            let Some(stem) = path
                .file_name()
                .and_then(|n| n.to_str()?.strip_suffix(".desktop"))
            else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(app) = parse_desktop_entry(&text, stem)
                && !apps.iter().any(|a| a.id.eq_ignore_ascii_case(&app.id))
            {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// The app a `.desktop` file describes, unless it is hidden from menus.
fn parse_desktop_entry(text: &str, stem: &str) -> Option<App> {
    let mut in_entry = false;
    let (mut name, mut class) = (None, None);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_entry) else {
            continue;
        };
        match (key.trim(), value.trim()) {
            ("Name", v) => name = Some(v.to_string()),
            ("StartupWMClass", v) if !v.is_empty() => class = Some(v.to_string()),
            ("NoDisplay" | "Hidden", "true") => return None,
            ("Type", t) if t != "Application" => return None,
            _ => {}
        }
    }
    Some(App {
        id: class.unwrap_or_else(|| stem.to_string()),
        name: name?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_hyprlands_focused_and_open_windows() {
        assert_eq!(
            hypr_active(&json!({"class": "mpv", "title": "x"})).as_deref(),
            Some("mpv")
        );
        assert_eq!(hypr_active(&json!({})), None, "no window focused");
        let clients = json!([{"class": "mpv"}, {"class": ""}, {"class": "firefox"}]);
        assert_eq!(hypr_clients(&clients), ["mpv", "firefox"]);
    }

    #[test]
    fn finds_sways_focused_window_in_the_tree() {
        let tree = json!({"focused": false, "nodes": [
            {"focused": false, "nodes": [
                {"focused": false, "app_id": "foot", "nodes": []},
                {"focused": true, "app_id": null, "window_properties": {"class": "Steam"}, "nodes": []}
            ]}],
            "floating_nodes": [{"focused": false, "app_id": "pavucontrol"}]});
        assert_eq!(
            sway_focus(&tree).app.as_deref(),
            Some("Steam"),
            "XWayland: class"
        );
        assert_eq!(sway_apps(&tree), ["foot", "Steam", "pavucontrol"]);
        assert_eq!(
            sway_focus(&json!({"focused": false, "nodes": []})).app,
            None
        );
    }

    #[test]
    fn tells_a_fullscreen_window_from_a_maximized_one() {
        let hypr = |v: Value| hypr_focus(&v).fullscreen;
        assert!(hypr(json!({"class": "mpv", "fullscreen": 2})));
        assert!(!hypr(json!({"class": "mpv", "fullscreen": 1})), "maximized");
        assert!(!hypr(json!({"class": "mpv", "fullscreen": 0})));
        assert!(
            hypr(json!({"fullscreen": true, "fullscreenMode": 0})),
            "before 0.42"
        );
        assert!(!hypr(json!({"fullscreen": true, "fullscreenMode": 1})));
        let tree = json!({"focused": false, "nodes": [
            {"focused": true, "app_id": "mpv", "fullscreen_mode": 1, "nodes": []}]});
        assert_eq!(
            sway_focus(&tree),
            Focus {
                app: Some("mpv".into()),
                fullscreen: true
            }
        );
        assert_eq!(sway_focus(&json!({"focused": false})), Focus::default());
    }

    #[test]
    fn reads_niris_replies() {
        let focused = json!({"Ok": {"FocusedWindow": {"id": 3, "app_id": "mpv"}}});
        assert_eq!(niri_focused(&focused).as_deref(), Some("mpv"));
        assert_eq!(niri_focused(&json!({"Ok": {"FocusedWindow": null}})), None);
        let windows = json!({"Ok": {"Windows": [{"app_id": "mpv"}, {"app_id": null}]}});
        assert_eq!(niri_windows(&windows), ["mpv"]);
    }

    #[test]
    fn reads_desktop_entries() {
        let mpv = "[Desktop Entry]\nType=Application\nName=mpv Media Player\nStartupWMClass=mpv\n\
                   [Desktop Action new]\nName=New window\n";
        let app = parse_desktop_entry(mpv, "mpv").unwrap();
        assert_eq!(
            (app.id.as_str(), app.name.as_str()),
            ("mpv", "mpv Media Player")
        );
        let files = "[Desktop Entry]\nName=Files\nType=Application\n";
        assert_eq!(
            parse_desktop_entry(files, "org.gnome.Nautilus").unwrap().id,
            "org.gnome.Nautilus"
        );
        assert!(parse_desktop_entry("[Desktop Entry]\nName=x\nNoDisplay=true\n", "x").is_none());
        assert!(parse_desktop_entry("[Desktop Entry]\nName=x\nType=Link\n", "x").is_none());
        assert!(parse_desktop_entry("[Desktop Entry]\nType=Application\n", "x").is_none());
    }
}
