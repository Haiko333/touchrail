//! Gesture state machine: decides, frame by frame, whether a finger belongs to a rail.
//!
//! ```text
//! Idle ── one finger lands on a rail or an active corner ──> Pending (hidden)
//!      └─ any other contact, or a key typed just before ──> Passthrough
//! Pending (rail) ── moves along the edge ≥ threshold ──> Active (first slider step)
//!                ├─ fast inward move ≥ 20% within 250 ms ──> Spent (swipe_in)
//!                ├─ still for 600 ms ──> Spent (hold)
//!                ├─ 2nd finger, click, palm, sideways or slow inward ──> Passthrough
//!                └─ lifts quickly ──> Idle (tap action, or replayed as a tap)
//! Pending (corner) ── lifts quickly ──> Idle (tap action, or replayed as a tap)
//!                  ├─ lifts quickly, if it has a double tap ──> TapWait
//!                  ├─ still for 600 ms, if it has a hold action ──> Spent (hold)
//!                  └─ moves, rests, 2nd finger, click ──> Passthrough
//! Active ── slider: every step_distance ──> up / down;  swipe: once ──> up / down
//!        ├─ 2nd finger, click, palm ──> Passthrough
//!        └─ lifts ──> Idle
//! TapWait ── lands in the same corner within 250 ms ──> Pending (second tap)
//!         └─ 250 ms pass, or a touch elsewhere ──> Idle (tap action, if any)
//! Pending (second tap) ── lifts quickly ──> Idle (double tap)
//!                      └─ moves, rests, 2nd finger, click ──> Passthrough
//! Spent ── lifts ──> Idle;  2nd finger, click, palm ──> Passthrough
//! Passthrough ── all fingers lifted ──> Idle
//! ```
//! Hidden phases keep the finger away from the desktop; leaving them for Passthrough
//! hands it back. Times come from the events, plus [`Gesture::tick`] for a still finger,
//! which sends no events at all.

use crate::config::{Config, Edge, Mode, Position};
use crate::mirror::{MT_TOOL_PALM, State};
use evdev::AbsoluteAxisCode as Abs;

/// A touch held back no longer than this counts as a tap when it lifts.
pub const TAP_MAX_MS: u64 = 180;
/// A still finger on a rail for this long triggers the rail's hold action.
pub const HOLD_MS: u64 = 600;
/// An inward swipe must cross this much of the pad, within SWIPE_IN_MS of landing.
pub const SWIPE_IN_PERCENT: f64 = 20.0;
pub const SWIPE_IN_MS: u64 = 250;
/// Longest pause between the two taps of a double tap.
pub const DOUBLE_TAP_MS: u64 = 250;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Zone(usize),
    Corner(usize),
    /// The second touch of a double tap in this corner.
    SecondTap(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Idle,
    Pending {
        slot: usize,
        id: i32,
        target: Target,
        x0: f64,
        y0: f64,
        t0: u64,
        /// Moving inward from a rail with a swipe_in action: maybe the start of a swipe.
        swiping_in: bool,
        /// Drifted more than half the threshold: no longer a tap or a hold.
        moved: bool,
    },
    Active {
        slot: usize,
        id: i32,
        zone: usize,
        x0: f64,
        y0: f64,
        slide: Slide,
    },
    /// A hold or inward swipe already fired: the finger stays hidden until it lifts.
    Spent {
        slot: usize,
        id: i32,
    },
    /// A corner with a double tap was tapped once: no finger on the pad, waiting until
    /// `until` for the second tap.
    TapWait {
        corner: usize,
        until: u64,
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
    ZoneTap {
        zone: usize,
    },
    Hold {
        zone: usize,
    },
    SwipeIn {
        zone: usize,
    },
    CornerHold {
        corner: usize,
    },
    CornerTap {
        corner: usize,
    },
    CornerDoubleTap {
        corner: usize,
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
    from: f64,
    to: f64,
    has_tap: bool,
    has_hold: bool,
    has_swipe_in: bool,
    /// Lowercased app the rail is for, or `None` for every app.
    app: Option<String>,
}

impl ZoneArea {
    fn contains(&self, x: f64, y: f64) -> bool {
        let (across, along) = match self.edge {
            Edge::Left => (x, y),
            Edge::Right => (100.0 - x, y),
            Edge::Top => (y, x),
            Edge::Bottom => (100.0 - y, x),
        };
        across <= self.width && along >= self.from && along <= self.to
    }
}

struct CornerArea {
    position: Position,
    has_tap: bool,
    has_hold: bool,
    has_double_tap: bool,
}

pub struct Gesture {
    zones: Vec<ZoneArea>,
    corners: Vec<CornerArea>,
    corner_size: f64,
    threshold: f64,
    phase: Phase,
    /// Lowercased app with the focus when the current touch landed.
    focused: Option<String>,
    /// Rails and corners pass while the focused window is fullscreen.
    pause_in_fullscreen: bool,
    /// The focused window was fullscreen when the current touch landed.
    fullscreen: bool,
    /// Rails and corners ignore fingers landing this long after a key (0: never).
    typing_ms: u64,
    /// When the last key was typed.
    typed_at: Option<u64>,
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

/// Distance travelled along the edge (up or right is positive) and inward, away from
/// the edge toward the middle of the pad (negative when moving toward the edge).
fn travel(edge: Edge, x0: f64, y0: f64, t: &Touch) -> (f64, f64) {
    match edge {
        Edge::Left => (y0 - t.y, t.x - x0),
        Edge::Right => (y0 - t.y, x0 - t.x),
        Edge::Top => (t.x - x0, t.y - y0),
        Edge::Bottom => (t.x - x0, y0 - t.y),
    }
}

impl Slide {
    fn new(along: f64, now_ms: u64) -> Slide {
        Slide {
            pos: along,
            anchor: along,
            last: along,
            t: now_ms,
            speed: 0.0,
            fired: false,
        }
    }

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
                .map(|z| {
                    let (from, to) = z.span(cfg.dead_corner_percent);
                    ZoneArea {
                        edge: z.edge,
                        mode: z.mode,
                        width: z.width_percent,
                        step: z.step_distance_percent,
                        accel: z.acceleration,
                        from,
                        to,
                        has_tap: z.tap().is_some(),
                        has_hold: z.hold().is_some(),
                        has_swipe_in: z.swipe_in().is_some(),
                        app: z.app_key(),
                    }
                })
                .collect(),
            corners: cfg
                .corners
                .iter()
                .map(|c| CornerArea {
                    position: c.position,
                    has_tap: c.tap().is_some(),
                    has_hold: c.hold().is_some(),
                    has_double_tap: c.double_tap().is_some(),
                })
                .collect(),
            corner_size: cfg.dead_corner_percent,
            threshold: cfg.threshold_percent,
            phase: Phase::Idle,
            focused: None,
            pause_in_fullscreen: cfg.pause_in_fullscreen,
            fullscreen: false,
            typing_ms: cfg.ignore_after_typing_ms,
            typed_at: None,
        }
    }

    /// A key was typed: fingers landing soon after are palms or thumbs, and pass. Each key
    /// starts the delay again, so the pauses between keys are covered while typing.
    pub fn typed(&mut self, now_ms: u64) {
        self.typed_at = Some(now_ms);
    }

    fn typing(&self, now_ms: u64) -> bool {
        self.typed_at
            .is_some_and(|at| self.typing_ms > 0 && now_ms.saturating_sub(at) < self.typing_ms)
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Hand every finger on the pad to the desktop until they all lift.
    pub fn pass_through(&mut self) {
        self.phase = Phase::Passthrough;
    }

    /// The rail under (x, y): the focused app's own rail first, then a rail for every app.
    pub fn zone_at(&self, x: f64, y: f64) -> Option<usize> {
        let find = |app: Option<&str>| {
            self.zones
                .iter()
                .position(|z| z.app.as_deref() == app && z.contains(x, y))
        };
        self.focused
            .as_deref()
            .and_then(|app| find(Some(app)))
            .or_else(|| find(None))
    }

    /// A finger is landing on a rail meant for one app, or on any rail or corner when
    /// they pause in fullscreen: the caller must say which window has the focus, with
    /// [`Gesture::set_focused`] and [`Gesture::set_fullscreen`], before passing the frame.
    pub fn wants_focus(&self, touches: &[Touch]) -> bool {
        let [t] = touches else { return false };
        let on = |any_app: bool| {
            self.zones
                .iter()
                .any(|z| (any_app || z.app.is_some()) && z.contains(t.x, t.y))
        };
        let pausing = self.pause_in_fullscreen && (on(true) || self.corner_at(t.x, t.y).is_some());
        matches!(self.phase, Phase::Idle | Phase::TapWait { .. }) && (on(false) || pausing)
    }

    pub fn set_focused(&mut self, app: Option<&str>) {
        self.focused = app.map(str::to_lowercase);
    }

    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        self.fullscreen = fullscreen;
    }

    /// The configured corner under (x, y). Corners are dead_corner_percent of each axis.
    pub fn corner_at(&self, x: f64, y: f64) -> Option<usize> {
        let near = |v: f64| v <= self.corner_size;
        let far = |v: f64| v >= 100.0 - self.corner_size;
        self.corners.iter().position(|c| match c.position {
            Position::TopLeft => near(x) && near(y),
            Position::TopRight => far(x) && near(y),
            Position::BottomLeft => near(x) && far(y),
            Position::BottomRight => far(x) && far(y),
        })
    }

    /// When [`Gesture::tick`] must run if no event comes before: a still finger sends none.
    pub fn deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::TapWait { until, .. } => Some(until),
            Phase::Pending {
                target: Target::SecondTap(_),
                t0,
                ..
            } => Some(t0 + TAP_MAX_MS + 1),
            Phase::Pending {
                target: Target::Corner(c),
                t0,
                ..
            } if self.corners[c].has_hold => Some(t0 + HOLD_MS),
            Phase::Pending {
                target: Target::Corner(_),
                t0,
                ..
            } => Some(t0 + TAP_MAX_MS + 1),
            Phase::Pending {
                swiping_in: true,
                t0,
                ..
            } => Some(t0 + SWIPE_IN_MS + 1),
            Phase::Pending {
                target: Target::Zone(z),
                t0,
                moved: false,
                ..
            } if self.zones[z].has_hold => Some(t0 + HOLD_MS),
            _ => None,
        }
    }

    /// Apply the timeouts that are due, without a new frame.
    pub fn tick(&mut self, now_ms: u64) -> Output {
        let mut out = Output::default();
        self.expire(now_ms, &mut out);
        out.hidden = match self.phase {
            Phase::Pending { slot, .. }
            | Phase::Active { slot, .. }
            | Phase::Spent { slot, .. } => Some(slot),
            Phase::Idle | Phase::Passthrough | Phase::TapWait { .. } => None,
        };
        out
    }

    /// A single tap in a corner that also has a double tap, once no second tap came.
    fn single_tap(&self, corner: usize, out: &mut Output) {
        if self.corners[corner].has_tap {
            out.effects.push(Effect::CornerTap { corner });
        }
    }

    fn expire(&mut self, now_ms: u64, out: &mut Output) {
        if let Phase::TapWait { corner, until } = self.phase {
            if now_ms >= until {
                self.single_tap(corner, out);
                self.phase = Phase::Idle;
            }
            return;
        }
        let Phase::Pending {
            slot,
            id,
            target,
            t0,
            swiping_in,
            moved,
            ..
        } = self.phase
        else {
            return;
        };
        let age = now_ms.saturating_sub(t0);
        self.phase = match target {
            Target::Corner(corner) if self.corners[corner].has_hold && age >= HOLD_MS => {
                out.effects.push(Effect::CornerHold { corner });
                Phase::Spent { slot, id }
            }
            Target::Corner(corner) if !self.corners[corner].has_hold && age > TAP_MAX_MS => {
                Phase::Passthrough
            }
            Target::SecondTap(_) if age > TAP_MAX_MS => Phase::Passthrough,
            Target::Zone(_) if swiping_in && age > SWIPE_IN_MS => Phase::Passthrough,
            Target::Zone(zone)
                if !swiping_in && !moved && self.zones[zone].has_hold && age >= HOLD_MS =>
            {
                out.effects.push(Effect::Hold { zone });
                Phase::Spent { slot, id }
            }
            _ => self.phase,
        };
    }

    pub fn frame(&mut self, touches: &[Touch], button: bool, now_ms: u64) -> Output {
        let mut out = Output::default();
        self.expire(now_ms, &mut out);
        self.phase = match self.phase {
            Phase::Idle | Phase::Passthrough if touches.is_empty() => Phase::Idle,
            Phase::Passthrough => Phase::Passthrough,
            Phase::Idle => self.land(touches, button, now_ms, &mut out),
            Phase::TapWait { .. } if touches.is_empty() => self.phase,
            Phase::TapWait { corner, .. } => match touches {
                [t] if !button && !t.palm && self.corner_at(t.x, t.y) == Some(corner) => {
                    out.hidden = Some(t.slot);
                    Phase::Pending {
                        slot: t.slot,
                        id: t.id,
                        target: Target::SecondTap(corner),
                        x0: t.x,
                        y0: t.y,
                        t0: now_ms,
                        swiping_in: false,
                        moved: false,
                    }
                }
                _ => {
                    self.single_tap(corner, &mut out);
                    self.land(touches, button, now_ms, &mut out)
                }
            },
            Phase::Pending {
                slot,
                id,
                target: Target::Corner(corner),
                x0,
                y0,
                t0,
                ..
            } => match self.own_touch(touches, slot, id, button) {
                Err(Phase::Idle)
                    if now_ms.saturating_sub(t0) <= TAP_MAX_MS
                        && self.corners[corner].has_double_tap =>
                {
                    Phase::TapWait {
                        corner,
                        until: now_ms + DOUBLE_TAP_MS,
                    }
                }
                Err(Phase::Idle) if now_ms.saturating_sub(t0) <= TAP_MAX_MS => {
                    // A corner with only a hold action still clicks on a quick tap.
                    out.effects.push(if self.corners[corner].has_tap {
                        Effect::CornerTap { corner }
                    } else {
                        Effect::Tap { slot }
                    });
                    Phase::Idle
                }
                Err(phase) => phase,
                Ok(t) if (t.x - x0).hypot(t.y - y0) >= self.threshold => Phase::Passthrough,
                Ok(_) => {
                    out.hidden = Some(slot);
                    self.phase
                }
            },
            Phase::Pending {
                slot,
                id,
                target: Target::SecondTap(corner),
                x0,
                y0,
                t0,
                ..
            } => match self.own_touch(touches, slot, id, button) {
                // Fired on the lift, like a tap: a finger that stays or moves is the pointer's.
                Err(Phase::Idle) if now_ms.saturating_sub(t0) <= TAP_MAX_MS => {
                    out.effects.push(Effect::CornerDoubleTap { corner });
                    Phase::Idle
                }
                Err(phase) => phase,
                Ok(t) if (t.x - x0).hypot(t.y - y0) >= self.threshold => Phase::Passthrough,
                Ok(_) => {
                    out.hidden = Some(slot);
                    self.phase
                }
            },
            Phase::Pending {
                slot,
                id,
                target: Target::Zone(zone),
                x0,
                y0,
                t0,
                swiping_in,
                moved,
            } => match self.own_touch(touches, slot, id, button) {
                Err(phase) => {
                    let quick = now_ms.saturating_sub(t0) <= TAP_MAX_MS;
                    // A short flick that started a swipe is not a tap.
                    if phase == Phase::Idle && quick && !swiping_in && !moved {
                        out.effects.push(if self.zones[zone].has_tap {
                            Effect::ZoneTap { zone }
                        } else {
                            Effect::Tap { slot }
                        });
                    }
                    phase
                }
                Ok(t) => self.pending_zone(zone, slot, id, (x0, y0, t0), t, now_ms, &mut out),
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
            Phase::Spent { slot, id } => match self.own_touch(touches, slot, id, button) {
                Err(phase) => phase,
                Ok(_) => {
                    out.hidden = Some(slot);
                    self.phase
                }
            },
        };
        out
    }

    /// A single finger lands: an active corner or a rail takes it, anything else passes.
    fn land(&self, touches: &[Touch], button: bool, now_ms: u64, out: &mut Output) -> Phase {
        let [t] = touches else {
            return Phase::Passthrough;
        };
        let paused = self.pause_in_fullscreen && self.fullscreen;
        if button || t.palm || paused || self.typing(now_ms) {
            return Phase::Passthrough;
        }
        let target = match (self.corner_at(t.x, t.y), self.zone_at(t.x, t.y)) {
            (Some(c), _) => Target::Corner(c),
            (None, Some(z)) => Target::Zone(z),
            (None, None) => return Phase::Passthrough,
        };
        out.hidden = Some(t.slot);
        Phase::Pending {
            slot: t.slot,
            id: t.id,
            target,
            x0: t.x,
            y0: t.y,
            t0: now_ms,
            swiping_in: false,
            moved: false,
        }
    }

    /// A rail's finger moved: start sliding, fire an inward swipe, or give it back.
    #[allow(clippy::too_many_arguments)]
    fn pending_zone(
        &self,
        zone: usize,
        slot: usize,
        id: i32,
        (x0, y0, t0): (f64, f64, u64),
        t: &Touch,
        now_ms: u64,
        out: &mut Output,
    ) -> Phase {
        let z = &self.zones[zone];
        let (along, inward) = travel(z.edge, x0, y0, t);
        let quick = now_ms.saturating_sub(t0) <= SWIPE_IN_MS;
        let was_moved = matches!(self.phase, Phase::Pending { moved: true, .. });
        let moved = was_moved || along.abs().max(inward.abs()) >= self.threshold / 2.0;
        let pending = |swiping_in| Phase::Pending {
            slot,
            id,
            target: Target::Zone(zone),
            x0,
            y0,
            t0,
            swiping_in,
            moved,
        };
        if inward.abs() >= self.threshold && inward.abs() > along.abs() {
            if !(z.has_swipe_in && quick && inward > 0.0) {
                return Phase::Passthrough;
            }
            out.hidden = Some(slot);
            if inward >= SWIPE_IN_PERCENT {
                out.effects.push(Effect::SwipeIn { zone });
                return Phase::Spent { slot, id };
            }
            return pending(true);
        }
        out.hidden = Some(slot);
        if along.abs() >= self.threshold && along != 0.0 {
            let mut slide = Slide::new(along, now_ms);
            if z.mode == Mode::Slider {
                out.effects.push(Effect::Step {
                    zone,
                    up: along > 0.0,
                });
            } else {
                slide.anchor = 0.0;
                self.swipe(zone, &mut slide, out);
            }
            return Phase::Active {
                slot,
                id,
                zone,
                x0,
                y0,
                slide,
            };
        }
        pending(matches!(
            self.phase,
            Phase::Pending {
                swiping_in: true,
                ..
            }
        ))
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

    #[test]
    fn a_finger_landing_on_a_rail_while_typing_goes_to_the_pointer() {
        let mut g = gesture();
        g.typed(1000);
        g.typed(1400);
        // 450 ms after the last key: still typing, though 850 ms after the first.
        assert_eq!(g.frame(&[t(2.0, 50.0)], false, 1850).hidden, None);
        assert_eq!(g.phase(), Phase::Passthrough);
        g.frame(&[], false, 1860);
        let out = g.frame(&[t(2.0, 50.0)], false, 1900);
        assert_eq!(
            out.hidden,
            Some(0),
            "500 ms after the last key, rails work again"
        );
    }

    #[test]
    fn typing_is_ignored_when_the_delay_is_zero() {
        let cfg = format!("ignore_after_typing_ms = 0\n{CFG}");
        let mut g = Gesture::new(&Config::parse(&cfg).unwrap());
        g.typed(1000);
        assert_eq!(g.frame(&[t(2.0, 50.0)], false, 1001).hidden, Some(0));
    }

    fn steps(out: &Output) -> Vec<bool> {
        out.effects
            .iter()
            .filter_map(|e| match e {
                Effect::Step { up, .. } => Some(*up),
                _ => None,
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

    fn rail(extra: &str) -> Gesture {
        with_zone(extra)
    }

    #[test]
    fn hold_fires_after_600_ms_even_without_new_events() {
        let mut g = rail("cmd_hold = \"h\"");
        g.frame(&[t(4.0, 50.0)], false, 0);
        assert_eq!(g.deadline(), Some(HOLD_MS));
        assert!(g.tick(HOLD_MS - 1).effects.is_empty());
        let out = g.tick(HOLD_MS);
        assert_eq!(out.effects, vec![Effect::Hold { zone: 0 }]);
        assert_eq!(out.hidden, Some(0), "the finger stays hidden");
        // Sliding afterwards does nothing; lifting ends it without a click.
        assert!(g.frame(&[t(4.0, 30.0)], false, 700).effects.is_empty());
        assert_eq!(g.frame(&[], false, 800), Output::default());
        assert_eq!(g.phase(), Phase::Idle);
    }

    #[test]
    fn hold_does_not_fire_once_the_finger_slides() {
        let mut g = rail("cmd_hold = \"h\"");
        g.frame(&[t(4.0, 50.0)], false, 0);
        g.frame(&[t(4.0, 45.0)], false, 100);
        assert_eq!(g.deadline(), None);
        assert!(steps(&g.frame(&[t(4.0, 45.0)], false, 900)).is_empty());
        assert!(
            !g.frame(&[t(4.0, 45.0)], false, 900)
                .effects
                .contains(&Effect::Hold { zone: 0 })
        );
    }

    #[test]
    fn fast_inward_swipe_fires_slow_one_moves_the_pointer() {
        let mut g = rail("cmd_swipe_in = \"s\"");
        g.frame(&[t(2.0, 50.0)], false, 0);
        let out = g.frame(&[t(10.0, 50.0)], false, 60);
        assert_eq!(
            (out.hidden, out.effects.len()),
            (Some(0), 0),
            "maybe a swipe"
        );
        let out = g.frame(&[t(25.0, 51.0)], false, 120);
        assert_eq!(out.effects, vec![Effect::SwipeIn { zone: 0 }]);
        assert!(matches!(g.phase(), Phase::Spent { .. }));

        let mut g = rail("cmd_swipe_in = \"s\"");
        g.frame(&[t(2.0, 50.0)], false, 0);
        g.frame(&[t(10.0, 50.0)], false, 60);
        let out = g.tick(SWIPE_IN_MS + 1);
        assert_eq!(
            (out.hidden, g.phase()),
            (None, Phase::Passthrough),
            "too slow"
        );
    }

    #[test]
    fn a_short_inward_flick_is_not_a_tap() {
        let mut g = rail("cmd_swipe_in = \"s\"\ncmd_tap = \"t\"");
        g.frame(&[t(2.0, 50.0)], false, 0);
        g.frame(&[t(10.0, 50.0)], false, 40);
        let out = g.frame(&[], false, 80);
        assert!(out.effects.is_empty(), "{:?}", out.effects);
    }

    #[test]
    fn a_finger_that_starts_to_slide_does_not_hold() {
        let mut g = rail("cmd_hold = \"h\"");
        g.frame(&[t(4.0, 50.0)], false, 0);
        g.frame(&[t(4.0, 48.0)], false, 100); // 2%: under the threshold, over half of it
        assert_eq!(g.deadline(), None);
        assert!(g.tick(HOLD_MS + 50).effects.is_empty());
        assert_eq!(steps(&g.frame(&[t(4.0, 46.0)], false, 700)), vec![true]);
    }

    #[test]
    fn inward_moves_pass_through_on_rails_without_swipe_in() {
        let mut g = rail("");
        g.frame(&[t(2.0, 50.0)], false, 0);
        assert_eq!(g.frame(&[t(10.0, 50.0)], false, 60).hidden, None);
    }

    #[test]
    fn rails_and_corners_pass_while_a_window_is_fullscreen_when_asked() {
        let cfg = format!(
            "pause_in_fullscreen = true\n{CFG}[[corner]]\nposition = \"top-right\"\ncmd_tap = \"c\"\n"
        );
        let mut g = Gesture::new(&Config::parse(&cfg).unwrap());
        assert!(g.wants_focus(&[t(2.0, 50.0)]), "any rail asks");
        assert!(g.wants_focus(&[t(95.0, 5.0)]), "and any corner");
        assert!(!g.wants_focus(&[t(50.0, 50.0)]), "the middle does not");
        g.set_fullscreen(true);
        assert_eq!(g.frame(&[t(2.0, 50.0)], false, 0).hidden, None);
        assert_eq!(g.phase(), Phase::Passthrough);
        g.frame(&[], false, 50);
        g.set_fullscreen(false);
        assert_eq!(g.frame(&[t(2.0, 50.0)], false, 100).hidden, Some(0));

        // Without the setting, fullscreen changes nothing and is not even asked.
        let mut g = gesture();
        assert!(!g.wants_focus(&[t(2.0, 50.0)]));
        g.set_fullscreen(true);
        assert_eq!(g.frame(&[t(2.0, 50.0)], false, 0).hidden, Some(0));
    }

    fn double_tap_corner() -> Gesture {
        let cfg = format!(
            "{CFG}[[corner]]\nposition = \"top-right\"\ncmd_tap = \"one\"\ncmd_double_tap = \"two\"\n"
        );
        Gesture::new(&Config::parse(&cfg).unwrap())
    }

    #[test]
    fn two_quick_taps_in_a_corner_run_its_double_tap_only() {
        let mut g = double_tap_corner();
        g.frame(&[t(95.0, 5.0)], false, 0);
        let out = g.frame(&[], false, 80);
        assert!(out.effects.is_empty(), "the single tap waits");
        assert_eq!(g.deadline(), Some(80 + DOUBLE_TAP_MS));
        let out = g.frame(&[t(96.0, 4.0)], false, 200);
        assert!(out.effects.is_empty(), "fires on the lift");
        assert_eq!(out.hidden, Some(0), "the second finger is held back");
        let out = g.frame(&[], false, 260);
        assert_eq!(out.effects, vec![Effect::CornerDoubleTap { corner: 0 }]);
        assert_eq!(g.phase(), Phase::Idle);
    }

    #[test]
    fn a_second_touch_that_moves_or_rests_goes_to_the_pointer() {
        let mut g = double_tap_corner();
        g.frame(&[t(95.0, 5.0)], false, 0);
        g.frame(&[], false, 80);
        g.frame(&[t(95.0, 5.0)], false, 150);
        let out = g.frame(&[t(80.0, 20.0)], false, 170);
        assert_eq!(
            (out.hidden, g.phase()),
            (None, Phase::Passthrough),
            "tap then drag"
        );
        assert!(g.frame(&[], false, 300).effects.is_empty());

        g.frame(&[t(95.0, 5.0)], false, 1000);
        g.frame(&[], false, 1080);
        g.frame(&[t(95.0, 5.0)], false, 1150);
        assert_eq!(g.deadline(), Some(1150 + TAP_MAX_MS + 1));
        let out = g.tick(1150 + TAP_MAX_MS + 1);
        assert_eq!(
            (out.hidden, g.phase()),
            (None, Phase::Passthrough),
            "resting"
        );
        assert!(g.frame(&[], false, 1600).effects.is_empty());
    }

    #[test]
    fn a_lone_tap_in_a_double_tap_corner_runs_its_tap_after_the_wait() {
        let mut g = double_tap_corner();
        g.frame(&[t(95.0, 5.0)], false, 0);
        g.frame(&[], false, 80);
        assert!(g.tick(80 + DOUBLE_TAP_MS - 1).effects.is_empty());
        let out = g.tick(80 + DOUBLE_TAP_MS);
        assert_eq!(out.effects, vec![Effect::CornerTap { corner: 0 }]);
        assert_eq!(g.phase(), Phase::Idle);

        // A touch elsewhere ends the wait at once: the tap runs, the touch is handled.
        g.frame(&[t(95.0, 5.0)], false, 1000);
        g.frame(&[], false, 1080);
        let out = g.frame(&[t(2.0, 50.0)], false, 1150);
        assert_eq!(out.effects, vec![Effect::CornerTap { corner: 0 }]);
        assert_eq!(out.hidden, Some(0), "the rail takes the new finger");
    }

    #[test]
    fn corner_tap_runs_its_action_and_a_resting_finger_is_given_back() {
        let cfg = format!("{CFG}[[corner]]\nposition = \"top-right\"\ncmd_tap = \"c\"\n");
        let mut g = Gesture::new(&Config::parse(&cfg).unwrap());
        assert_eq!(g.frame(&[t(95.0, 5.0)], false, 0).hidden, Some(0));
        let out = g.frame(&[], false, 100);
        assert_eq!(out.effects, vec![Effect::CornerTap { corner: 0 }]);

        assert_eq!(g.frame(&[t(95.0, 5.0)], false, 1000).hidden, Some(0));
        let out = g.tick(1000 + TAP_MAX_MS + 1);
        assert_eq!((out.hidden, g.phase()), (None, Phase::Passthrough));
        assert!(g.frame(&[], false, 1500).effects.is_empty());

        // A corner without an action stays an ordinary touch.
        assert_eq!(g.frame(&[t(5.0, 95.0)], false, 2000), Output::default());
    }

    #[test]
    fn corner_hold_fires_after_600_ms_and_a_quick_tap_still_clicks() {
        let cfg = format!("{CFG}[[corner]]\nposition = \"top-left\"\nhold = \"caps_lock\"\n");
        let mut g = Gesture::new(&Config::parse(&cfg).unwrap());
        g.frame(&[t(5.0, 5.0)], false, 0);
        assert_eq!(g.deadline(), Some(HOLD_MS));
        assert_eq!(
            g.tick(TAP_MAX_MS + 50).hidden,
            Some(0),
            "still waiting for a hold"
        );
        let out = g.tick(HOLD_MS);
        assert_eq!(out.effects, vec![Effect::CornerHold { corner: 0 }]);
        assert_eq!(g.frame(&[], false, 700), Output::default());

        g.frame(&[t(5.0, 5.0)], false, 1000);
        let out = g.frame(&[], false, 1080);
        assert_eq!(
            out.effects,
            vec![Effect::Tap { slot: 0 }],
            "no tap action: ordinary click"
        );
    }

    #[test]
    fn corner_with_tap_and_hold_runs_the_right_one() {
        let cfg = format!(
            "{CFG}[[corner]]\nposition = \"top-left\"\ntap = \"mute\"\nhold = \"caps_lock\"\n"
        );
        let mut g = Gesture::new(&Config::parse(&cfg).unwrap());
        g.frame(&[t(5.0, 5.0)], false, 0);
        assert_eq!(
            g.frame(&[], false, 100).effects,
            vec![Effect::CornerTap { corner: 0 }]
        );
        g.frame(&[t(5.0, 5.0)], false, 1000);
        assert_eq!(
            g.tick(1000 + HOLD_MS).effects,
            vec![Effect::CornerHold { corner: 0 }]
        );
    }

    #[test]
    fn segments_split_an_edge() {
        let cfg = "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
                   action = \"volume\"\nto_percent = 50.0\n\
                   [[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
                   action = \"brightness\"\nfrom_percent = 50.0\n";
        let g = Gesture::new(&Config::parse(cfg).unwrap());
        assert_eq!(g.zone_at(4.0, 30.0), Some(0));
        assert_eq!(g.zone_at(4.0, 70.0), Some(1));
        assert_eq!(g.zone_at(4.0, 5.0), None, "dead corner still applies");
        assert_eq!(g.zone_at(4.0, 95.0), None);
    }

    #[test]
    fn the_focused_apps_rail_wins_over_the_rail_for_every_app() {
        let cfg = "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
                   action = \"volume\"\n\
                   [[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
                   action = \"track\"\napp = \"MPV\"\nto_percent = 50.0\n\
                   [[zone]]\nedge = \"top\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
                   action = \"workspace\"\napp = \"firefox\"\n";
        let mut g = Gesture::new(&Config::parse(cfg).unwrap());
        assert!(g.wants_focus(&[t(4.0, 30.0)]), "lands on mpv's rail");
        assert!(
            !g.wants_focus(&[t(4.0, 70.0)]),
            "only the rail for every app here"
        );
        assert!(!g.wants_focus(&[t(50.0, 50.0)]));
        assert_eq!(
            g.zone_at(4.0, 30.0),
            Some(0),
            "no app known: the general rail"
        );
        assert_eq!(g.zone_at(50.0, 4.0), None, "firefox's rail needs firefox");
        g.set_focused(Some("mpv"));
        assert_eq!(g.zone_at(4.0, 30.0), Some(1), "case is ignored");
        assert_eq!(g.zone_at(4.0, 70.0), Some(0), "mpv's rail stops at 50%");
        g.set_focused(Some("org.gnome.Nautilus"));
        assert_eq!(g.zone_at(4.0, 30.0), Some(0));
        g.set_focused(Some("mpv"));
        let out = g.frame(&[t(4.0, 30.0)], false, 0);
        assert_eq!(out.hidden, Some(0));
        assert!(matches!(
            g.phase(),
            Phase::Pending {
                target: Target::Zone(1),
                ..
            }
        ));
        assert!(
            !g.wants_focus(&[t(4.0, 30.0)]),
            "asked once, when the finger lands"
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
