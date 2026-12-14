# Contributing to touchrail

Thanks for helping. Bug reports with logs are as valuable as code.

## Reporting a bug

Use the bug report template and include:

- the output of `touchrail doctor`,
- the output of `touchrail --debug` while you reproduce the problem (stop the service
  first: `systemctl --user stop touchrail`),
- `libinput list-devices` (package `libinput-tools` on Arch),
- your `~/.config/touchrail/config.toml`.

## Development

```sh
cargo build
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

CI runs the same commands, plus a build with the minimum supported Rust version
(`rust-version` in `Cargo.toml`).

Run a development build against your touchpad without touching the installed service:

```sh
systemctl --user stop touchrail
cargo run -- --debug --config ./my-test-config.toml
```

If the pointer stops responding, press Ctrl+C or run `pkill touchrail`: the kernel
releases the grab as soon as the process exits.

## Code layout

| File | Role | Needs hardware |
|---|---|---|
| `src/gesture.rs` | Zone hit tests and the gesture state machine | no, unit tested |
| `src/mirror.rs` | Real and virtual multitouch state, frame diffs | no, unit tested |
| `src/config.rs` | Config parsing and validation | no, unit tested |
| `src/action.rs` | Command queue per zone | no, unit tested (runs `sh`) |
| `src/device.rs` | Finding, grabbing and cloning the touchpad | yes |
| `src/daemon.rs` | Event loop, signals, reload, reconnection | yes |
| `src/doctor.rs` | `doctor`, `devices`, `check-config` | partly |

Logic changes in `gesture.rs` and `mirror.rs` should come with a test. Most bugs there
can be written as a sequence of frames: see the existing tests for helpers.

## Commits and pull requests

- One logical change per commit, message as `type: description` with `type` one of
  `feat`, `fix`, `refactor`, `docs`, `test`, `chore`, `perf`, `ci`, `build`.
- Add a line under `## [Unreleased]` in `CHANGELOG.md` for user-visible changes.
- By contributing, you agree to license your work under the MIT license.
