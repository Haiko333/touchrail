//! Built-in actions: what each one presses, and what it runs when a key would not work.
//!
//! Keys are the media keys of a laptop keyboard. Every desktop that handles those keys
//! (KDE, GNOME, Hyprland, Sway or niri with media-key binds…) then does the rest itself, with
//! its own on-screen display. The fallback commands are used on Hyprland, Sway and niri
//! when the key is not bound there, and for actions that have no key at all.

use evdev::KeyCode;
use serde::{Deserialize, Serialize};

/// The desktop touchrail runs under: it decides how a built-in action is performed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Desktop {
    Hyprland,
    Sway,
    Niri,
    Kde,
    Gnome,
    #[default]
    Other,
}

impl Desktop {
    pub const ALL: [Desktop; 6] = [
        Desktop::Hyprland,
        Desktop::Sway,
        Desktop::Niri,
        Desktop::Kde,
        Desktop::Gnome,
        Desktop::Other,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Desktop::Hyprland => "Hyprland",
            Desktop::Sway => "Sway",
            Desktop::Niri => "niri",
            Desktop::Kde => "KDE Plasma",
            Desktop::Gnome => "GNOME",
            Desktop::Other => "this desktop",
        }
    }
}

/// Keys pressed together (modifiers first), and the name compositors give them in their
/// bind lists (`XF86AudioMute`, `Super+Page_Down`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub codes: &'static [KeyCode],
    pub name: &'static str,
}

/// A command and the program it needs on PATH.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fallback {
    pub cmd: &'static str,
    pub needs: &'static str,
}

// hyprctl prints "ok" on success; its exit code is not reliable across versions.
const WORKSPACE_NEXT: &str = "[ \"$(hyprctl dispatch \"hl.dsp.focus({ workspace = 'e+$TOUCHRAIL_STEPS' })\" 2>&1)\" = ok ] || hyprctl dispatch workspace \"e+$TOUCHRAIL_STEPS\" >/dev/null";
const WORKSPACE_PREVIOUS: &str = "[ \"$(hyprctl dispatch \"hl.dsp.focus({ workspace = 'e-$TOUCHRAIL_STEPS' })\" 2>&1)\" = ok ] || hyprctl dispatch workspace \"e-$TOUCHRAIL_STEPS\" >/dev/null";
// KWin's own global shortcuts, which exist whether or not the user gave them keys.
const KWIN_NEXT: &str = "dbus-send --session --type=method_call --dest=org.kde.kglobalaccel /component/kwin org.kde.kglobalaccel.Component.invokeShortcut 'string:Switch to Next Desktop'";
const KWIN_PREVIOUS: &str = "dbus-send --session --type=method_call --dest=org.kde.kglobalaccel /component/kwin org.kde.kglobalaccel.Component.invokeShortcut 'string:Switch to Previous Desktop'";

macro_rules! key {
    ($name:literal, $($code:ident),+) => {
        Some(Key { codes: &[$(KeyCode::$code),+], name: $name })
    };
}

const fn run(cmd: &'static str, needs: &'static str) -> Option<Fallback> {
    Some(Fallback { cmd, needs })
}

/// Actions for sliders and swipes: one direction up (or right), one down (or left).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PairAction {
    Volume,
    Brightness,
    KeyboardBacklight,
    Track,
    /// Move in the playing track or video, 5 s per step (MPRIS, through playerctl).
    Seek,
    Workspace,
}

/// Actions for taps, holds, inward swipes and corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnceAction {
    Mute,
    MicMute,
    PlayPause,
    NextTrack,
    PreviousTrack,
    KeyboardBacklightToggle,
    CapsLock,
    NumLock,
    Screenshot,
    LockScreen,
}

impl PairAction {
    pub const ALL: [PairAction; 6] = [
        PairAction::Volume,
        PairAction::Brightness,
        PairAction::KeyboardBacklight,
        PairAction::Track,
        PairAction::Seek,
        PairAction::Workspace,
    ];
}

/// How to perform one direction of an action. Fallbacks read `$TOUCHRAIL_STEPS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Way {
    pub key: Option<Key>,
    pub fallback: Option<Fallback>,
}

impl PairAction {
    pub fn name(self) -> &'static str {
        match self {
            PairAction::Volume => "volume",
            PairAction::Brightness => "brightness",
            PairAction::KeyboardBacklight => "keyboard_backlight",
            PairAction::Track => "track",
            PairAction::Seek => "seek",
            PairAction::Workspace => "workspace",
        }
    }

    /// The up (or right) and down (or left) ways on `desktop`. Only `workspace` differs
    /// from one desktop to another: there is no key for it.
    pub fn ways(self, desktop: Desktop) -> (Way, Way) {
        let (up_key, down_key, up_cmd, down_cmd) = match self {
            PairAction::Volume => (
                key!("XF86AudioRaiseVolume", KEY_VOLUMEUP),
                key!("XF86AudioLowerVolume", KEY_VOLUMEDOWN),
                run(
                    "wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ $((5 * TOUCHRAIL_STEPS))%+",
                    "wpctl",
                ),
                run(
                    "wpctl set-volume @DEFAULT_AUDIO_SINK@ $((5 * TOUCHRAIL_STEPS))%-",
                    "wpctl",
                ),
            ),
            PairAction::Brightness => (
                key!("XF86MonBrightnessUp", KEY_BRIGHTNESSUP),
                key!("XF86MonBrightnessDown", KEY_BRIGHTNESSDOWN),
                run(
                    "brightnessctl -q set $((5 * TOUCHRAIL_STEPS))%+",
                    "brightnessctl",
                ),
                run(
                    "brightnessctl -q --min-value=1% set $((5 * TOUCHRAIL_STEPS))%-",
                    "brightnessctl",
                ),
            ),
            PairAction::KeyboardBacklight => (
                key!("XF86KbdBrightnessUp", KEY_KBDILLUMUP),
                key!("XF86KbdBrightnessDown", KEY_KBDILLUMDOWN),
                run(
                    "brightnessctl -q -d '*kbd_backlight*' set \"$TOUCHRAIL_STEPS+\"",
                    "brightnessctl",
                ),
                run(
                    "brightnessctl -q -d '*kbd_backlight*' set \"$TOUCHRAIL_STEPS-\"",
                    "brightnessctl",
                ),
            ),
            PairAction::Track => (
                key!("XF86AudioNext", KEY_NEXTSONG),
                key!("XF86AudioPrev", KEY_PREVIOUSSONG),
                run("playerctl next", "playerctl"),
                run("playerctl previous", "playerctl"),
            ),
            // No media key seeks in every player: always the command.
            PairAction::Seek => (
                None,
                None,
                run("playerctl position $((5 * TOUCHRAIL_STEPS))+", "playerctl"),
                run("playerctl position $((5 * TOUCHRAIL_STEPS))-", "playerctl"),
            ),
            PairAction::Workspace => match desktop {
                // Lua configs (Hyprland 0.5x) take Lua after `dispatch`; others the
                // classic syntax.
                Desktop::Hyprland => (
                    None,
                    None,
                    run(WORKSPACE_NEXT, "hyprctl"),
                    run(WORKSPACE_PREVIOUS, "hyprctl"),
                ),
                Desktop::Sway => (
                    None,
                    None,
                    run("swaymsg -q workspace next_on_output", "swaymsg"),
                    run("swaymsg -q workspace prev_on_output", "swaymsg"),
                ),
                // niri stacks workspaces vertically: the next one is below.
                Desktop::Niri => (
                    None,
                    None,
                    run("niri msg action focus-workspace-down", "niri"),
                    run("niri msg action focus-workspace-up", "niri"),
                ),
                Desktop::Kde => (
                    None,
                    None,
                    run(KWIN_NEXT, "dbus-send"),
                    run(KWIN_PREVIOUS, "dbus-send"),
                ),
                // GNOME Shell has no public command for it: press its default shortcut.
                Desktop::Gnome => (
                    key!("Super+Page_Down", KEY_LEFTMETA, KEY_PAGEDOWN),
                    key!("Super+Page_Up", KEY_LEFTMETA, KEY_PAGEUP),
                    None,
                    None,
                ),
                Desktop::Other => (None, None, None, None),
            },
        };
        (
            Way {
                key: up_key,
                fallback: up_cmd,
            },
            Way {
                key: down_key,
                fallback: down_cmd,
            },
        )
    }
}

/// Off when it is on, full when it is off: brightnessctl has no toggle of its own.
const KBD_TOGGLE: &str = "d='*kbd_backlight*'; if [ \"$(brightnessctl -d \"$d\" get)\" -gt 0 ]; \
                          then brightnessctl -q -d \"$d\" set 0; else brightnessctl -q -d \"$d\" set 100%; fi";

impl OnceAction {
    pub const ALL: [OnceAction; 10] = [
        OnceAction::Mute,
        OnceAction::MicMute,
        OnceAction::PlayPause,
        OnceAction::NextTrack,
        OnceAction::PreviousTrack,
        OnceAction::KeyboardBacklightToggle,
        OnceAction::CapsLock,
        OnceAction::NumLock,
        OnceAction::Screenshot,
        OnceAction::LockScreen,
    ];

    pub fn way(self) -> Way {
        let (key, fallback) = match self {
            OnceAction::Mute => (
                key!("XF86AudioMute", KEY_MUTE),
                run("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle", "wpctl"),
            ),
            OnceAction::MicMute => (
                key!("XF86AudioMicMute", KEY_MICMUTE),
                run("wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle", "wpctl"),
            ),
            OnceAction::PlayPause => (
                key!("XF86AudioPlay", KEY_PLAYPAUSE),
                run("playerctl play-pause", "playerctl"),
            ),
            OnceAction::NextTrack => (
                key!("XF86AudioNext", KEY_NEXTSONG),
                run("playerctl next", "playerctl"),
            ),
            OnceAction::PreviousTrack => (
                key!("XF86AudioPrev", KEY_PREVIOUSSONG),
                run("playerctl previous", "playerctl"),
            ),
            OnceAction::KeyboardBacklightToggle => (
                key!("XF86KbdLightOnOff", KEY_KBDILLUMTOGGLE),
                run(KBD_TOGGLE, "brightnessctl"),
            ),
            // Lock keys act by themselves, with or without a compositor bind.
            OnceAction::CapsLock => (key!("Caps_Lock", KEY_CAPSLOCK), None),
            OnceAction::NumLock => (key!("Num_Lock", KEY_NUMLOCK), None),
            OnceAction::Screenshot => (key!("Print", KEY_SYSRQ), None),
            OnceAction::LockScreen => (
                // KEY_SCREENLOCK in the kernel headers, named KEY_COFFEE by evdev.
                key!("XF86ScreenSaver", KEY_COFFEE),
                run("loginctl lock-session", "loginctl"),
            ),
        };
        Way { key, fallback }
    }
}

/// The ways of every pair action on every desktop.
fn all_pair_ways() -> impl Iterator<Item = (Way, Way)> {
    PairAction::ALL
        .into_iter()
        .flat_map(|a| Desktop::ALL.into_iter().map(move |d| a.ways(d)))
}

/// Every program a fallback command needs, to look for on PATH.
pub fn fallback_tools() -> Vec<&'static str> {
    let pairs = all_pair_ways().flat_map(|(up, down)| [up.fallback, down.fallback]);
    let onces = OnceAction::ALL.into_iter().map(|a| a.way().fallback);
    let mut tools: Vec<_> = pairs.chain(onces).flatten().map(|f| f.needs).collect();
    tools.sort_unstable();
    tools.dedup();
    tools
}

/// Every key the virtual keyboard must be able to press.
pub fn all_keys() -> Vec<KeyCode> {
    let pairs = all_pair_ways().flat_map(|(up, down)| [up.key, down.key]);
    let onces = OnceAction::ALL.into_iter().map(|a| a.way().key);
    let mut keys: Vec<KeyCode> = pairs
        .chain(onces)
        .flatten()
        .flat_map(|k| k.codes.iter().copied())
        .collect();
    keys.sort_by_key(|k| k.0);
    keys.dedup();
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_a_way_to_run_in_each_direction() {
        for a in PairAction::ALL {
            for d in Desktop::ALL {
                if (a, d) == (PairAction::Workspace, Desktop::Other) {
                    continue;
                }
                let (up, down) = a.ways(d);
                for w in [up, down] {
                    assert!(
                        w.key.is_some() || w.fallback.is_some(),
                        "{} {d:?}",
                        a.name()
                    );
                }
            }
        }
        for a in OnceAction::ALL {
            let w = a.way();
            assert!(w.key.is_some() || w.fallback.is_some(), "{a:?}");
        }
    }

    #[test]
    fn seek_moves_forward_up_and_back_down_on_every_desktop() {
        for d in Desktop::ALL {
            let (fwd, back) = PairAction::Seek.ways(d);
            assert_eq!(fwd.key, None);
            assert!(fwd.fallback.unwrap().cmd.ends_with(")+"));
            assert!(back.fallback.unwrap().cmd.ends_with(")-"));
        }
    }

    #[test]
    fn every_fallback_tool_is_looked_for() {
        let tools = fallback_tools();
        for t in [
            "wpctl",
            "brightnessctl",
            "playerctl",
            "hyprctl",
            "loginctl",
            "swaymsg",
            "niri",
            "dbus-send",
        ] {
            assert!(tools.contains(&t), "{t}");
        }
    }

    #[test]
    fn workspace_is_a_shortcut_only_on_gnome_and_keys_are_listed_once() {
        assert_eq!(PairAction::Workspace.ways(Desktop::Hyprland).0.key, None);
        let (next, _) = PairAction::Workspace.ways(Desktop::Gnome);
        assert_eq!(
            next.key.map(|k| k.codes),
            Some(&[KeyCode::KEY_LEFTMETA, KeyCode::KEY_PAGEDOWN][..])
        );
        let keys = all_keys();
        assert!(keys.contains(&KeyCode::KEY_VOLUMEUP) && keys.contains(&KeyCode::KEY_MICMUTE));
        assert!(keys.contains(&KeyCode::KEY_LEFTMETA) && keys.contains(&KeyCode::KEY_PAGEUP));
        let n = keys.len();
        let mut d = keys.clone();
        d.dedup();
        assert_eq!(d.len(), n);
    }
}
