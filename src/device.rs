//! The real touchpad (find, grab, read its state) and its virtual twin.

use crate::mirror::{Slot, State};
use evdev::raw_stream::{self, RawDevice};
use evdev::uinput::VirtualDevice;
use evdev::{AbsInfo, AbsoluteAxisCode as Abs, BusType, KeyCode, PropType, UinputAbsSetup};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

nix::ioctl_read_buf!(eviocgmtslots, b'E', 0x0a, i32);

pub struct Pad {
    pub path: PathBuf,
    pub dev: RawDevice,
    pub name: String,
    /// `(min, max)` of the X and Y axes.
    pub x: (i32, i32),
    pub y: (i32, i32),
    pub slots: usize,
}

/// touchrail's own keyboard, which presses media keys: its keys are not typing.
pub const MEDIA_KEYS_NAME: &str = "touchrail media keys";

fn is_touchpad(dev: &RawDevice) -> bool {
    dev.properties().contains(PropType::POINTER)
        && dev
            .supported_absolute_axes()
            .is_some_and(|a| a.contains(Abs::ABS_MT_POSITION_X))
}

/// Devices made through uinput, touchrail's own included, live under
/// /sys/devices/virtual/input. Their name and ids can be identical to a real pad's, their
/// sysfs path cannot. Bluetooth pads also sit under /sys/devices/virtual, but in
/// misc/uhid, so they are not caught here.
pub fn is_virtual(event_node: &Path) -> bool {
    let Some(name) = event_node.file_name() else {
        return true;
    };
    std::fs::canonicalize(Path::new("/sys/class/input").join(name))
        .map_or(true, |p| p.starts_with("/sys/devices/virtual/input"))
}

/// USB and Bluetooth pads (and receivers that expose one, like Logitech's) come after the
/// built-in pad, which sits on I2C, SMBus or PS/2.
pub fn is_external(dev: &RawDevice) -> bool {
    let bus = dev.input_id().bus_type();
    bus == BusType::BUS_USB || bus == BusType::BUS_BLUETOOTH
}

/// 12 for /dev/input/event12, so event9 sorts before event12.
fn event_number(path: &Path) -> u32 {
    path.file_name()
        .and_then(|n| n.to_str()?.strip_prefix("event")?.parse().ok())
        .unwrap_or(u32::MAX)
}

/// The touchpad named by `selector` (a /dev/input path, or part of the device name),
/// or the first touchpad found.
pub fn find(selector: Option<&str>) -> io::Result<Option<Pad>> {
    let mut candidates: Vec<(PathBuf, RawDevice)> = match selector {
        Some(path) if path.starts_with('/') => {
            let path = std::fs::canonicalize(path)?;
            vec![(path.clone(), RawDevice::open(&path)?)]
        }
        _ => raw_stream::enumerate().collect(),
    };
    candidates.retain(|(path, dev)| {
        let name_ok = match selector {
            Some(s) if !s.starts_with('/') => dev.name().is_some_and(|n| n.contains(s)),
            _ => true,
        };
        name_ok && is_touchpad(dev) && !is_virtual(path)
    });
    candidates.sort_by_key(|(path, dev)| (is_external(dev), event_number(path)));
    let Some((path, dev)) = candidates.into_iter().next() else {
        return Ok(None);
    };
    let range = |axis: Abs| -> io::Result<(i32, i32)> {
        let info = dev
            .get_absinfo()?
            .find(|(code, _)| *code == axis)
            .map(|(_, info)| info)
            .ok_or_else(|| io::Error::other(format!("touchpad has no {axis:?}")))?;
        Ok((info.minimum(), info.maximum()))
    };
    let (x, y) = (
        range(Abs::ABS_MT_POSITION_X)?,
        range(Abs::ABS_MT_POSITION_Y)?,
    );
    let slots = range(Abs::ABS_MT_SLOT).map_or(1, |(_, max)| max as usize + 1);
    let name = dev.name().unwrap_or("touchpad").to_string();
    Ok(Some(Pad {
        path,
        dev,
        name,
        x,
        y,
        slots,
    }))
}

impl Pad {
    /// A uinput copy of the pad: same name, ids, properties, keys and axis ranges with
    /// their resolution, so compositor per-device settings and libinput quirks apply.
    // shortcut: phys is not copied because evdev 0.13 encodes UI_SET_PHYS with the wrong
    // size (EINVAL); nothing touchrail needs matches on it. Copy it once evdev fixes that.
    pub fn clone_virtual(&self) -> io::Result<VirtualDevice> {
        let dev = &self.dev;
        let mut b = VirtualDevice::builder()?
            .name(&self.name)
            .input_id(dev.input_id())
            .with_properties(dev.properties())?;
        if let Some(keys) = dev.supported_keys() {
            b = b.with_keys(keys)?;
        }
        if let Some(rel) = dev.supported_relative_axes() {
            b = b.with_relative_axes(rel)?;
        }
        if let Some(msc) = dev.misc_properties() {
            b = b.with_msc(msc)?;
        }
        for (code, i) in dev.get_absinfo()? {
            let info = AbsInfo::new(
                i.value(),
                i.minimum(),
                i.maximum(),
                i.fuzz(),
                i.flat(),
                i.resolution(),
            );
            b = b.with_absolute_axis(&UinputAbsSetup::new(code, info))?;
        }
        b.build()
    }

    /// The pad's current state, read from the kernel, and the current slot.
    pub fn read_state(&self) -> io::Result<(State, usize)> {
        let dev = &self.dev;
        let mut state = State {
            slots: vec![Slot::default(); self.slots],
            ..State::default()
        };
        let pressed = dev.get_key_state()?;
        for k in dev.supported_keys().into_iter().flatten() {
            state.keys.insert(k.0, i32::from(pressed.contains(k)));
        }
        let mut cur = 0;
        for (code, info) in dev.get_absinfo()? {
            if code == Abs::ABS_MT_SLOT {
                cur = info.value().max(0) as usize;
            } else if (Abs::ABS_MT_SLOT.0..=0x3e).contains(&code.0) {
                let mut buf = vec![0i32; self.slots + 1];
                buf[0] = i32::from(code.0);
                // SAFETY: EVIOCGMTSLOTS fills at most buf.len() i32 values.
                unsafe { eviocgmtslots(dev.as_raw_fd(), &mut buf) }?;
                for (slot, &v) in state.slots.iter_mut().zip(&buf[1..]) {
                    if code == Abs::ABS_MT_TRACKING_ID {
                        slot.id = (v >= 0).then_some(v);
                    } else {
                        slot.axes.insert(code.0, v);
                    }
                }
            } else {
                state.abs.insert(code.0, info.value());
            }
        }
        Ok((state, cur))
    }

    /// Keys the virtual device can send, as raw codes.
    pub fn key_codes(&self) -> Vec<u16> {
        self.dev
            .supported_keys()
            .into_iter()
            .flatten()
            .map(|k| k.0)
            .collect()
    }
}

/// Keyboards touchrail can read, to ignore rails while typing. They are read, never
/// grabbed. Virtual ones count (keyd, kanata and other remappers type through one),
/// touchrail's own media keys excepted. Keyboards the user cannot open are skipped.
pub fn keyboards() -> Vec<RawDevice> {
    raw_stream::enumerate()
        .map(|(_, dev)| dev)
        .filter(|dev| {
            dev.name() != Some(MEDIA_KEYS_NAME)
                && dev
                    .supported_keys()
                    .is_some_and(|k| k.contains(KeyCode::KEY_A) && k.contains(KeyCode::KEY_SPACE))
        })
        .collect()
}

/// Whether a key is typing, as libinput's disable-while-typing sees it: letters, digits,
/// punctuation, space, enter and the keypad. Modifiers (held for shortcuts with the
/// pad), function, media and navigation keys are not.
pub fn is_typing(code: u16) -> bool {
    let k = KeyCode(code);
    let modifier = [
        KeyCode::KEY_LEFTCTRL,
        KeyCode::KEY_LEFTSHIFT,
        KeyCode::KEY_RIGHTSHIFT,
        KeyCode::KEY_LEFTALT,
    ]
    .contains(&k);
    let main = (KeyCode::KEY_ESC.0..=KeyCode::KEY_SPACE.0).contains(&code);
    let keypad = (KeyCode::KEY_KP7.0..=KeyCode::KEY_KPDOT.0).contains(&code)
        || [
            KeyCode::KEY_KPENTER,
            KeyCode::KEY_KPSLASH,
            KeyCode::KEY_KPEQUAL,
            // The `<>` key of ISO keyboards.
            KeyCode::KEY_102ND,
        ]
        .contains(&k);
    (main || keypad) && !modifier && k != KeyCode::KEY_ESC
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_space_are_typing_modifiers_and_media_keys_are_not() {
        for k in [
            KeyCode::KEY_A,
            KeyCode::KEY_SPACE,
            KeyCode::KEY_ENTER,
            KeyCode::KEY_KP5,
        ] {
            assert!(is_typing(k.0), "{k:?}");
        }
        for k in [
            KeyCode::KEY_LEFTSHIFT,
            KeyCode::KEY_LEFTCTRL,
            KeyCode::KEY_LEFTMETA,
            KeyCode::KEY_RIGHTALT,
            KeyCode::KEY_ESC,
            KeyCode::KEY_F5,
            KeyCode::KEY_VOLUMEUP,
            KeyCode::BTN_LEFT,
        ] {
            assert!(!is_typing(k.0), "{k:?}");
        }
    }
}
