# Demo video

`make_demo.py` renders `docs/demo.mp4` (the full walkthrough) and `docs/demo.gif` (the
README cut) from SVG frames, with `rsvg-convert` and `ffmpeg`:

```sh
python3 docs/demo/make_demo.py            # both files
python3 docs/demo/make_demo.py 12.5 30    # preview frames at these times, as PNG
```

Every scene is drawn by the script, except the "Configure it in a page" scene, which
shows two real captures of `touchrail config`: `config-en.png` ("Every app" view, left
rail selected, English) and `config-fr.png` ("mpv" view, its rail selected, French). They
were taken with Playwright at 1440 × 900, scale 1.5, light theme, with this demo config
instead of a personal one. The status line (touchpad, Hyprland, bound keys) and the app
suggestions come from the `/api/state` reply, rewritten in the capture to show a laptop's,
so the captures can be taken on a machine without a touchpad:

```toml
threshold_percent = 3.0
dead_corner_percent = 10.0

[[zone]]
edge = "left"
width_percent = 8.0
step_distance_percent = 4.0
action = "volume"
tap = "mute"
hold = "mic_mute"

[[zone]]
edge = "right"
width_percent = 8.0
step_distance_percent = 4.0
action = "brightness"

[[zone]]
edge = "top"
width_percent = 6.0
step_distance_percent = 12.0
action = "workspace"

[[zone]]
edge = "left"
app = "mpv"
width_percent = 8.0
step_distance_percent = 4.0
to_percent = 50.0
cmd_up = "playerctl position 5+"
cmd_down = "playerctl position 5-"
tap = "play_pause"

[[corner]]
position = "top-left"
tap = "play_pause"
```
