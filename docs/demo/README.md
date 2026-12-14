# Demo video

`make_demo.py` renders `docs/demo.mp4` (the full walkthrough) and `docs/demo.gif` (the
README cut) from SVG frames, with `rsvg-convert` and `ffmpeg`:

```sh
python3 docs/demo/make_demo.py            # both files, about 20 s
python3 docs/demo/make_demo.py 12.5 30    # preview frames at these times, as PNG
```

Every scene is drawn by the script, except the "Configure it in a page" scene, which
shows two real captures of `touchrail config`: `config-en.png` (left rail selected,
English) and `config-fr.png` (top rail selected, French). They were taken at 1440 × 900,
scale 1.5, light theme, with this demo config instead of a personal one:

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

[[corner]]
position = "top-left"
tap = "play_pause"
```
