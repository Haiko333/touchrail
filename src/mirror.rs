//! Mirror of a multitouch (protocol B) touchpad.
//!
//! The mirror tracks the state of the real device and the state already sent to the
//! virtual one. At each frame (SYN_REPORT) it emits the difference between what the
//! virtual device should show and what it shows, so hiding or revealing a finger never
//! leaves libinput with a half-updated slot. A revealed finger shows up as a fresh touch
//! at its current position, in the same frame as whatever caused the reveal.

use evdev::{AbsoluteAxisCode as Abs, EventType, InputEvent, KeyCode, SynchronizationCode};
use std::collections::BTreeMap;

const MT_FIRST: u16 = Abs::ABS_MT_SLOT.0;
const MT_LAST: u16 = 0x3e; // ABS_MT_TOOL_Y, last multitouch axis in input-event-codes.h
pub const MT_TOOL_PALM: i32 = 2;

/// BTN_TOOL_FINGER .. BTN_TOOL_QUINTTAP, indexed by finger count - 1.
const TOOL_KEYS: [KeyCode; 5] = [
    KeyCode::BTN_TOOL_FINGER,
    KeyCode::BTN_TOOL_DOUBLETAP,
    KeyCode::BTN_TOOL_TRIPLETAP,
    KeyCode::BTN_TOOL_QUADTAP,
    KeyCode::BTN_TOOL_QUINTTAP,
];

/// One multitouch slot. Axis values outlive the contact, as in the kernel: a new contact
/// only reports the axes that changed since the previous one in the same slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slot {
    pub id: Option<i32>,
    pub axes: BTreeMap<u16, i32>,
}

impl Slot {
    pub fn axis(&self, code: Abs) -> Option<i32> {
        self.axes.get(&code.0).copied()
    }
}

/// Device state as a set of values, shared by the real and the virtual side.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub slots: Vec<Slot>,
    pub keys: BTreeMap<u16, i32>,
    pub abs: BTreeMap<u16, i32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fed {
    /// The frame is not complete yet.
    Partial,
    /// A frame ended: call [`Mirror::frame`].
    Frame,
    /// Events were dropped by the kernel: re-read the device and call [`Mirror::resync`].
    Resync,
}

pub struct Mirror {
    real: State,
    out: State,
    /// Order in which the current contacts started, for the single-touch pointer emulation.
    started: Vec<u64>,
    last_id: Vec<i32>,
    seq: u64,
    cur: usize,
    dropping: bool,
    /// MSC and other events passed through unchanged with the next frame.
    extra: Vec<InputEvent>,
    supported_keys: Vec<u16>,
}

impl Mirror {
    pub fn new(slots: usize, supported_keys: Vec<u16>) -> Self {
        let empty = State {
            slots: vec![Slot::default(); slots],
            ..State::default()
        };
        Mirror {
            real: empty.clone(),
            out: empty,
            started: vec![0; slots],
            last_id: vec![-1; slots],
            seq: 0,
            cur: 0,
            dropping: false,
            extra: Vec::new(),
            supported_keys,
        }
    }

    pub fn real(&self) -> &State {
        &self.real
    }

    /// Update the real state with one event from the device.
    pub fn feed(&mut self, ev: InputEvent) -> Fed {
        let (ty, code, value) = (ev.event_type(), ev.code(), ev.value());
        if ty == EventType::SYNCHRONIZATION {
            if code == SynchronizationCode::SYN_DROPPED.0 {
                self.dropping = true;
                self.extra.clear();
            } else if code == SynchronizationCode::SYN_REPORT.0 {
                let fed = if self.dropping {
                    Fed::Resync
                } else {
                    Fed::Frame
                };
                self.dropping = false;
                return fed;
            }
            return Fed::Partial;
        }
        if self.dropping {
            return Fed::Partial;
        }
        match ty {
            EventType::ABSOLUTE if code == Abs::ABS_MT_SLOT.0 => {
                self.cur = usize::try_from(value).unwrap_or(usize::MAX);
            }
            EventType::ABSOLUTE if code == Abs::ABS_MT_TRACKING_ID.0 => {
                if self.cur < self.real.slots.len() {
                    self.set_tracking_id(self.cur, value);
                }
            }
            EventType::ABSOLUTE if (MT_FIRST..=MT_LAST).contains(&code) => {
                if let Some(slot) = self.real.slots.get_mut(self.cur) {
                    slot.axes.insert(code, value);
                }
            }
            EventType::ABSOLUTE => {
                self.real.abs.insert(code, value);
            }
            EventType::KEY => {
                self.real.keys.insert(code, value);
            }
            _ => self.extra.push(ev),
        }
        Fed::Partial
    }

    fn set_tracking_id(&mut self, slot: usize, value: i32) {
        if value < 0 {
            self.real.slots[slot].id = None;
        } else {
            self.seq += 1;
            self.started[slot] = self.seq;
            self.last_id[slot] = value;
            self.real.slots[slot].id = Some(value);
        }
    }

    /// Replace the real state after a SYN_DROPPED (or when grabbing a device in use).
    pub fn resync(&mut self, real: State, cur_slot: usize) {
        let ids: Vec<Option<i32>> = real.slots.iter().map(|s| s.id).collect();
        self.real = real;
        self.cur = cur_slot;
        for (i, id) in ids.into_iter().enumerate() {
            self.real.slots[i].id = None;
            if let Some(id) = id {
                self.set_tracking_id(i, id);
            }
        }
    }

    /// Events that bring the virtual device to the real state, minus the `hidden` slot,
    /// plus the `ghost` slot: the last contact of a slot that has lifted, replayed once so
    /// a tap that touchrail held back still reaches the desktop. Slot changes come first,
    /// before buttons, so a revealed finger is known when a click in the same frame lands.
    pub fn frame(&mut self, hidden: Option<usize>, ghost: Option<usize>) -> Vec<InputEvent> {
        let mut slots = self.real.slots.clone();
        let mut delta = 0i32;
        if let Some(h) = hidden.filter(|&h| slots[h].id.is_some()) {
            slots[h].id = None;
            delta -= 1;
        }
        if let Some(g) = ghost.filter(|&g| slots[g].id.is_none() && self.last_id[g] >= 0) {
            slots[g].id = Some(self.last_id[g]);
            delta += 1;
        }

        let mut keys = self.real.keys.clone();
        let mut abs = self.real.abs.clone();
        if delta != 0 {
            self.recount(&mut keys, delta);
        }
        if hidden.is_some() || ghost.is_some() {
            self.emulate_pointer(&slots, &mut abs);
        }
        self.diff(State { slots, keys, abs })
    }

    /// Events that lift every finger and release every button, for a clean exit.
    pub fn release(&mut self) -> Vec<InputEvent> {
        let slots = vec![Slot::default(); self.out.slots.len()];
        let keys = self.out.keys.keys().map(|&k| (k, 0)).collect();
        self.extra.clear();
        self.diff(State {
            slots,
            keys,
            abs: self.out.abs.clone(),
        })
    }

    /// Rewrite BTN_TOUCH and BTN_TOOL_* for `delta` more (or fewer) fingers than the
    /// device reports. Counting from the tool keys, not the slots, keeps pads that track
    /// fewer slots than fingers right.
    fn recount(&self, keys: &mut BTreeMap<u16, i32>, delta: i32) {
        let real = TOOL_KEYS
            .iter()
            .rposition(|k| keys.get(&k.0) == Some(&1))
            .map_or(0, |i| i as i32 + 1);
        let count = (real + delta).clamp(0, TOOL_KEYS.len() as i32);
        for (i, k) in TOOL_KEYS.iter().enumerate() {
            if self.supported_keys.contains(&k.0) {
                keys.insert(k.0, i32::from(count == i as i32 + 1));
            }
        }
        if self.supported_keys.contains(&KeyCode::BTN_TOUCH.0) {
            keys.insert(KeyCode::BTN_TOUCH.0, i32::from(count > 0));
        }
    }

    /// ABS_X/ABS_Y follow the oldest visible contact, as the kernel does.
    fn emulate_pointer(&self, slots: &[Slot], abs: &mut BTreeMap<u16, i32>) {
        let oldest = (0..slots.len())
            .filter(|&i| slots[i].id.is_some())
            .min_by_key(|&i| self.started[i]);
        let Some(i) = oldest else {
            abs.extend(self.out.abs.iter().filter(|(k, _)| **k <= Abs::ABS_Y.0));
            return;
        };
        for (st, mt) in [
            (Abs::ABS_X, Abs::ABS_MT_POSITION_X),
            (Abs::ABS_Y, Abs::ABS_MT_POSITION_Y),
        ] {
            if let (true, Some(v)) = (abs.contains_key(&st.0), slots[i].axis(mt)) {
                abs.insert(st.0, v);
            }
        }
    }

    fn diff(&mut self, want: State) -> Vec<InputEvent> {
        let mut evs = Vec::new();
        let abs_ev = |code: u16, v: i32| InputEvent::new(EventType::ABSOLUTE.0, code, v);
        for (i, (w, o)) in want.slots.iter().zip(&self.out.slots).enumerate() {
            let start = evs.len();
            match (w.id, o.id) {
                (None, None) => {}
                (None, Some(_)) => evs.push(abs_ev(Abs::ABS_MT_TRACKING_ID.0, -1)),
                (Some(id), old) => {
                    let fresh = old != Some(id);
                    if fresh && old.is_some() {
                        // Another contact took the slot: end the old one first, or
                        // libinput would merge the two fingers into one.
                        evs.push(abs_ev(Abs::ABS_MT_TRACKING_ID.0, -1));
                    }
                    if fresh {
                        evs.push(abs_ev(Abs::ABS_MT_TRACKING_ID.0, id));
                    }
                    for (&code, &v) in &w.axes {
                        if fresh || o.axes.get(&code) != Some(&v) {
                            evs.push(abs_ev(code, v));
                        }
                    }
                }
            }
            if evs.len() > start {
                evs.insert(start, abs_ev(Abs::ABS_MT_SLOT.0, i as i32));
            }
        }
        for (&code, &v) in &want.keys {
            if self.out.keys.get(&code).copied().unwrap_or(0) != v {
                evs.push(InputEvent::new(EventType::KEY.0, code, v));
            }
        }
        for (&code, &v) in &want.abs {
            if self.out.abs.get(&code) != Some(&v) {
                evs.push(abs_ev(code, v));
            }
        }
        if !evs.is_empty() {
            evs.append(&mut self.extra);
        }
        self.extra.clear();
        // Axes of a hidden contact are not sent: keep the old ones so they go out on reveal.
        let mut out_slots = want.slots;
        for (w, o) in out_slots.iter_mut().zip(&self.out.slots) {
            if w.id.is_none() {
                w.axes = o.axes.clone();
            }
        }
        self.out = State {
            slots: out_slots,
            keys: want.keys,
            abs: want.abs,
        };
        evs
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const X: u16 = Abs::ABS_MT_POSITION_X.0;
    pub const Y: u16 = Abs::ABS_MT_POSITION_Y.0;
    const SLOT: u16 = Abs::ABS_MT_SLOT.0;
    const ID: u16 = Abs::ABS_MT_TRACKING_ID.0;
    const TOUCH: u16 = KeyCode::BTN_TOUCH.0;
    const FINGER: u16 = KeyCode::BTN_TOOL_FINGER.0;
    const DOUBLE: u16 = KeyCode::BTN_TOOL_DOUBLETAP.0;
    pub const LEFT: u16 = KeyCode::BTN_LEFT.0;

    pub fn abs(code: u16, v: i32) -> InputEvent {
        InputEvent::new(EventType::ABSOLUTE.0, code, v)
    }
    pub fn key(code: u16, v: i32) -> InputEvent {
        InputEvent::new(EventType::KEY.0, code, v)
    }

    pub fn pad() -> Mirror {
        let keys = [LEFT, TOUCH, FINGER, DOUBLE, KeyCode::BTN_TOOL_TRIPLETAP.0];
        Mirror::new(5, keys.to_vec())
    }

    /// Feed a frame and check it is complete.
    pub fn feed(m: &mut Mirror, evs: &[InputEvent]) {
        for &e in evs {
            assert_eq!(m.feed(e), Fed::Partial);
        }
        let syn = InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0);
        assert_eq!(m.feed(syn), Fed::Frame);
    }

    pub fn finger_down(slot: i32, id: i32, x: i32, y: i32) -> Vec<InputEvent> {
        vec![abs(SLOT, slot), abs(ID, id), abs(X, x), abs(Y, y)]
    }

    pub fn tuples(evs: &[InputEvent]) -> Vec<(u16, u16, i32)> {
        evs.iter()
            .map(|e| (e.event_type().0, e.code(), e.value()))
            .collect()
    }

    fn has(evs: &[InputEvent], code: u16, v: i32) -> bool {
        evs.iter().any(|e| e.code() == code && e.value() == v)
    }

    #[test]
    fn passes_a_plain_touch_through() {
        let mut m = pad();
        let mut down = finger_down(0, 7, 100, 200);
        // Keys go out sorted by code; libinput reads the whole frame at SYN_REPORT.
        down.extend([key(FINGER, 1), key(TOUCH, 1)]);
        feed(&mut m, &down);
        let out = m.frame(None, None);
        assert_eq!(tuples(&out), tuples(&down));

        feed(&mut m, &[abs(X, 110)]);
        assert_eq!(
            tuples(&m.frame(None, None)),
            tuples(&[abs(SLOT, 0), abs(X, 110)])
        );
    }

    #[test]
    fn hides_a_held_finger_completely() {
        let mut m = pad();
        let mut down = finger_down(0, 7, 100, 200);
        down.extend([key(TOUCH, 1), key(FINGER, 1)]);
        feed(&mut m, &down);
        assert!(m.frame(Some(0), None).is_empty());
        feed(&mut m, &[abs(Y, 150)]);
        assert!(m.frame(Some(0), None).is_empty());
    }

    #[test]
    fn reveals_held_finger_before_the_click_in_the_same_frame() {
        let mut m = pad();
        let mut down = finger_down(0, 7, 4000, 2900);
        down.extend([key(TOUCH, 1), key(FINGER, 1)]);
        feed(&mut m, &down);
        assert!(m.frame(Some(0), None).is_empty());

        feed(&mut m, &[key(LEFT, 1)]);
        let out = m.frame(None, None);
        let pos = |code, v| out.iter().position(|e| e.code() == code && e.value() == v);
        let click = pos(LEFT, 1).expect("click forwarded");
        assert!(pos(ID, 7).expect("finger revealed") < click);
        assert!(pos(X, 4000).unwrap() < click && pos(Y, 2900).unwrap() < click);
        assert!(has(&out, TOUCH, 1) && has(&out, FINGER, 1));
    }

    #[test]
    fn second_finger_reveals_the_first_in_the_same_frame() {
        let mut m = pad();
        let mut down = finger_down(0, 7, 100, 200);
        down.extend([key(TOUCH, 1), key(FINGER, 1)]);
        feed(&mut m, &down);
        assert!(m.frame(Some(0), None).is_empty());

        let mut second = finger_down(1, 8, 300, 400);
        second.extend([key(FINGER, 0), key(KeyCode::BTN_TOOL_DOUBLETAP.0, 1)]);
        feed(&mut m, &second);
        let out = m.frame(None, None);
        assert!(has(&out, ID, 7) && has(&out, ID, 8));
        assert!(has(&out, TOUCH, 1) && has(&out, DOUBLE, 1));
        assert!(!has(&out, FINGER, 0), "FINGER was never sent as pressed");
    }

    #[test]
    fn hiding_one_of_two_fingers_reports_one_finger() {
        let mut m = pad();
        let mut two = finger_down(0, 7, 100, 200);
        two.extend(finger_down(1, 8, 300, 400));
        two.extend([key(TOUCH, 1), key(DOUBLE, 1)]);
        feed(&mut m, &two);
        let out = m.frame(Some(0), None);
        assert!(has(&out, ID, 8) && !has(&out, ID, 7));
        assert!(has(&out, FINGER, 1) && !has(&out, DOUBLE, 1));
    }

    #[test]
    fn reveal_includes_axes_the_kernel_did_not_resend() {
        let mut m = pad();
        feed(&mut m, &finger_down(0, 7, 100, 200));
        m.frame(None, None);
        feed(&mut m, &[abs(ID, -1)]);
        m.frame(None, None);
        // Same slot, same position: the kernel only sends the new tracking id.
        feed(&mut m, &[abs(ID, 9)]);
        assert!(m.frame(Some(0), None).is_empty());
        feed(&mut m, &[key(LEFT, 1)]);
        let out = m.frame(None, None);
        assert!(has(&out, ID, 9) && has(&out, X, 100) && has(&out, Y, 200));
    }

    #[test]
    fn ghost_replays_a_held_tap_then_lifts_it() {
        let mut m = pad();
        let mut down = finger_down(0, 7, 100, 200);
        down.extend([key(TOUCH, 1), key(FINGER, 1)]);
        feed(&mut m, &down);
        assert!(m.frame(Some(0), None).is_empty());
        feed(&mut m, &[abs(ID, -1), key(TOUCH, 0), key(FINGER, 0)]);

        let tap = m.frame(None, Some(0));
        assert!(has(&tap, ID, 7) && has(&tap, X, 100) && has(&tap, TOUCH, 1));
        let lift = m.frame(None, None);
        assert!(has(&lift, ID, -1) && has(&lift, TOUCH, 0) && has(&lift, FINGER, 0));
    }

    #[test]
    fn new_contact_in_a_busy_slot_ends_the_old_one_first() {
        let mut m = pad();
        feed(&mut m, &finger_down(0, 7, 100, 200));
        m.frame(None, None);
        // Lift and new touch in the same slot within one frame.
        feed(&mut m, &[abs(ID, -1), abs(ID, 8), abs(X, 500)]);
        let out = tuples(&m.frame(None, None));
        let lift = out
            .iter()
            .position(|e| e.1 == ID && e.2 == -1)
            .expect("old lifted");
        let new = out
            .iter()
            .position(|e| e.1 == ID && e.2 == 8)
            .expect("new started");
        assert!(lift < new);
    }

    #[test]
    fn release_lifts_everything() {
        let mut m = pad();
        let mut down = finger_down(0, 7, 100, 200);
        down.extend([key(TOUCH, 1), key(FINGER, 1), key(LEFT, 1)]);
        feed(&mut m, &down);
        m.frame(None, None);
        let out = m.release();
        assert!(has(&out, ID, -1) && has(&out, TOUCH, 0) && has(&out, LEFT, 0));
        assert!(m.release().is_empty());
    }

    #[test]
    fn resync_after_dropped_events() {
        let mut m = pad();
        let drop = InputEvent::new(EventType::SYNCHRONIZATION.0, 3, 0);
        assert_eq!(m.feed(drop), Fed::Partial);
        assert_eq!(m.feed(abs(X, 5)), Fed::Partial);
        let syn = InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0);
        assert_eq!(m.feed(syn), Fed::Resync);

        let mut real = State {
            slots: vec![Slot::default(); 5],
            ..State::default()
        };
        real.slots[2] = Slot {
            id: Some(4),
            axes: [(X, 10), (Y, 20)].into(),
        };
        real.keys.insert(TOUCH, 1);
        m.resync(real, 2);
        let out = m.frame(None, None);
        assert!(has(&out, SLOT, 2) && has(&out, ID, 4) && has(&out, TOUCH, 1));
    }
}
