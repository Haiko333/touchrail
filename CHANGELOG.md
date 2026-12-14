# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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

[Unreleased]: https://github.com/Haiko333/touchrail/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Haiko333/touchrail/releases/tag/v0.1.0
