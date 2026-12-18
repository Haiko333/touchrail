# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.6.0] - 2026-12-18

### Added

- Rails and corners ignore fingers that land while you type
  (`ignore_after_typing_ms`, 500 ms after each key by default), so a palm no longer
  changes the volume. Needs read access to the keyboards, through the optional
  `dist/72-touchrail-keyboards.rules`; `touchrail doctor` tells whether it is on.
- `pause_in_fullscreen`: rails and corners let every finger through while the
  focused window is fullscreen (Hyprland, Sway). Off by default.
- Double tap in corners (`double_tap` / `cmd_double_tap`). Only corners that have one
  make their single tap wait 0.25 s.
- `touchrail config` shows your fingers on the drawing as you touch the pad, and
  which ones a rail holds, to set rails' width and ends by eye.
- `seek` action: slide to move in the playing video or song, 5 s per step
  (`playerctl position`), on any desktop.
- `.deb` packages for Debian and Ubuntu (`amd64`, `arm64`) in each release, built by
  `pkg/deb/build-deb.sh`.

## [0.5.0] - 2026-12-16

### Added

- Rails for one app: `app = "mpv"` on a `[[zone]]` makes it apply only while that app
  has the focus, in place of the rail for every app where they overlap (Hyprland, Sway,
  niri). The config page shows the rails of each app and suggests the exact names of
  the apps open now and installed.
- Releases are built and published by CI when a tag is pushed, with static (musl)
  binaries for `x86_64` and `aarch64` that run on any distribution, packed with the
  udev rule, the systemd user service and the uinput autoload file.
- `action = "workspace"` works on Sway, niri, KDE Plasma and GNOME, not only Hyprland.
- On Sway and niri, built-in actions read your binds as on Hyprland: bound media keys
  are pressed, the others run `wpctl`, `brightnessctl` or `playerctl`.
- `touchrail doctor` and the config page name the desktop they detected.
- `touchrail record` writes what the touchpad sends, and `touchrail replay FILE` shows
  what a recording does with the config, without a touchpad. Recordings in
  `tests/recordings/` are replayed by the test suite.

## [0.4.0] - 2026-12-14

### Added

- More actions for taps, holds, inward swipes and corners: `keyboard_backlight_toggle`,
  `caps_lock`, `num_lock`, `screenshot` and `lock_screen`, also in the config page.
- Corners take a hold action too (`hold` / `cmd_hold`, finger resting 0.6 s), next to
  or instead of the tap action.

## [0.3.0] - 2026-12-14

### Added

- `touchrail config`: a local web page to see and edit the config. It draws the
  touchpad to scale with its rails and corners, shows what each action runs on the
  machine, and applies changes by rewriting `config.toml` (comments kept) and reloading
  the daemon. In English and French. Localhost only, opened through a private file
  so no secret appears in a command line; it stops when the page closes.
- The demo video shows the config page.

## [0.2.0] - 2026-12-14

### Added

- Built-in actions: `action = "volume"`, `brightness`, `keyboard_backlight`, `track`
  and `workspace` for rails; `mute`, `mic_mute`, `play_pause`, `next_track` and
  `previous_track` for taps, holds, inward swipes and corners. They press the media
  keys through a virtual keyboard, so every desktop applies them with its own on-screen
  display. On Hyprland, unbound keys fall back to `wpctl`, `brightnessctl`, `playerctl`
  or `hyprctl`.
- `hold` / `cmd_hold`: the finger resting 0.6 s on a rail.
- `swipe_in` / `cmd_swipe_in`: a quick move from a rail into the pad.
- `[[corner]]` entries: a tap in a corner runs an action.
- `from_percent` / `to_percent`: several rails on one edge.
- `touchrail doctor` shows what every action does on the machine.
- A technical demo video (`docs/demo.mp4`) and a README GIF, rendered by
  `docs/demo/make_demo.py`.

### Changed

- The default config uses `action = "volume"` and `action = "brightness"`, which work
  on any desktop. Configs with `cmd_up` / `cmd_down` keep working.

## [0.1.0] - 2026-12-14

### Added

- Edge rails on the left, right, top and bottom edges of a touchpad, in percent of
  the surface, with a movement threshold and dead corners.
- Slider mode (one command per step, optional acceleration) and swipe mode (one
  command per gesture), plus an optional command on a tap.
- Exclusive grab of the touchpad and an identical uinput copy, updated frame by frame,
  so touches outside the rails, clicks, scrolling and gestures keep working.
- Commands run one at a time per zone, with queued steps merged into
  `$TOUCHRAIL_STEPS`.
- Config reload on SIGHUP, keeping the running config if the new one is invalid.
- Reconnection when the touchpad disappears (for example around suspend) and recovery
  from dropped kernel events.
- `touchrail doctor`, `touchrail devices`, `touchrail check-config` and `--debug`.
- systemd user service, udev rule for seat-based access, uinput autoload, and an AUR
  `PKGBUILD` (`touchrail-git`).

[Unreleased]: https://github.com/Haiko333/touchrail/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/Haiko333/touchrail/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/Haiko333/touchrail/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/Haiko333/touchrail/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/Haiko333/touchrail/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Haiko333/touchrail/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Haiko333/touchrail/releases/tag/v0.1.0
