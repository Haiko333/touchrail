# touchrail

Turn the edges of your Linux touchpad into sliders. Slide along the left edge for
volume, along the right edge for brightness, or bind any edge to any shell command.
Everywhere else, the touchpad works exactly as before: pointer, clicks, two-finger
scroll and your compositor's gestures.

<!-- TODO: replace with docs/demo.gif, a short recording of a slide on each edge with the OSD. -->
> *Demo GIF coming soon.*

- **Sliders and swipes** on the left, right, top and bottom edges, with optional
  acceleration and an optional command on a tap.
- **No cursor jump while you slide.** touchrail grabs the touchpad and replays every
  other touch through an identical virtual touchpad, so the desktop never sees the
  finger that is on a rail.
- **Nothing breaks outside the rails.** A second finger, a physical click, a palm or a
  sideways move hands the touch straight back to the desktop, in the same input frame.
- **Independent of the compositor.** It works below libinput, at the kernel input
  level, so it does not rely on compositor support (developed on Hyprland).
- Small Rust daemon, no runtime dependencies, a systemd user service, hot reload, and
  `touchrail doctor` to find out what is wrong.

## Contents

- [Install](#install)
- [Permissions](#permissions)
- [Start it](#start-it)
- [Configuration](#configuration)
- [Calibrate](#calibrate)
- [Commands](#commands)
- [How it works](#how-it-works)
- [Troubleshooting](#troubleshooting)
- [Limitations](#limitations)
- [Related projects](#related-projects)

## Install

### Arch Linux (AUR)

```sh
paru -S touchrail-git     # or yay -S touchrail-git
systemctl --user enable --now touchrail
```

The package installs the binary, the systemd user service, the udev rule that gives
you access to the touchpad (see [Permissions](#permissions)) and loads the `uinput`
module. Nothing else to do.

### Cargo

```sh
cargo install --locked touchrail
```

Cargo only installs the binary. Add the udev rule and the service yourself:

```sh
base=https://raw.githubusercontent.com/Haiko333/touchrail/main/dist
curl -fsSL "$base/71-touchrail.rules" | sudo tee /etc/udev/rules.d/71-touchrail.rules >/dev/null
echo uinput | sudo tee /etc/modules-load.d/touchrail.conf >/dev/null
sudo modprobe uinput
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=input --subsystem-match=misc --action=change

mkdir -p ~/.config/systemd/user
curl -fsSL "$base/touchrail.service" \
  | sed "s|/usr/bin/touchrail|$HOME/.cargo/bin/touchrail|" \
  > ~/.config/systemd/user/touchrail.service
systemctl --user daemon-reload
systemctl --user enable --now touchrail
```

### From source

```sh
git clone https://github.com/Haiko333/touchrail && cd touchrail
cargo build --release
sudo install -Dm755 target/release/touchrail /usr/local/bin/touchrail
sudo install -Dm644 dist/71-touchrail.rules /etc/udev/rules.d/71-touchrail.rules
sudo install -Dm644 dist/touchrail-modules-load.conf /etc/modules-load.d/touchrail.conf
sudo modprobe uinput
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=input --subsystem-match=misc --action=change
sed 's|/usr/bin/|/usr/local/bin/|' dist/touchrail.service \
  | install -Dm644 /dev/stdin ~/.config/systemd/user/touchrail.service
systemctl --user daemon-reload
systemctl --user enable --now touchrail
```

Run `touchrail doctor` afterwards: it checks every step above.

## Permissions

touchrail runs as you, not as root. It needs to read the touchpad under `/dev/input`
and to create the virtual touchpad through `/dev/uinput`.

**Recommended: the udev rule** [`dist/71-touchrail.rules`](dist/71-touchrail.rules).
It gives the person signed in at the computer access to **touchpads only** and to
`/dev/uinput`. Access follows your login session, and it works at once, with no
need to log out.

**Alternative: the `input` group.** Run `sudo usermod -aG input "$USER"`, then log out
and back in. You still need `/dev/uinput` access, so keep the rule's uinput line.
Be aware that the group also lets every program you run read every keyboard,
passwords included.

**Security note.** Write access to `/dev/uinput` lets your programs create virtual
input devices. Those devices can type into your own session. The rule gives that
access only to the user at the local seat, never to other accounts. This is the same
access gaming packages such as `steam-devices` grant.

## Start it

**systemd (recommended).** The package ships a user service tied to your graphical
session:

```sh
systemctl --user enable --now touchrail
journalctl --user -u touchrail -f     # logs
systemctl --user reload touchrail     # after editing the config
```

**Without systemd, or to keep it in your compositor config**, start it with your session
instead. Use one method, not both: a second instance refuses to start.

```ini
# Hyprland (hyprland.conf)
exec-once = touchrail
# Sway (config)
exec touchrail
```

## Configuration

The config lives in `~/.config/touchrail/config.toml`. It is written with the defaults
below on first run. Distances are **percentages of the touchpad surface**, so a config
works on any touchpad size.

```toml
threshold_percent = 3.0      # travel along the edge before a rail takes the finger
dead_corner_percent = 10.0   # rails never start in the first/last 10% of their edge

[[zone]]
edge = "left"                # left | right | top | bottom
width_percent = 8.0          # how far the rail reaches into the pad
step_distance_percent = 4.0  # one step every 4% of travel
cmd_up = "wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ $((5 * TOUCHRAIL_STEPS))%+"
cmd_down = "wpctl set-volume @DEFAULT_AUDIO_SINK@ $((5 * TOUCHRAIL_STEPS))%-"

[[zone]]
edge = "right"
width_percent = 8.0
step_distance_percent = 4.0
cmd_up = "brightnessctl -q set $((5 * TOUCHRAIL_STEPS))%+"
cmd_down = "brightnessctl -q --min-value=1% set $((5 * TOUCHRAIL_STEPS))%-"
```

| Key | Default | Meaning |
|---|---|---|
| `device` | auto | `/dev/input/...` path, or part of the device name. Auto picks the built-in touchpad. |
| `threshold_percent` | `3.0` | Travel along the edge before the rail takes over. Shorter moves and taps stay normal touches. |
| `dead_corner_percent` | `10.0` | Rails do not start this close to either end of their edge, so corner clicks keep working. |
| `edge` | required | `left`, `right`, `top` or `bottom`. |
| `mode` | `"slider"` | `"slider"` runs a command every step. `"swipe"` runs one command when the finger has travelled `step_distance_percent`. |
| `width_percent` | required | Width of the rail, from the edge. |
| `step_distance_percent` | required | Travel per step (slider) or to trigger (swipe). |
| `acceleration` | `0.0` | Sliders only, `0` to `10`. Fast slides count extra steps, up to `1 + 3 × acceleration` times. |
| `cmd_up`, `cmd_down` | required | Up on left/right edges, right on top/bottom edges. |
| `cmd_tap` | none | Runs on a short tap in the rail. Without it, a tap clicks as usual. |

**How commands run.** Commands run with `sh -c`, one at a time per zone, so a
`+5%` and a `-5%` never finish out of order. Steps you make while a command is
running are merged, and the next run receives their number in `$TOUCHRAIL_STEPS`.
A command that does not mention `TOUCHRAIL_STEPS` simply runs once per step.
A zone command still running after 10 seconds is killed, so one hung command cannot
block its rail.

Apply changes with `systemctl --user reload touchrail` (or `kill -HUP`). An invalid
file is reported in the log and the running config stays in place. Check a file
without touching the daemon with `touchrail check-config`.

### Examples

```toml
# Mute with a tap on the volume rail.
cmd_tap = "wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"

# Media on the top edge: swipe right/left for next/previous, tap to play or pause.
[[zone]]
edge = "top"
mode = "swipe"
width_percent = 6.0
step_distance_percent = 15.0
cmd_up = "playerctl next"
cmd_down = "playerctl previous"
cmd_tap = "playerctl play-pause"

# Use your shell's on-screen display, for example DankMaterialShell:
cmd_up = "dms ipc call audio increment $((5 * TOUCHRAIL_STEPS))"
cmd_down = "dms ipc call audio decrement $((5 * TOUCHRAIL_STEPS))"
```

Avoid rails on the **bottom edge of a clickpad**: it is where you press to click. A
click always cancels a rail, but the rail would take the finger that you rest there
before you press.

## Calibrate

Stop the service and run touchrail in the foreground with `--debug`:

```sh
systemctl --user stop touchrail
touchrail --debug
```

Every frame shows where each finger is, in percent, and what touchrail does with it:

```text
[  10234ms] slot0 x=  4.1% y= 52.3% zone=left | pending (hidden)
[  10251ms] slot0 x=  4.0% y= 48.9% zone=left | active (hidden)
[  10251ms] step up on left
[  12007ms] slot0 x= 47.5% y= 60.2% zone=- | passthrough
```

Slide along each edge. If the rail misses your finger, raise `width_percent`. If it
catches touches you meant for the pointer, lower it or raise `threshold_percent`.
Press Ctrl+C when done, then `systemctl --user start touchrail`.

## Commands

| Command | What it does |
|---|---|
| `touchrail` | Run the daemon (what the service does). `--debug` prints positions and steps. |
| `touchrail doctor` | Check the config, permissions, uinput, the touchpad, the service and each command. |
| `touchrail devices` | List the touchpads the kernel sees, with access and type. |
| `touchrail check-config` | Validate the config and exit. |

All of them take `--config PATH`.

## How it works

touchrail opens the touchpad and takes an exclusive grab on it, so libinput no longer
reads it directly. It creates a virtual touchpad through uinput with the same name,
ids, properties and axis resolution. libinput, your compositor's per-device settings
and libinput's hardware quirks therefore treat the copy like the original.

Each input frame (`SYN_REPORT`) updates a model of the real pad. touchrail then sends
the virtual pad the difference between what it should show and what it shows.
Hiding or revealing a finger never leaves a half-updated multitouch slot. A finger
handed back to the desktop appears as a fresh touch at its current position, in the
same frame as the event that caused it. A click is therefore always seen with the
finger already down, and clickpad soft buttons stay right.

```text
Idle ── one finger lands in a rail ──> Pending (hidden)
     └─ any other touch ─────────────> Passthrough
Pending ── travels along the edge ≥ threshold ──> Active (hidden)
        ├─ 2nd finger, click, palm, sideways ──> Passthrough (finger revealed)
        └─ lifts quickly ──> tap: cmd_tap, or replayed as a normal tap
Active ── every step_distance ──> cmd_up / cmd_down
       ├─ 2nd finger, click, palm ──> Passthrough (finger revealed)
       └─ lifts ──> Idle
Passthrough ── all fingers lifted ──> Idle
```

Once a rail is active, the finger may drift off the edge: the slide continues until
you lift it.

touchrail releases the grab and lifts every virtual finger on SIGTERM and SIGINT. If
the process dies anyway, the kernel drops the grab and the touchpad works again at
once. If the touchpad disappears, for example around suspend, touchrail waits for
it and takes it again. Dropped kernel events (`SYN_DROPPED`) are recovered by reading
the pad's state back from the kernel.

## Troubleshooting

Start with `touchrail doctor`; it names what is missing.

- **"no touchpad found" / "no read access".** The udev rule is not installed, or the
  device was not re-triggered. Run the `udevadm` commands from [Install](#install), or
  log out and back in. `touchrail devices` shows what the kernel sees.
- **"/dev/uinput is missing".** Run `sudo modprobe uinput`. The packaged
  `modules-load.d` file loads it at boot.
- **"cannot grab … (is another program grabbing it?)".** Another tool holds the
  touchpad exclusively: input remappers, gesture daemons, or software-KVM tools such
  as Beamer or Input Leap while they drive this machine. Stop it, or use one tool.
- **"touchrail is already running".** The service is up. Stop it before running
  `touchrail --debug`.
- **The wrong touchpad is used.** Set `device` to a path from `touchrail devices`. A
  stable `/dev/input/by-path/...` link is better than `eventN`.
- **The pointer misbehaves.** Stop touchrail (`systemctl --user stop touchrail`); the
  real touchpad comes back immediately. Please open an issue with the output of
  `touchrail doctor`, `touchrail --debug` while reproducing, and `libinput list-devices`.
- **A command does nothing.** Commands run in the service's environment. Check
  `journalctl --user -u touchrail`: a failing command is logged with its exit status.

## Limitations

- **Your compositor sees two touchpads with the same name.** The real one is grabbed
  and silent; the copy does the work. Hyprland adds `-1` to the second name, so a
  per-device block must use `…-touchpad-1`. Global `touchpad { }` settings apply to
  both, and that is the common case.
- **libinput's device group differs** between the copy and the real pad, because the
  `evdev` crate cannot copy the `phys` path yet. Only tablet pairing uses device groups.
- **Palm while typing.** libinput's disable-while-typing works on the copy, but it
  never sees the touch a rail holds back. A palm that lands on a rail and travels
  along it can still trigger a step. Palm reports from the firmware, the threshold and
  the dead corners keep this rare.
- **A long press on a rail does nothing.** A touch that rests on a rail for more than
  180 ms and lifts without moving is held back like a slide that never started. It
  does not reach the desktop as a click. Shorter taps click (or run `cmd_tap`).
- **One touchpad** is handled at a time.
- **Built-in USB touchpads** (rare) are tagged as external on the copy, so libinput
  will not pair disable-while-typing with them.
- Multitouch type-B touchpads only. That covers every touchpad libinput supports
  as a touchpad today.

## Related projects

- [Bezel](https://github.com/indra55/bezel): edge gestures with per-finger-count
  bindings, a configuration TUI and per-app contexts.
- [assembledev/edgepad](https://github.com/assembledev/edgepad): edge sliders, swipes
  and taps, with Debian packages.
- [Fusuma](https://github.com/iberianpig/fusuma) and
  [Touchégg](https://github.com/JoseExposito/touchegg): multi-finger gesture
  recognizers.

touchrail focuses on staying invisible to the desktop: no lost clicks, no broken
two-finger scroll, a byte-for-byte copy of the device. It also keeps a small config.

## License

[MIT](LICENSE)
