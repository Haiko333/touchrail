# touchrail

Turn the edges of your Linux touchpad into sliders. Slide along the left edge for
volume, along the right edge for brightness, or bind any edge to any shell command.
It works the same on KDE Plasma, GNOME, Hyprland, Sway and other desktops.
Everywhere else, the touchpad works exactly as before: pointer, clicks, two-finger
scroll and your compositor's gestures.

![touchrail: a finger sliding on the left edge changes the volume while the gesture state and debug log update; the rest of the pad moves the pointer; taps, holds, inward swipes and corner taps trigger actions; a rail meant for mpv seeks the video only while mpv has the focus](docs/demo.gif)

▶ [Watch the full technical walkthrough (55 s)](docs/demo.mp4): the event pipeline,
the gesture state machine, rails for one app, the config page and the evdev frames of a click.

- **Sliders and swipes** on the left, right, top and bottom edges, with optional
  acceleration, plus taps, holds and inward swipes on rails, and taps in corners.
- **Built-in actions that work everywhere.** `action = "volume"` presses your
  keyboard's volume keys, so every desktop applies it with its own on-screen
  display. On Hyprland, keys you have not bound fall back to `wpctl`, `brightnessctl`,
  `playerctl` or `hyprctl`.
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

### Arch Linux

The `touchrail-git` package is not on the AUR yet (AUR registration is temporarily
closed). Build the same package from this repository with `makepkg`:

```sh
git clone https://github.com/Haiko333/touchrail
cd touchrail/pkg/aur
makepkg -si
systemctl --user enable --now touchrail
```

The package installs the binary, the systemd user service, the udev rule that gives
you access to the touchpad (see [Permissions](#permissions)) and loads the `uinput`
module. Nothing else to do.

### Debian, Ubuntu

Each [release](https://github.com/Haiko333/touchrail/releases/latest) has a `.deb` for
`amd64` and `arm64` (`dpkg --print-architecture`). Download it, then:

```sh
sudo apt install ./touchrail_*.deb
systemctl --user enable --now touchrail
```

Like the Arch package, it installs the binary, the service, the udev rule and the
`uinput` autoload.

### Any distribution: prebuilt binary

Fedora, openSUSE and the others: each
[release](https://github.com/Haiko333/touchrail/releases/latest) has an archive for
`x86_64` and `aarch64` with a static binary, which runs whatever your distribution's
version, and the files it needs. Download the one for your machine (`uname -m`), then:

```sh
tar xzf touchrail-*-linux.tar.gz && cd touchrail-*-linux
sudo install -Dm755 touchrail /usr/local/bin/touchrail
sudo install -Dm644 71-touchrail.rules /etc/udev/rules.d/71-touchrail.rules
sudo install -Dm644 touchrail-modules-load.conf /etc/modules-load.d/touchrail.conf
sudo modprobe uinput
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=input --subsystem-match=misc --action=change
sed 's|/usr/bin/|/usr/local/bin/|' touchrail.service \
  | install -Dm644 /dev/stdin ~/.config/systemd/user/touchrail.service
systemctl --user daemon-reload
systemctl --user enable --now touchrail
```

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
passwords included. (It also turns on [ignoring rails while typing](#ignore-rails-while-typing).)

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
below on first run, and those defaults work on any desktop. Distances are
**percentages of the touchpad surface**, so a config works on any touchpad size.

```toml
threshold_percent = 3.0      # travel along the edge before a rail takes the finger
dead_corner_percent = 10.0   # rails never start in the first/last 10% of their edge

[[zone]]
edge = "left"                # left | right | top | bottom
width_percent = 8.0          # how far the rail reaches into the pad
step_distance_percent = 4.0  # one step every 4% of travel
action = "volume"

[[zone]]
edge = "right"
width_percent = 8.0
step_distance_percent = 4.0
action = "brightness"
```

### Rails

| Key | Default | Meaning |
|---|---|---|
| `edge` | required | `left`, `right`, `top` or `bottom`. |
| `app` | every app | Only while this app has the focus: its window class or app id, any case. See [Rails for one app](#rails-for-one-app). |
| `action` | — | A [built-in action](#built-in-actions) for sliding: `volume`, `brightness`, `keyboard_backlight`, `track`, `workspace`. |
| `cmd_up`, `cmd_down` | — | Your own commands instead of `action`. Up on left/right edges, right on top/bottom edges. |
| `mode` | `"slider"` | `"slider"`: one step every `step_distance_percent`. `"swipe"`: one step when the finger has travelled `step_distance_percent`, then nothing until it lifts. |
| `width_percent` | required | Width of the rail, from the edge. |
| `step_distance_percent` | required | Travel per step (slider) or to trigger (swipe). |
| `acceleration` | `0.0` | Sliders only, `0` to `10`. Fast slides count extra steps, up to `1 + 3 × acceleration` times. |
| `from_percent`, `to_percent` | whole edge | The part of the edge the rail covers, from the top (left/right edges) or from the left (top/bottom edges). Two rails can share an edge. Default: the edge minus its dead corners. |
| `tap` / `cmd_tap` | none | A short tap on the rail. Without it, the tap clicks as usual. |
| `hold` / `cmd_hold` | none | The finger resting 0.6 s on the rail without moving. |
| `swipe_in` / `cmd_swipe_in` | none | A quick move from the rail into the pad: 20% of the pad within 0.25 s. Slower moves stay pointer moves. |

`tap`, `hold` and `swipe_in` take `mute`, `mic_mute`, `play_pause`, `next_track`,
`previous_track`, `keyboard_backlight_toggle`, `caps_lock`, `num_lock`, `screenshot` or
`lock_screen`; their `cmd_` versions take a command.

### Rails for one app

On Hyprland, Sway and niri, a rail can belong to one app. While that app has the focus,
its rail replaces the rail for every app where the two overlap; elsewhere the usual
rails stay.

```toml
# In mpv, the upper half of the left edge seeks instead of changing the volume.
[[zone]]
edge = "left"
app = "mpv"
width_percent = 8.0
step_distance_percent = 4.0
to_percent = 50.0
cmd_up = "playerctl position 5+"
cmd_down = "playerctl position 5-"
```

`app` is the window class (`hyprctl clients`), the app id (`swaymsg -t get_tree`,
`niri msg windows`) or, for most apps, the name of their `.desktop` file. The config
page lists the apps open now and the installed ones, so you can pick the exact name.
touchrail asks the compositor which app has the focus when a finger lands on such a
rail. KDE and GNOME do not tell other programs, so there these rails never apply.

### Corners

```toml
[[corner]]
position = "top-left"   # top-left | top-right | bottom-left | bottom-right
tap = "play_pause"      # or cmd_tap = "..."
hold = "caps_lock"      # optional: the finger resting 0.6 s; or cmd_hold = "..."
double_tap = "mute"     # optional: two taps in a row; or cmd_double_tap = "..."
```

A short tap in a corner runs its `tap` action, a finger resting 0.6 s its `hold` action,
two taps in a row its `double_tap` action; a corner needs at least one of them. In a
corner with only a hold action, a quick tap stays an ordinary click. In a corner with
a double tap, a single tap waits 0.25 s for a second one before it runs `tap`, and is
no longer a click. Corners are `dead_corner_percent` of the
pad's width and height. A corner without an entry, and any touch that rests or moves
in a corner, stays an ordinary touch. Physical clicks in the corners never change.

### Global settings

| Key | Default | Meaning |
|---|---|---|
| `device` | auto | `/dev/input/...` path, or part of the device name. Auto picks the built-in touchpad. |
| `threshold_percent` | `3.0` | Travel along the edge before the rail takes over. Shorter moves and taps stay normal touches. |
| `dead_corner_percent` | `10.0` | Rails do not start this close to either end of their edge, so corner clicks keep working. Also the size of `[[corner]]` areas. |
| `pause_in_fullscreen` | `false` | While the focused window is fullscreen (a game, a video), rails and corners let every finger through. Hyprland and Sway only: niri does not tell. |
| `ignore_after_typing_ms` | `500` | A finger landing on a rail or a corner this soon after a key goes to the pointer, where libinput's disable-while-typing handles it. Each key starts the delay again. `0` turns it off. Needs the [keyboard rule](#ignore-rails-while-typing). |

### Ignore rails while typing

A palm or thumb that lands on a rail while you type should not change the volume.
touchrail notices typing (letters, digits, space, enter, the keypad; not modifiers,
function or media keys) and, for `ignore_after_typing_ms` after each key, hands any
finger landing on a rail or corner to the pointer. libinput then ignores it as it does
any touch while typing.

To see keys, touchrail must read your keyboards. It only reads them, never grabs them,
and only keeps the time of the last key. The [touchpad rule](#permissions) does not
give that access on purpose, so this needs a second, optional rule:

```sh
sudo install -Dm644 dist/72-touchrail-keyboards.rules /etc/udev/rules.d/
sudo udevadm trigger --subsystem-match=input
systemctl --user restart touchrail
```

(The Arch package puts the rule in `/usr/share/touchrail/`; release archives have it
next to the binary.) Like the `input` group, this lets every program you run read
every keyboard, passwords included. Without it, or with `ignore_after_typing_ms = 0`,
touchrail works as before. `touchrail doctor` says which case you are in.

### Edit it in a page

```sh
touchrail config
```

opens a local page in your browser, in English or French: the touchpad drawn to scale, each rail and corner
with what it does, and what every action will run on this machine. Click a rail, an
edge or a corner to change it, then **Apply**: touchrail validates the config, writes
`config.toml` while keeping your comments, and reloads the daemon.

While the daemon runs, your fingers appear on the drawing as you touch the pad: filled
when a rail or a corner holds them, hollow when they go to the pointer. It is the
quickest way to set `width_percent` and the rails' ends. The daemon sends them through
a socket in `$XDG_RUNTIME_DIR` (yours only), and only while the page is open.

The page only listens on 127.0.0.1, works through a secret link printed in the
terminal, and stops a few seconds after you close it.

### Built-in actions

| Action | Use | Key pressed | Fallback on Hyprland, Sway and niri when the key is not bound |
|---|---|---|---|
| `volume` | rail | Volume Up / Down | `wpctl` |
| `brightness` | rail | Brightness Up / Down | `brightnessctl` |
| `keyboard_backlight` | rail | Keyboard Backlight Up / Down | `brightnessctl -d *kbd_backlight*` |
| `track` | rail | Next / Previous Song | `playerctl` |
| `seek` | rail | none: always the command | `playerctl position`, 5 s per step, forward up or right |
| `workspace` | rail | see below | see below |
| `mute`, `mic_mute` | tap, hold, swipe in, corner | Mute, Mic Mute | `wpctl` |
| `play_pause`, `next_track`, `previous_track` | tap, hold, swipe in, corner | Play, Next, Previous | `playerctl` |
| `keyboard_backlight_toggle` | tap, hold, swipe in, corner | Keyboard Backlight On/Off | `brightnessctl`: off ↔ full |
| `caps_lock`, `num_lock`, `screenshot` | tap, hold, swipe in, corner | Caps Lock, Num Lock, Print | the key itself, bound or not |
| `lock_screen` | tap, hold, swipe in, corner | Screen Lock | `loginctl lock-session` (your locker must listen to logind) |

touchrail presses the same media keys as a laptop keyboard, through a small virtual
keyboard called *touchrail media keys*. Your desktop then does what it does for those
keys: it changes the volume or brightness and shows its own on-screen display.

- **KDE Plasma, GNOME, Cinnamon, XFCE…** handle media keys out of the box. The step
  size is the desktop's own, usually 5%.
- **Hyprland, Sway and niri** do nothing with a media key you have not bound. touchrail
  reads your binds (`hyprctl binds`, `swaymsg -t get_config`, niri's `config.kdl`),
  presses the keys you have bound, so a rail does exactly what your keyboard key does,
  and runs the fallback command for the others.
- **Other compositors** (river, Wayfire…) need media-key binds in their config, as for
  a physical keyboard. Without them, use `cmd_up` / `cmd_down`.

`workspace` moves to the next or previous workspace with each desktop's own tool:

| Desktop | How |
|---|---|
| Hyprland | `hyprctl dispatch` (Lua or classic config) |
| Sway | `swaymsg workspace next_on_output` / `prev_on_output` |
| niri | `niri msg action focus-workspace-down` / `up` |
| KDE Plasma | KWin's *Switch to Next / Previous Desktop* shortcut, through `dbus-send` |
| GNOME | presses Super+Page Down / Up, GNOME's default shortcut |

`touchrail doctor` lists what every action will do on your machine.

### Commands

Commands run with `sh -c`, one at a time per rail, so a `+5%` and a `-5%` never finish
out of order. Steps you make while a command is running are merged, and the next run
receives their number in `$TOUCHRAIL_STEPS`. A command that does not mention
`TOUCHRAIL_STEPS` simply runs once per step. A rail command still running after 10
seconds is killed, so one hung command cannot block its rail.

Apply changes with `systemctl --user reload touchrail` (or `kill -HUP`). An invalid
file is reported in the log and the running config stays in place. Check a file
without touching the daemon with `touchrail check-config`.

Avoid rails on the **bottom edge of a clickpad**: it is where you press to click. A
click always cancels a rail, but the rail would take the finger that you rest there
before you press.

### Recipes

```toml
# Media on the top edge: swipe right/left for next/previous, tap to play or pause.
[[zone]]
edge = "top"
mode = "swipe"
width_percent = 6.0
step_distance_percent = 15.0
action = "track"
tap = "play_pause"

# Mute with a tap on the volume rail, the microphone with a hold.
tap = "mute"
hold = "mic_mute"

# Seek in the playing video or song along the bottom edge, 5 s per step. Keep it
# narrow on a clickpad: the bottom edge is where you press to click.
[[zone]]
edge = "bottom"
width_percent = 4.0
step_distance_percent = 4.0
action = "seek"

# Volume on the upper half of the left edge, microphone on the lower half.
[[zone]]
edge = "left"
width_percent = 8.0
step_distance_percent = 4.0
to_percent = 50.0
action = "volume"

[[zone]]
edge = "left"
width_percent = 8.0
step_distance_percent = 4.0
from_percent = 50.0
cmd_up = "wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SOURCE@ $((5 * TOUCHRAIL_STEPS))%+"
cmd_down = "wpctl set-volume @DEFAULT_AUDIO_SOURCE@ $((5 * TOUCHRAIL_STEPS))%-"

# Hyprland: switch workspaces along the top edge, one step per 12% of travel.
[[zone]]
edge = "top"
width_percent = 6.0
step_distance_percent = 12.0
action = "workspace"

# Seek in the playing video or song, 5 seconds per step.
cmd_up = "playerctl position $((5 * TOUCHRAIL_STEPS))+"
cmd_down = "playerctl position $((5 * TOUCHRAIL_STEPS))-"

# Use your shell's on-screen display with its own step, for example DankMaterialShell:
cmd_up = "dms ipc call audio increment $((5 * TOUCHRAIL_STEPS))"
cmd_down = "dms ipc call audio decrement $((5 * TOUCHRAIL_STEPS))"
```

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
| `touchrail config` | Edit the config in a local web page, then apply it to the running daemon. |
| `touchrail doctor` | Check the config, permissions, uinput, the touchpad, the service, and what each action does on this machine. |
| `touchrail devices` | List the touchpads the kernel sees, with access and type. |
| `touchrail check-config` | Validate the config and exit. |
| `touchrail record` | Write what the touchpad sends to stdout, until Ctrl+C. Stop the service first. |
| `touchrail replay FILE` | Show what a recording does with the config, step by step, without a touchpad. |

All of them take `--config PATH`.

`touchrail record > touch.rec` is the best thing to attach to a bug report: it lets
anyone replay exactly what your touchpad did. It contains only touch positions and
button states, no keyboard input.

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
  never sees the touch a rail holds back. touchrail does the same for rails when it
  can read the keyboards ([optional rule](#ignore-rails-while-typing)). Without that
  rule, a palm that lands on a rail while typing and travels along it can trigger a
  step.
- **A long press on a rail is not a click.** A touch that rests on a rail for more than
  180 ms and lifts without moving is held back like a slide that never started. At
  0.6 s it runs the rail's `hold` action, if the rail has one; otherwise it does
  nothing. Shorter taps click (or run `tap`).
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
