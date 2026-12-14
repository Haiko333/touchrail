# touchrail config — design system

Direction **Schéma**, chosen on 2026-12-14 from three directions (Schéma, Console, Phrase).
The page reads like an assembly diagram: the touchpad in the middle, drawn to scale,
with leader lines tying each rail to what it does. Editing happens in a side panel.

## Intent

- **Who:** someone who installed touchrail and wants to see their setup and change it.
- **First glance:** which edges do what, and whether it works on this machine.
- **Tone:** a precise technical drawing that anyone can read. Simple, then stylish.

## Tokens

All colours in OKLCH; nothing hard-coded outside `:root`. Light is the reference; dark
follows `prefers-color-scheme` and a manual toggle (`data-theme`).

| Token | Light | Dark | Role |
|---|---|---|---|
| `--paper` | `oklch(0.972 0.003 250)` | `oklch(0.19 0.006 260)` | page background, flat |
| `--sheet` | `oklch(0.995 0 0)` | `oklch(0.235 0.007 260)` | header, side panel, pad surface |
| `--ink` | `oklch(0.22 0.01 260)` | `oklch(0.94 0.005 260)` | text, pad outline, leader lines, primary button |
| `--ink-2` | `oklch(0.47 0.012 260)` | `oklch(0.74 0.01 260)` | secondary text (≥ 4.5:1) |
| `--line` | `oklch(0.88 0.006 260)` | `oklch(0.33 0.008 260)` | separators |
| `--line-2` | `oklch(0.80 0.008 260)` | `oklch(0.45 0.01 260)` | field borders, free edges (≥ 3:1) |
| `--signal` | `oklch(0.66 0.2 38)` | `oklch(0.72 0.18 42)` | rails, focus, slider thumbs: the only colour |
| `--signal-ink` | `oklch(0.55 0.19 38)` | `oklch(0.78 0.16 45)` | signal used as text |
| `--signal-soft` | signal at 12 % | signal at 18 % | rail fill |
| `--ok` / `--warn` / `--err` | green / amber / red, always with a word | | status |

- **Type:** Bricolage Grotesque (variable, OFL, embedded as woff2): titles 700–750 with
  `font-stretch` 85–88 % and −0.02 to −0.03 em tracking; body 400 at 15 px; labels 600.
  The system monospace font (`ui-monospace`) only for commands and what an action
  resolves to; it is not embedded, to keep the binary small.
- **Radii:** 8 (code block, small), 10 (button, field), 12 (panel), 22 (pad).
- **Spacing:** 4 px grid; 8 label↔field, 12–22 inside a block, 28–40 between blocks.
- **Durations:** 140 ms (hover), 220 ms (state), 900 ms (leader lines on load).
  Easing `cubic-bezier(.2,.7,.2,1)`. No bounce.

## Language

English and French, switched with EN / FR in the header (default: the browser's
language, remembered). All words live in one `I18N` table in the page; the server
sends codes (`kind` + `detail`, `reloaded`) rather than sentences. French uses
*vous*. Validation messages from the daemon's parser stay in English.
On the drawing, gesture lines use short words (`tap : muet · appui : micro`) so they
never run into the pad; the panel uses the full names.

## Layout

- Header: logo, live status (daemon, touchpad, compositor), theme toggle, "Open config.toml".
- Main: the diagram (left, fills the width) and the editor panel (right, 400 px).
- Below 980 px the panel moves under the diagram; below 640 px the diagram's side
  labels move into a list under the pad, so nothing becomes tiny.
- One primary action: **Apply** (ink button), in the panel footer with the change count.

## Components

- **Pad:** to scale (149 × 97), 2 px ink outline, hatched dead corners, rails in
  `--signal-soft` with a `--signal` stroke; free edges dashed `--line-2`. Every rail and
  edge is a focusable button (Enter selects it); the selected rail is filled stronger.
- **Leader line:** 1.5 px ink, right angles only, from the rail to its label.
- **Label:** action name (22 px, 750) + one line of what tap/hold do (13 px, `--ink-2`).
- **Editor panel:** "Editing" + rail name; Slide action select (built-in actions first,
  then "Custom command" which reveals up/down command fields); width and step sliders
  with their value; Tap / Hold 0.6 s / Swipe in selects (each with "Custom command");
  a "On this machine" mono block that says what will run (key or command, or why it is
  unavailable), straight from `Plan::describe`.
- **Corners:** clicking a hatched corner selects it; the panel offers a tap action.
- **States:** unsaved changes (footer count + Apply enabled), applying (busy), applied
  (toast "Applied, touchrail reloaded"), invalid (field error under the field, Apply
  disabled), daemon not running (status in warn with the command to start it).

## Motion

- **Level 1–2** (a tool, but its one screen deserves a moment).
- **Signature:** on load, the leader lines draw themselves from each rail to its label
  (stroke-dashoffset, staggered 160 ms), then the labels rise in. A finger dot slides
  along the selected rail in a loop, showing the gesture.
- Selecting another rail: the finger moves to it; the panel content cross-fades (220 ms).
- Changing an action: the rail's label updates with a short roll.
- `prefers-reduced-motion`: lines drawn, no finger loop, no roll.
