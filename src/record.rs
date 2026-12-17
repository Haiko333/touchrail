//! `touchrail record` writes what the touchpad sends; `touchrail replay` runs it through
//! the same engine as the daemon, without hardware. Recordings from real touchpads are
//! the test cases in `tests/recordings/`.
//!
//! The format is text, one item per line:
//!
//! ```text
//! touchrail-recording 1
//! name SynPS/2 Synaptics TouchPad
//! x 1266 5676
//! y 1096 4758
//! slots 5
//! keys 272 325 330 333 334 335 328
//! 0 3 47 0          <- milliseconds, event type, code, value
//! ```

use crate::config::Config;
use crate::daemon::{effect_line, frame_line};
use crate::device;
use crate::engine::{Engine, Reaction};
use crate::exec::Plan;
use crate::focus::Focus;
use crate::gesture::Effect;
use crate::mirror::Fed;
use evdev::InputEvent;
use std::io::Write;
use std::time::SystemTime;

const MAGIC: &str = "touchrail-recording 1";

#[derive(Debug)]
pub struct Recording {
    pub name: String,
    pub x: (i32, i32),
    pub y: (i32, i32),
    pub slots: usize,
    pub keys: Vec<u16>,
    /// Milliseconds since the recording started, and the event.
    pub events: Vec<(u64, InputEvent)>,
}

/// Record the touchpad to stdout until interrupted. The pad is read, not grabbed: it keeps
/// working as usual meanwhile.
/// The caller holds the daemon's lock, so the pad is not grabbed meanwhile.
pub fn record(selector: Option<&str>) -> Result<(), String> {
    let mut pad = device::find(selector)
        .map_err(|e| format!("cannot open the touchpad: {e}"))?
        .ok_or("no touchpad found (try `touchrail doctor`)")?;
    let keys: Vec<String> = pad.key_codes().iter().map(u16::to_string).collect();
    let mut out = std::io::stdout().lock();
    let header = format!(
        "{MAGIC}\nname {}\nx {} {}\ny {} {}\nslots {}\nkeys {}\n",
        pad.name.replace('\n', " "),
        pad.x.0,
        pad.x.1,
        pad.y.0,
        pad.y.1,
        pad.slots,
        keys.join(" ")
    );
    out.write_all(header.as_bytes())
        .map_err(|e| format!("writing: {e}"))?;
    eprintln!(
        "touchrail: recording {} ({}); lift your fingers, do what you want to show, \
         then press Ctrl+C",
        pad.name,
        pad.path.display()
    );
    let start = SystemTime::now();
    loop {
        let events: Vec<InputEvent> = pad
            .dev
            .fetch_events()
            .map_err(|e| format!("reading the touchpad: {e}"))?
            .collect();
        let mut text = String::new();
        for ev in events {
            let ms = ev
                .timestamp()
                .duration_since(start)
                .unwrap_or_default()
                .as_millis();
            let (ty, code, value) = (ev.event_type().0, ev.code(), ev.value());
            text += &format!("{ms} {ty} {code} {value}\n");
        }
        // One write per batch, so Ctrl+C never cuts a line in half.
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| format!("writing: {e}"))?;
    }
}

fn numbers<T: std::str::FromStr>(rest: &str, line: usize) -> Result<Vec<T>, String> {
    rest.split_whitespace()
        .map(|w| {
            w.parse()
                .map_err(|_| format!("line {line}: bad number {w:?}"))
        })
        .collect()
}

fn pair(rest: &str, line: usize) -> Result<(i32, i32), String> {
    match numbers(rest, line)?[..] {
        [min, max] if min < max => Ok((min, max)),
        _ => Err(format!("line {line}: expected `min max`")),
    }
}

impl Recording {
    pub fn parse(text: &str) -> Result<Recording, String> {
        let mut lines = text.lines().enumerate().map(|(i, l)| (i + 1, l.trim()));
        if lines.next().map(|(_, l)| l) != Some(MAGIC) {
            return Err(format!(
                "not a touchrail recording (first line must be `{MAGIC}`)"
            ));
        }
        let mut rec = Recording {
            name: String::new(),
            x: (0, 0),
            y: (0, 0),
            slots: 0,
            keys: Vec::new(),
            events: Vec::new(),
        };
        for (n, line) in lines.filter(|(_, l)| !l.is_empty() && !l.starts_with('#')) {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "name" => rec.name = rest.to_string(),
                "x" => rec.x = pair(rest, n)?,
                "y" => rec.y = pair(rest, n)?,
                "slots" => {
                    rec.slots = rest
                        .parse()
                        .ok()
                        .filter(|&s| (1..=64).contains(&s))
                        .ok_or(format!("line {n}: slots must be 1 to 64"))?;
                }
                "keys" => rec.keys = numbers(rest, n)?,
                _ => {
                    let v: Vec<i64> = numbers(line, n)?;
                    let [ms, ty, code, value] = v[..] else {
                        return Err(format!("line {n}: expected `ms type code value`"));
                    };
                    let (Ok(ms), Ok(ty), Ok(code), Ok(value)) = (
                        // 49 days: later times are corrupt, and would overflow deadlines.
                        u32::try_from(ms).map(u64::from),
                        u16::try_from(ty),
                        u16::try_from(code),
                        i32::try_from(value),
                    ) else {
                        return Err(format!("line {n}: number out of range"));
                    };
                    rec.events.push((ms, InputEvent::new(ty, code, value)));
                }
            }
        }
        if rec.slots == 0 || rec.x == (0, 0) || rec.y == (0, 0) {
            return Err("the recording lacks its `x`, `y` or `slots` line".into());
        }
        Ok(rec)
    }
}

/// What a recording does with a config.
#[derive(Debug, Default)]
pub struct Replayed {
    pub effects: Vec<(u64, Effect)>,
    /// Frames sent to the virtual pad, each without its SYN_REPORT.
    pub frames: Vec<Vec<InputEvent>>,
    /// The same lines as `touchrail --debug`.
    pub lines: Vec<String>,
}

impl Replayed {
    fn add(&mut self, cfg: &Config, plan: &Plan, at: u64, r: Reaction) {
        for &e in &r.effects {
            self.lines
                .push(format!("[{at:>7}ms] {}", effect_line(cfg, plan, e)));
            self.effects.push((at, e));
        }
        self.frames.extend(r.frames);
    }
}

pub fn replay(cfg: &Config, plan: &Plan, rec: &Recording) -> Replayed {
    let mut engine = Engine::new(cfg, rec.slots, rec.keys.clone(), rec.x, rec.y);
    let mut out = Replayed::default();
    for &(at, ev) in &rec.events {
        // A finger resting still sends nothing: the daemon wakes up at the deadline.
        while let Some(due) = engine.gesture.deadline().filter(|&d| d <= at) {
            let r = engine.tick(due);
            out.add(cfg, plan, due, r);
        }
        match engine.feed(ev) {
            Fed::Partial => {}
            Fed::Frame => {
                let before = engine.gesture.phase();
                // A recording does not say which app had the focus.
                let r = engine.frame(at, Focus::default);
                // Effects first, then the frame: the order `--debug` prints them in.
                out.add(cfg, plan, at, r);
                let touches = engine.touches();
                if !touches.is_empty() || before != engine.gesture.phase() {
                    out.lines.push(frame_line(&engine, cfg, at, &touches));
                }
            }
            Fed::Resync => {
                // The daemon re-reads the pad here; a recording cannot.
                out.lines
                    .push(format!("[{at:>7}ms] events dropped by the kernel"));
                let evs = engine.pass_through(None);
                out.frames.push(evs);
            }
        }
    }
    out
}

/// `touchrail replay FILE`: print what the recording does with this config.
pub fn replay_file(file: &std::path::Path, cfg: &Config, plan: &Plan) -> Result<(), String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let rec = Recording::parse(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    for line in replay(cfg, plan, &rec).lines {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::Env;

    fn config() -> Config {
        Config::parse(crate::config::DEFAULT_CONFIG).unwrap()
    }

    fn run(text: &str) -> Replayed {
        run_with(config(), text)
    }

    fn run_with(cfg: Config, text: &str) -> Replayed {
        let plan = Plan::new(&cfg, &Env::default());
        replay(&cfg, &plan, &Recording::parse(text).unwrap())
    }

    /// Tracking ids the virtual pad received, in order (-1: a finger lifted).
    fn contacts(r: &Replayed) -> Vec<i32> {
        r.frames
            .iter()
            .flatten()
            .filter(|e| e.event_type().0 == 3 && e.code() == 0x39)
            .map(|e| e.value())
            .collect()
    }

    fn steps(r: &Replayed) -> Vec<(usize, bool)> {
        r.effects
            .iter()
            .filter_map(|(_, e)| match *e {
                Effect::Step { zone, up } => Some((zone, up)),
                _ => None,
            })
            .collect()
    }

    /// Events touching `slot`'s position or contact in the virtual pad's frames.
    fn slot_shown(r: &Replayed) -> bool {
        r.frames
            .iter()
            .flatten()
            .any(|e| e.event_type().0 == 3 && (0x35..=0x39).contains(&e.code()))
    }

    #[test]
    fn rejects_files_that_are_not_recordings() {
        assert!(Recording::parse("hello").is_err());
        assert!(Recording::parse(&format!("{MAGIC}\nslots 5\n")).is_err());
        let bad = format!("{MAGIC}\nx 0 100\ny 0 100\nslots 5\n12 3 oops 1\n");
        assert!(Recording::parse(&bad).unwrap_err().contains("line 5"));
        let short = format!("{MAGIC}\nx 0 100\ny 0 100\nslots 5\n12 3 1\n");
        assert!(Recording::parse(&short).is_err());
        let late = format!("{MAGIC}\nx 0 100\ny 0 100\nslots 5\n99999999999 0 0 0\n");
        assert!(
            Recording::parse(&late)
                .unwrap_err()
                .contains("out of range")
        );
    }

    #[test]
    fn a_slide_on_the_left_edge_steps_up_and_never_reaches_the_desktop() {
        let r = run(include_str!(
            "../tests/recordings/synthetic-left-slide-up.rec"
        ));
        let s = steps(&r);
        assert!(!s.is_empty(), "{:#?}", r.lines);
        assert!(s.iter().all(|&(zone, up)| zone == 0 && up), "{s:?}");
        assert!(!slot_shown(&r), "the rail's finger leaked: {:?}", r.frames);
    }

    #[test]
    fn a_quick_tap_on_a_rail_reaches_the_desktop_as_a_tap() {
        let r = run(include_str!("../tests/recordings/synthetic-left-tap.rec"));
        assert!(r.effects.is_empty(), "{:?}", r.effects);
        // Held back while it could become a slide, then shown and lifted, in two frames.
        assert_eq!(contacts(&r), vec![1, -1], "{:?}", r.frames);
    }

    #[test]
    fn a_finger_resting_on_a_rail_holds_at_the_deadline() {
        let cfg = Config::parse(
            "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
             action = \"volume\"\nhold = \"mute\"\n",
        )
        .unwrap();
        let r = run_with(
            cfg,
            include_str!("../tests/recordings/synthetic-left-rest.rec"),
        );
        let hold = (crate::gesture::HOLD_MS, Effect::Hold { zone: 0 });
        assert_eq!(r.effects, vec![hold]);
        assert!(contacts(&r).is_empty(), "a hold never reaches the desktop");
    }

    #[test]
    fn a_touch_in_the_middle_passes_through_untouched() {
        let r = run(include_str!(
            "../tests/recordings/synthetic-middle-move.rec"
        ));
        assert!(r.effects.is_empty(), "{:?}", r.effects);
        assert!(slot_shown(&r));
    }

    /// Every real recording replays without panicking. Expectations for each one live in
    /// the tests above, added with the file.
    #[test]
    fn every_recording_replays() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/recordings");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            let rec = Recording::parse(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            let cfg = config();
            replay(&cfg, &Plan::new(&cfg, &Env::default()), &rec);
        }
    }
}
