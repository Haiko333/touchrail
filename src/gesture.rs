//! Gesture state machine: decides, frame by frame, whether a finger belongs to a zone.
//!
//! ```text
//! Idle ── one finger lands in a zone ──> Pending (hidden)
//!      └─ any other contact ───────────> Passthrough
//! Pending ── moves along the edge ≥ threshold ──> Active (hidden, first slider step)
//!         ├─ 2nd finger, click, palm, or moves across first ──> Passthrough (revealed)
//!         └─ lifts ──> Idle (short touch: cmd_tap, or replayed as a tap)
//! Active ── slider: every step_distance travelled ──> cmd_up / cmd_down
//!        │  swipe: once, at step_distance ─────────> cmd_up / cmd_down
//!        ├─ 2nd finger, click, palm ──> Passthrough (revealed)
//!        └─ lifts ──> Idle
//! Passthrough ── all fingers lifted ──> Idle
//! ```

use crate::config::{Config, Edge, Mode};
use crate::mirror::{MT_TOOL_PALM, State};
use evdev::AbsoluteAxisCode as Abs;

/// A touch held back no longer than this is replayed as a tap when it lifts.
pub const TAP_MAX_MS: u64 = 180;
/// Speed (percent of the pad per second) above which acceleration adds steps.
const ACCEL_FROM: f64 = 50.0;
/// Acceleration never multiplies the travel by more than 1 + 3 × acceleration.
const ACCEL_MAX: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    pub slot: usize,
    /// Tracking id: tells a new contact from the one that held the same slot before.
    pub id: i32,
    /// Position in percent of the pad's width and height.
    pub x: f64,
    pub y: f64,
    pub palm: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Idle,
    Pending {
        slot: usize,
        id: i32,
        zone: usize,
        x0: f64,
        y0: f64,
        t0: u64,
    },
    Active {
        slot: usize,
        id: i32,
        zone: usize,
        x0: f64,
        y0: f64,
        slide: Slide,
    },
    Passthrough,
}

/// Progress of an active zone. Positions are along the edge, in percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slide {
    /// Travel with acceleration applied; steps are counted on it.
    pos: f64,
    /// Where the last step was counted.
    anchor: f64,
    /// Raw travel and time of the previous frame, and the smoothed speed.
    last: f64,
    t: u64,
    speed: f64,
    /// Swipe zones fire only once per touch.
    fired: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Step {
        zone: usize,
        up: bool,
    },
    /// Replay a held-back touch so the desktop sees the tap.
    Tap {
        slot: usize,
    },
    /// Run the zone's cmd_tap.
    ZoneTap {
        zone: usize,
    },
}

#[derive(Debug, Default, PartialEq)]
pub struct Output {
    /// Slot to keep away from the desktop this frame.
    pub hidden: Option<usize>,
    pub effects: Vec<Effect>,
}

struct ZoneArea {
    edge: Edge,
    mode: Mode,
    width: f64,
    step: f64,
    accel: f64,
    has_tap: bool,
}

pub struct Gesture {
    zones: Vec<ZoneArea>,
    threshold: f64,
    dead: f64,
    phase: Phase,
}

/// Touches of the real device, in percent of the axis ranges `(min, max)`.
pub fn touches(state: &State, x: (i32, i32), y: (i32, i32)) -> Vec<Touch> {
    let pct =
        |v: i32, (lo, hi): (i32, i32)| f64::from(v - lo) * 100.0 / f64::from((hi - lo).max(1));
    state
        .slots
        .iter()
        .enumerate()
        .filter_map(|(slot, s)| {
            Some(Touch {
                slot,
                id: s.id?,
                x: pct(s.axis(Abs::ABS_MT_POSITION_X)?, x),
                y: pct(s.axis(Abs::ABS_MT_POSITION_Y)?, y),
                palm: s.axis(Abs::ABS_MT_TOOL_TYPE) == Some(MT_TOOL_PALM),
            })
        })
        .collect()
}

/// Distance travelled along the edge (up or right is positive) and across it.
fn travel(edge: Edge, x0: f64, y0: f64, t: &Touch) -> (f64, f64) {
    match edge {
        Edge::Left | Edge::Right => (y0 - t.y, t.x - x0),
        Edge::Top | Edge::Bottom => (t.x - x0, t.y - y0),
    }
}

impl Slide {
    /// Move to `along`, stretching the travel when the finger is fast and acceleration is on.
    fn advance(&mut self, along: f64, now_ms: u64, accel: f64) {
        let delta = along - self.last;
        let dt = now_ms.saturating_sub(self.t);
        if dt > 0 {
            let speed = delta.abs() * 1000.0 / dt as f64;
            self.speed = 0.7 * self.speed + 0.3 * speed;
        }
        let gain = 1.0 + accel * ((self.speed - ACCEL_FROM) / ACCEL_FROM).clamp(0.0, ACCEL_MAX);
        self.pos += delta * gain;
        self.last = along;
        self.t = now_ms;
    }
}

impl Gesture {
    pub fn new(cfg: &Config) -> Self {
        Gesture {
            zones: cfg
                .zones
                .iter()
                .map(|z| ZoneArea {
                    edge: z.edge,
                    mode: z.mode,
                    width: z.width_percent,
                    step: z.step_distance_percent,
                    accel: z.acceleration,
                    has_tap: z.cmd_tap.is_some(),
                })
                .collect(),
            threshold: cfg.threshold_percent,
            dead: cfg.dead_corner_percent,
            phase: Phase::Idle,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Hand every finger on the pad to the desktop until they all lift.
    pub fn pass_through(&mut self) {
        self.phase = Phase::Passthrough;
    }

    pub fn zone_at(&self, x: f64, y: f64) -> Option<usize> {
        let along_ok = |v: f64| v >= self.dead && v <= 100.0 - self.dead;
        self.zones.iter().position(|z| match z.edge {
            Edge::Left => x <= z.width && along_ok(y),
            Edge::Right => x >= 100.0 - z.width && along_ok(y),
            Edge::Top => y <= z.width && along_ok(x),
            Edge::Bottom => y >= 100.0 - z.width && along_ok(x),
        })
    }

    pub fn frame(&mut self, touches: &[Touch], button: bool, now_ms: u64) -> Output {
        let mut out = Output::default();
        self.phase = match self.phase {
            Phase::Idle | Phase::Passthrough if touches.is_empty() => Phase::Idle,
            Phase::Passthrough => Phase::Passthrough,
            Phase::Idle => match touches {
                [t] if !button && !t.palm => match self.zone_at(t.x, t.y) {
                    Some(zone) => {
                        out.hidden = Some(t.slot);
                        Phase::Pending {
                            slot: t.slot,
                            id: t.id,
                            zone,
                            x0: t.x,
                            y0: t.y,
                            t0: now_ms,
                        }
                    }
                    None => Phase::Passthrough,
                },
                _ => Phase::Passthrough,
            },
            Phase::Pending {
                slot,
                id,
                zone,
                x0,
                y0,
                t0,
            } => match self.own_touch(touches, slot, id, button) {
                Err(phase) => {
                    if phase == Phase::Idle && now_ms.saturating_sub(t0) <= TAP_MAX_MS {
                        out.effects.push(if self.zones[zone].has_tap {
                            Effect::ZoneTap { zone }
                        } else {
                            Effect::Tap { slot }
                        });
                    }
                    phase
                }
                Ok(t) => {
                    let z = &self.zones[zone];
                    let (along, across) = travel(z.edge, x0, y0, t);
                    if across.abs() >= self.threshold && across.abs() > along.abs() {
                        Phase::Passthrough
                    } else if along.abs() >= self.threshold && along != 0.0 {
                        out.hidden = Some(slot);
                        let mut slide = Slide {
                            pos: along,
                            anchor: along,
                            last: along,
                            t: now_ms,
                            speed: 0.0,
                            fired: false,
                        };
                        if z.mode == Mode::Slider {
                            out.effects.push(Effect::Step {
                                zone,
                                up: along > 0.0,
                            });
                        } else {
                            slide.anchor = 0.0;
                            self.swipe(zone, &mut slide, &mut out);
                        }
                        Phase::Active {
                            slot,
                            id,
                            zone,
                            x0,
                            y0,
                            slide,
                        }
                    } else {
                        out.hidden = Some(slot);
                        self.phase
                    }
                }
            },
            Phase::Active {
                slot,
                id,
                zone,
                x0,
                y0,
                mut slide,
            } => match self.own_touch(touches, slot, id, button) {
                Err(phase) => phase,
                Ok(t) => {
                    let z = &self.zones[zone];
                    let (along, _) = travel(z.edge, x0, y0, t);
                    match z.mode {
                        Mode::Slider => {
                            slide.advance(along, now_ms, z.accel);
                            self.slider(zone, &mut slide, &mut out);
                        }
                        Mode::Swipe => {
                            slide.pos = along;
                            self.swipe(zone, &mut slide, &mut out);
                        }
                    }
                    out.hidden = Some(slot);
                    Phase::Active {
                        slot,
                        id,
                        zone,
                        x0,
                        y0,
                        slide,
                    }
                }
            },
        };
        out
    }

    /// One step per step_distance between the anchor and the (accelerated) position.
    fn slider(&self, zone: usize, slide: &mut Slide, out: &mut Output) {
        let step = self.zones[zone].step;
        while slide.pos - slide.anchor >= step {
            slide.anchor += step;
            out.effects.push(Effect::Step { zone, up: true });
        }
        while slide.anchor - slide.pos >= step {
            slide.anchor -= step;
            out.effects.push(Effect::Step { zone, up: false });
        }
    }

    /// A single command once the finger has travelled step_distance from where it landed.
    fn swipe(&self, zone: usize, slide: &mut Slide, out: &mut Output) {
        if !slide.fired && slide.pos.abs() >= self.zones[zone].step {
            slide.fired = true;
            out.effects.push(Effect::Step {
                zone,
                up: slide.pos > 0.0,
            });
        }
    }

    /// The zone's finger, if it is still alone, not clicking and not a palm. Otherwise
    /// the phase to fall back to: Idle once it lifted, Passthrough if anything else happened.
    fn own_touch<'a>(
        &self,
        touches: &'a [Touch],
        slot: usize,
        id: i32,
        button: bool,
    ) -> Result<&'a Touch, Phase> {
        match touches {
            [] => Err(Phase::Idle),
            [t] if t.slot == slot && t.id == id && !button && !t.palm => Ok(t),
            _ => Err(Phase::Passthrough),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::tests::{LEFT, abs, feed, finger_down, key, pad};

    const CFG: &str = r#"
threshold_percent = 3.0
dead_corner_percent = 10.0
[[zone]]
edge = "left"
width_percent = 8.0
step_distance_percent = 4.0
cmd_up = "up"
cmd_down = "down"
[[zone]]
edge = "top"
width_percent = 8.0
step_distance_percent = 4.0
cmd_up = "right"
cmd_down = "left"
"#;

    fn gesture() -> Gesture {
        Gesture::new(&Config::parse(CFG).unwrap())
    }

    fn t(x: f64, y: f64) -> Touch {
        Touch {
            id: 1,
            slot: 0,
            x,
            y,
            palm: false,
        }
    }

    fn steps(out: &Output) -> Vec<bool> {
        out.effects
            .iter()
            .filter_map(|e| match e {
                Effect::Step { up, .. } => Some(*up),
                Effect::Tap { .. } | Effect::ZoneTap { .. } => None,
            })
            .collect()
    }

    #[test]
    fn zones_respect_width_and_dead_corners() {
        let g = gesture();
        assert_eq!(g.zone_at(5.0, 50.0), Some(0));
        assert_eq!(g.zone_at(9.0, 50.0), None);
        assert_eq!(g.zone_at(5.0, 5.0), None, "top-left corner is dead");
        assert_eq!(g.zone_at(5.0, 95.0), None, "bottom-left corner is dead");
        assert_eq!(g.zone_at(50.0, 4.0), Some(1));
        assert_eq!(g.zone_at(50.0, 50.0), None);
    }

    #[test]
    fn swipe_up_then_down_on_the_left_edge_steps_once_per_distance() {
        let mut g = gesture();
        let out = g.frame(&[t(4.0, 50.0)], false, 0);
        assert_eq!(out.hidden, Some(0));
        assert!(out.effects.is_empty());

        let out = g.frame(&[t(4.0, 48.0)], false, 10);
        assert_eq!(
            (out.hidden, steps(&out)),
            (Some(0), vec![]),
            "below threshold"
        );

        let out = g.frame(&[t(4.0, 46.5)], false, 20);
        assert_eq!(steps(&out), vec![true], "threshold crossed: first step");
        assert!(matches!(g.phase(), Phase::Active { .. }));

        let out = g.frame(&[t(4.0, 38.0)], false, 30);
        assert_eq!(steps(&out), vec![true, true], "8.5% more: two steps");

        // The finger may leave the zone once active.
        let out = g.frame(&[t(30.0, 47.0)], false, 40);
        assert_eq!(out.hidden, Some(0));
        assert_eq!(steps(&out), vec![false, false]);

        let out = g.frame(&[], false, 50);
        assert_eq!(out, Output::default());
        assert_eq!(g.phase(), Phase::Idle);
    }

    #[test]
    fn touch_outside_zones_passes_through_until_all_fingers_lift() {
        let mut g = gesture();
        assert_eq!(g.frame(&[t(50.0, 50.0)], false, 0), Output::default());
        // Sliding into a zone later does not take the finger.
        assert_eq!(g.frame(&[t(4.0, 50.0)], false, 10), Output::default());
        assert_eq!(g.frame(&[], false, 20), Output::default());
        assert_eq!(g.phase(), Phase::Idle);
    }

    #[test]
    fn new_finger_in_the_same_slot_is_not_the_held_one() {
        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        let other = Touch {
            id: 2,
            ..t(4.0, 45.0)
        };
        let out = g.frame(&[other], false, 10);
        assert_eq!((out.hidden, out.effects.len()), (None, 0));
        assert_eq!(g.phase(), Phase::Passthrough);
    }

    #[test]
    fn landing_in_a_dead_corner_passes_through() {
        let mut g = gesture();
        assert_eq!(g.frame(&[t(4.0, 95.0)], false, 0).hidden, None);
        assert_eq!(g.phase(), Phase::Passthrough);
    }

    #[test]
    fn second_finger_aborts_pending_and_active() {
        let two = [
            t(4.0, 40.0),
            Touch {
                slot: 1,
                ..t(50.0, 50.0)
            },
        ];
        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        assert_eq!(g.frame(&two, false, 10).hidden, None);
        assert_eq!(g.phase(), Phase::Passthrough);

        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        g.frame(&[t(4.0, 45.0)], false, 10);
        let out = g.frame(&two, false, 20);
        assert_eq!((out.hidden, steps(&out)), (None, vec![]));
        assert_eq!(g.phase(), Phase::Passthrough);
    }

    #[test]
    fn moving_across_the_edge_first_passes_through() {
        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        assert_eq!(g.frame(&[t(8.0, 49.0)], false, 10).hidden, None);
        assert_eq!(g.phase(), Phase::Passthrough);
    }

    #[test]
    fn palm_never_starts_and_aborts_a_zone() {
        let palm = Touch {
            palm: true,
            ..t(4.0, 50.0)
        };
        let mut g = gesture();
        assert_eq!(g.frame(&[palm], false, 0).hidden, None);

        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        assert_eq!(g.frame(&[palm], false, 10).hidden, None);
        assert_eq!(g.phase(), Phase::Passthrough);
    }

    #[test]
    fn short_touch_is_replayed_as_a_tap_long_rest_is_not() {
        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        let out = g.frame(&[], false, TAP_MAX_MS);
        assert_eq!(out.effects, vec![Effect::Tap { slot: 0 }]);

        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        assert!(g.frame(&[], false, TAP_MAX_MS + 1).effects.is_empty());

        let mut g = gesture();
        g.frame(&[t(4.0, 50.0)], false, 0);
        g.frame(&[t(4.0, 40.0)], false, 10);
        assert!(
            g.frame(&[], false, 20).effects.is_empty(),
            "no tap after a swipe"
        );
    }

    #[test]
    fn top_edge_moves_right_for_up() {
        let mut g = gesture();
        g.frame(&[t(50.0, 4.0)], false, 0);
        let out = g.frame(&[t(54.0, 4.0)], false, 10);
        assert_eq!(out.effects, vec![Effect::Step { zone: 1, up: true }]);
    }

    /// A click while a finger is held must reach libinput with that finger already down,
    /// in the same frame, or clickpad soft buttons (right click bottom-right) would pick
    /// the wrong button.
    #[test]
    fn click_reveals_the_held_finger_before_btn_left_in_the_same_frame() {
        for swipe_first in [false, true] {
            let mut g = gesture();
            let mut m = pad();
            let range = (0, 1000);
            let mut step = |evs: &[evdev::InputEvent], button: bool, now: u64| {
                feed(&mut m, evs);
                let out = g.frame(&touches(m.real(), range, range), button, now);
                m.frame(out.hidden, None)
            };
            assert!(step(&finger_down(0, 3, 40, 500), false, 0).is_empty());
            if swipe_first {
                let y = crate::mirror::tests::Y;
                assert!(step(&[abs(y, 400)], false, 10).is_empty());
            }
            let out = step(&[key(LEFT, 1)], true, 20);
            let id = out.iter().position(|e| e.code() == 0x39 && e.value() == 3);
            let click = out.iter().position(|e| e.code() == LEFT && e.value() == 1);
            assert!(id.is_some() && click.is_some(), "{out:?}");
            assert!(id < click);
        }
    }

    fn with_zone(extra: &str) -> Gesture {
        let cfg = format!(
            "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\ncmd_up = \"u\"\ncmd_down = \"d\"\n{extra}"
        );
        Gesture::new(&Config::parse(&cfg).unwrap())
    }

    #[test]
    fn cmd_tap_replaces_the_replayed_click() {
        let mut g = with_zone("cmd_tap = \"mute\"");
        g.frame(&[t(4.0, 50.0)], false, 0);
        let out = g.frame(&[], false, 50);
        assert_eq!(out.effects, vec![Effect::ZoneTap { zone: 0 }]);
    }

    #[test]
    fn swipe_zone_fires_once_at_step_distance() {
        let mut g = with_zone("mode = \"swipe\"");
        g.frame(&[t(4.0, 50.0)], false, 0);
        let out = g.frame(&[t(4.0, 46.5)], false, 10);
        assert_eq!(
            (out.hidden, steps(&out)),
            (Some(0), vec![]),
            "threshold, not distance"
        );
        let out = g.frame(&[t(4.0, 45.0)], false, 20);
        assert_eq!(steps(&out), vec![true]);
        let out = g.frame(&[t(4.0, 20.0)], false, 30);
        assert!(steps(&out).is_empty(), "only once per touch");
        let out = g.frame(&[t(4.0, 70.0)], false, 40);
        assert!(steps(&out).is_empty());
    }

    #[test]
    fn swipe_zone_can_fire_on_the_threshold_frame() {
        let mut g = with_zone("mode = \"swipe\"");
        g.frame(&[t(4.0, 50.0)], false, 0);
        assert_eq!(steps(&g.frame(&[t(4.0, 56.0)], false, 10)), vec![false]);
    }

    /// Slide from y=50 to y=10 in 1% moves, `ms` apart; count the steps.
    fn slide_steps(g: &mut Gesture, ms: u64) -> usize {
        let mut n = g.frame(&[t(4.0, 50.0)], false, 0).effects.len();
        for i in 1..=40 {
            n += g
                .frame(&[t(4.0, 50.0 - i as f64)], false, i * ms)
                .effects
                .len();
        }
        n
    }

    #[test]
    fn acceleration_adds_steps_only_on_fast_slides() {
        let plain = slide_steps(&mut with_zone(""), 2);
        assert_eq!(plain, 10, "40% at 4% per step, speed ignored");
        let slow = slide_steps(&mut with_zone("acceleration = 1.0"), 100);
        assert_eq!(slow, 10, "10%/s is below the acceleration speed");
        let fast = slide_steps(&mut with_zone("acceleration = 1.0"), 2);
        assert!(
            fast > 20 && fast <= 40,
            "500%/s: up to 4x the travel, got {fast}"
        );
    }

    #[test]
    fn touches_convert_to_percent_and_flag_palms() {
        let mut m = pad();
        let mut evs = finger_down(0, 1, 250, 500);
        evs.push(abs(Abs::ABS_MT_TOOL_TYPE.0, MT_TOOL_PALM));
        feed(&mut m, &evs);
        let ts = touches(m.real(), (0, 1000), (0, 1000));
        assert_eq!(
            ts,
            vec![Touch {
                id: 1,
                slot: 0,
                x: 25.0,
                y: 50.0,
                palm: true
            }]
        );
    }
}
