# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

touchrail is a Rust daemon (single binary, edition 2024, MSRV 1.89) that turns the edges of a
Linux touchpad into sliders and tap/hold/swipe/corner triggers. It works at the evdev/uinput
level, below libinput and the compositor. User-facing docs: `README.md`; contributor notes:
`CONTRIBUTING.md`.

## Commands

```sh
cargo build
cargo test                                   # all unit tests, no hardware needed
cargo test gesture::                         # one module's tests
cargo test <test_name_substring>             # a single test
cargo fmt --check
cargo clippy --all-targets -- -D warnings    # CI fails on any warning
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, `cargo test --locked` on stable and on
the MSRV toolchain (1.89): don't use std APIs newer than that.

Running against a real touchpad (grabs it exclusively; Ctrl+C or `pkill touchrail` releases it):

```sh
systemctl --user stop touchrail
cargo run -- --debug --config ./my-test-config.toml
```

Other subcommands: `config` (local web editor), `doctor`, `devices`, `check-config`, all
taking `--config PATH`. Only one daemon per user (lock file in `$XDG_RUNTIME_DIR`, holding the pid).

## Architecture

Data path, per input frame (`SYN_REPORT`). `engine.rs` holds the hardware-free part
(mirror + gesture → effects and virtual-pad frames); the daemon and `touchrail replay`
both drive it:

1. `device.rs` finds the touchpad, takes an exclusive grab (`EVIOCGRAB`) and creates a
   virtual clone through uinput with the same name, ids, properties and resolution, so
   libinput quirks and per-device settings still apply.
2. `daemon.rs` is the event loop: reads frames, handles SIGHUP (reload; an invalid config is
   logged and the old one kept), SIGTERM/SIGINT (lift virtual fingers, release grab),
   device loss/reconnection, and `SYN_DROPPED` (re-reads kernel state).
3. `mirror.rs` models the real pad and what the virtual pad already shows, and emits only
   the diff. Hiding/revealing a finger is done here so no multitouch slot is half-updated;
   a revealed finger appears as a fresh touch in the same frame as its cause.
4. `gesture.rs` is the state machine (Idle → Pending → Active/Spent, or Passthrough) that
   decides per frame whether a finger belongs to a rail or corner. The diagram in its module
   doc is the reference. Distances are percentages of the pad surface.
5. `exec.rs` + `catalog.rs` resolve each configured action into what to do on *this* machine.
   `exec::detect` finds the `Desktop` (Hyprland, Sway, niri by their IPC sockets; KDE,
   GNOME from `$XDG_CURRENT_DESKTOP`). KDE/GNOME/other: press the key (chords allowed)
   through a virtual keyboard ("touchrail media keys"). Hyprland/Sway/niri: press it only
   if the user bound it (read from `hyprctl binds`, `swaymsg -t get_config`, niri's
   `config.kdl`), else run the fallback command. `workspace` has a per-desktop way.
   `doctor` and the config page show this resolution.
6. `focus.rs` asks Hyprland/Sway/niri sockets which app has the focus, only when a finger
   lands on a rail with `app` (`Gesture::wants_focus`); the matching app's rail wins in
   `Gesture::zone_at`. It also lists open and installed (`.desktop`) apps for the page.
7. `live.rs`: a Unix socket in `$XDG_RUNTIME_DIR` where the daemon writes the fingers
   (JSON lines, ~30/s, only while a client listens, never blocking); `touchrail config`
   follows it and serves the latest at `/api/live` for the page's live drawing.
8. `action.rs` runs shell commands (`sh -c`), one at a time per zone; steps arriving while
   one runs are merged into a net count passed as `$TOUCHRAIL_STEPS`; 10 s timeout.

`config.rs` parses/validates TOML; the default config is `config.example.toml`, embedded
with `include_str!` and written on first run. Changing config keys means updating
`config.example.toml`, the README tables, and the config page.

`ui/` is `touchrail config`: a `tiny_http` server on 127.0.0.1 serving a single embedded
page (`ui/index.html`, vanilla JS, EN/FR strings in its `I18N` object, embedded font).
Security model (in `ui/mod.rs`): random token on every API call, Host and Origin checks
against DNS rebinding, server stops shortly after the page closes. `ui/save.rs` writes the
edited config with `toml_edit`, keeping the user's comments and layout, then reloads the
daemon via the pid in the lock file. Visual rules for that page: `docs/config-ui/DESIGN.md`.

## Conventions

- Logic changes in `gesture.rs` and `mirror.rs` come with a test, written as a sequence of
  frames using the helpers in each module's `mod tests` (e.g. `gesture()`, `t(x, y)`).
  `device.rs` and `daemon.rs` need hardware and are not unit tested.
- Real-touchpad regressions: `touchrail record > x.rec` on a machine with a touchpad,
  put it in `tests/recordings/`, inspect with `touchrail replay`, assert in `src/record.rs`
  tests. Files there are text (`touchrail-recording 1` header, then `ms type code value`).
- User-visible changes get a line under `## [Unreleased]` in `CHANGELOG.md`.
- Commit types: `feat`, `fix`, `refactor`, `docs`, `test`, `chore`, `perf`, `ci`, `build`.
- `docs/demo/make_demo.py` regenerates `docs/demo.mp4` and `docs/demo.gif` (needs
  `rsvg-convert` and `ffmpeg`); see `docs/demo/README.md`.
- `design-lab/`, `.shots/`, `.superpowers/` are scratch design material (gitignored).
- `dist/` holds the udev rule, systemd user service and uinput modules-load file; the AUR
  `PKGBUILD`, `pkg/deb/build-deb.sh`, the README install steps and the release archives
  all use it.
- Releasing: bump `version` in `Cargo.toml`, move `## [Unreleased]` to `## [X.Y.Z]` in
  `CHANGELOG.md`, push tag `vX.Y.Z`. `.github/workflows/release.yml` checks the tag
  against `Cargo.toml`, builds static musl binaries (x86_64, aarch64) and `.deb` packages, and
  publishes them with `dist/` and the CHANGELOG section as notes. Then `cargo publish`
  from the tag (crates.io).
