//! Built-in actions: what each one presses, and what it runs when a key would not work.
//!
//! Keys are the media keys of a laptop keyboard. Every desktop that handles those keys
//! (KDE, GNOME, Hyprland or Sway with media-key binds…) then does the rest itself, with
//! its own on-screen display. The fallback commands are used on Hyprland when the key is
//! not bound there, and for actions that have no key at all.

use evdev::KeyCode;
use serde::{Deserialize, Serialize};

/// A key, and the name Hyprland gives it in `hyprctl binds`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub code: KeyCode,
    pub xf86: &'static str,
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

const fn key(code: KeyCode, xf86: &'static str) -> Option<Key> {
    Some(Key { code, xf86 })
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
    pub const ALL: [PairAction; 5] = [
        PairAction::Volume,
        PairAction::Brightness,
        PairAction::KeyboardBacklight,
        PairAction::Track,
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
            PairAction::Workspace => "workspace",
        }
    }

    /// The up (or right) and down (or left) ways.
    pub fn ways(self) -> (Way, Way) {
        let (up_key, down_key, up_cmd, down_cmd) = match self {
            PairAction::Volume => (
                key(KeyCode::KEY_VOLUMEUP, "XF86AudioRaiseVolume"),
                key(KeyCode::KEY_VOLUMEDOWN, "XF86AudioLowerVolume"),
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
                key(KeyCode::KEY_BRIGHTNESSUP, "XF86MonBrightnessUp"),
                key(KeyCode::KEY_BRIGHTNESSDOWN, "XF86MonBrightnessDown"),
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
                key(KeyCode::KEY_KBDILLUMUP, "XF86KbdBrightnessUp"),
                key(KeyCode::KEY_KBDILLUMDOWN, "XF86KbdBrightnessDown"),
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
                key(KeyCode::KEY_NEXTSONG, "XF86AudioNext"),
                key(KeyCode::KEY_PREVIOUSSONG, "XF86AudioPrev"),
                run("playerctl next", "playerctl"),
                run("playerctl previous", "playerctl"),
            ),
            PairAction::Workspace => (
                None,
                None,
                // Lua configs (Hyprland 0.5x) take Lua after `dispatch`; others the
                // classic syntax.
                run(WORKSPACE_NEXT, "hyprctl"),
                run(WORKSPACE_PREVIOUS, "hyprctl"),
            ),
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
                key(KeyCode::KEY_MUTE, "XF86AudioMute"),
                run("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle", "wpctl"),
            ),
            OnceAction::MicMute => (
                key(KeyCode::KEY_MICMUTE, "XF86AudioMicMute"),
                run("wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle", "wpctl"),
            ),
            OnceAction::PlayPause => (
                key(KeyCode::KEY_PLAYPAUSE, "XF86AudioPlay"),
                run("playerctl play-pause", "playerctl"),
            ),
            OnceAction::NextTrack => (
                key(KeyCode::KEY_NEXTSONG, "XF86AudioNext"),
                run("playerctl next", "playerctl"),
            ),
            OnceAction::PreviousTrack => (
                key(KeyCode::KEY_PREVIOUSSONG, "XF86AudioPrev"),
                run("playerctl previous", "playerctl"),
            ),
            OnceAction::KeyboardBacklightToggle => (
                key(KeyCode::KEY_KBDILLUMTOGGLE, "XF86KbdLightOnOff"),
                run(KBD_TOGGLE, "brightnessctl"),
            ),
            // Lock keys act by themselves, with or without a compositor bind.
            OnceAction::CapsLock => (key(KeyCode::KEY_CAPSLOCK, "Caps_Lock"), None),
            OnceAction::NumLock => (key(KeyCode::KEY_NUMLOCK, "Num_Lock"), None),
            OnceAction::Screenshot => (key(KeyCode::KEY_SYSRQ, "Print"), None),
            OnceAction::LockScreen => (
                // KEY_SCREENLOCK in the kernel headers, named KEY_COFFEE by evdev.
                key(KeyCode::KEY_COFFEE, "XF86ScreenSaver"),
                run("loginctl lock-session", "loginctl"),
            ),
        };
        Way { key, fallback }
    }
}

/// Every program a fallback command needs, to look for on PATH.
pub fn fallback_tools() -> Vec<&'static str> {
    let pairs = PairAction::ALL.into_iter().flat_map(|a| {
        let (up, down) = a.ways();
        [up.fallback, down.fallback]
    });
    let onces = OnceAction::ALL.into_iter().map(|a| a.way().fallback);
    let mut tools: Vec<_> = pairs.chain(onces).flatten().map(|f| f.needs).collect();
    tools.sort_unstable();
    tools.dedup();
    tools
}

/// Every key the virtual keyboard must be able to press.
pub fn all_keys() -> Vec<KeyCode> {
    let pairs = PairAction::ALL.into_iter().flat_map(|a| {
        let (up, down) = a.ways();
        [up.key, down.key]
    });
    let onces = OnceAction::ALL.into_iter().map(|a| a.way().key);
    let mut keys: Vec<KeyCode> = pairs.chain(onces).flatten().map(|k| k.code).collect();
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
            let (up, down) = a.ways();
            for w in [up, down] {
                assert!(w.key.is_some() || w.fallback.is_some(), "{}", a.name());
            }
        }
        for a in OnceAction::ALL {
            let w = a.way();
            assert!(w.key.is_some() || w.fallback.is_some(), "{a:?}");
        }
    }

    #[test]
    fn every_fallback_tool_is_looked_for() {
        let tools = fallback_tools();
        for t in ["wpctl", "brightnessctl", "playerctl", "hyprctl", "loginctl"] {
            assert!(tools.contains(&t), "{t}");
        }
    }

    #[test]
    fn workspace_has_no_key_and_media_keys_are_listed_once() {
        assert_eq!(PairAction::Workspace.ways().0.key, None);
        let keys = all_keys();
        assert!(keys.contains(&KeyCode::KEY_VOLUMEUP) && keys.contains(&KeyCode::KEY_MICMUTE));
        let n = keys.len();
        let mut d = keys.clone();
        d.dedup();
        assert_eq!(d.len(), n);
    }
}
