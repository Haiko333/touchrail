//! The part of a session that needs no hardware: the model of the real pad, the gesture
//! state machine, and the frames the virtual pad must receive. The daemon feeds it events
//! from the touchpad; `touchrail replay` and the tests feed it a recording.

use crate::config::Config;
use crate::focus::Focus;
use crate::gesture::{self, Effect, Gesture, Output, Touch};
use crate::mirror::{Fed, Mirror, State};
use evdev::{InputEvent, KeyCode};

pub struct Engine {
    pub mirror: Mirror,
    pub gesture: Gesture,
    /// `(min, max)` of the X and Y axes.
    x: (i32, i32),
    y: (i32, i32),
}

/// What one frame or timeout leads to.
#[derive(Debug, Default)]
pub struct Reaction {
    /// Effects to run, held-back taps excepted: those are already in `frames`.
    pub effects: Vec<Effect>,
    /// Frames for the virtual pad, in order, each without its SYN_REPORT.
    pub frames: Vec<Vec<InputEvent>>,
}

impl Engine {
    pub fn new(cfg: &Config, slots: usize, keys: Vec<u16>, x: (i32, i32), y: (i32, i32)) -> Self {
        Engine {
            mirror: Mirror::new(slots, keys),
            gesture: Gesture::new(cfg),
            x,
            y,
        }
    }

    pub fn feed(&mut self, ev: InputEvent) -> Fed {
        self.mirror.feed(ev)
    }

    /// A key was typed on a keyboard (see [`crate::device::is_typing`]).
    pub fn typed(&mut self, now_ms: u64) {
        self.gesture.typed(now_ms);
    }

    /// Fingers on the real pad, in percent.
    pub fn touches(&self) -> Vec<Touch> {
        gesture::touches(self.mirror.real(), self.x, self.y)
    }

    /// A frame of the real pad just ended (`feed` returned `Frame`). `focus` tells the
    /// focused window; it is asked only when a finger lands where that matters (a rail
    /// for one app, or any rail or corner when they pause in fullscreen).
    pub fn frame(&mut self, now_ms: u64, focus: impl FnOnce() -> Focus) -> Reaction {
        let real = self.mirror.real();
        let button = [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE]
            .iter()
            .any(|k| real.keys.get(&k.0) == Some(&1));
        let touches = self.touches();
        if self.gesture.wants_focus(&touches) {
            let focus = focus();
            self.gesture.set_focused(focus.app.as_deref());
            self.gesture.set_fullscreen(focus.fullscreen);
        }
        let out = self.gesture.frame(&touches, button, now_ms);
        self.react(out)
    }

    /// No event came before the gesture's deadline (a finger resting still).
    pub fn tick(&mut self, now_ms: u64) -> Reaction {
        let out = self.gesture.tick(now_ms);
        self.react(out)
    }

    /// Give every finger to the desktop, after a resync or a reload. `state` is the pad
    /// as read from the kernel, when there is one.
    pub fn pass_through(&mut self, state: Option<(State, usize)>) -> Vec<InputEvent> {
        if let Some((state, cur)) = state {
            self.mirror.resync(state, cur);
        }
        self.gesture.pass_through();
        self.mirror.frame(None, None)
    }

    /// A new config: no gesture survives, since zone indexes may have changed.
    pub fn reconfigure(&mut self, cfg: &Config) -> Vec<InputEvent> {
        self.gesture = Gesture::new(cfg);
        self.pass_through(None)
    }

    fn react(&mut self, out: Output) -> Reaction {
        let mut r = Reaction::default();
        for effect in out.effects {
            match effect {
                Effect::Tap { slot } => r.frames.push(self.mirror.frame(None, Some(slot))),
                other => r.effects.push(other),
            }
        }
        r.frames.push(self.mirror.frame(out.hidden, None));
        r.frames.retain(|f| !f.is_empty());
        r
    }
}
