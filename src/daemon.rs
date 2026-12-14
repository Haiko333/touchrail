//! The running daemon: wait for the touchpad, grab it, mirror it, run zone commands.

use crate::action::Actions;
use crate::config::{self, Config, Edge};
use crate::device::{self, Pad};
use crate::exec::{self, Exec, Plan};
use crate::gesture::{self, Effect, Gesture, Output, Phase, Target};
use crate::mirror::{Fed, Mirror};
use evdev::KeyCode;
use evdev::uinput::VirtualDevice;
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SigSet, Signal};
use nix::sys::signalfd::{SfdFlags, SignalFd};
use std::io;
use std::os::fd::AsFd;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const RETRY_MIN: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);

enum Exit {
    /// SIGTERM or SIGINT: quit.
    Quit,
    /// The touchpad went away.
    Gone,
    /// The config now names another touchpad.
    Reconnect,
}

/// What arrived on the signal fd. SIGCHLD only wakes the loop to reap commands.
#[derive(Default)]
struct Signals {
    quit: bool,
    reload: bool,
}

fn drain(fd: &SignalFd) -> Signals {
    let mut s = Signals::default();
    while let Ok(Some(info)) = fd.read_signal() {
        match Signal::try_from(info.ssi_signo as i32) {
            Ok(Signal::SIGTERM | Signal::SIGINT) => s.quit = true,
            Ok(Signal::SIGHUP) => s.reload = true,
            _ => {}
        }
    }
    s
}

#[derive(PartialEq)]
enum Reload {
    Failed,
    Done,
    DeviceChanged,
}

/// The config and what it does on this machine. Both change together on reload, when
/// the compositor's binds and installed tools are looked at again.
pub struct Setup {
    pub cfg: Config,
    pub plan: Plan,
}

impl Setup {
    pub fn new(cfg: Config) -> Setup {
        let plan = Plan::new(&cfg, &exec::detect());
        for (what, e) in plan.describe(&cfg) {
            if let Exec::Unavailable(why) = e {
                eprintln!("touchrail: {what} is unavailable: {why}");
            }
        }
        Setup { cfg, plan }
    }
}

/// Re-read the config on SIGHUP. A broken file keeps the running config.
fn reload(path: &Path, setup: &mut Setup, actions: &mut Actions) -> Reload {
    match config::load(path) {
        Ok(new) => {
            let device_changed = new.device != setup.cfg.device;
            *setup = Setup::new(new);
            actions.clear();
            actions.prepare(&setup.plan);
            eprintln!("touchrail: reloaded {}", path.display());
            if device_changed {
                Reload::DeviceChanged
            } else {
                Reload::Done
            }
        }
        Err(e) => {
            eprintln!("touchrail: reload failed, keeping the previous config: {e}");
            Reload::Failed
        }
    }
}

pub fn run(path: &Path, cfg: Config, debug: bool) -> Result<(), String> {
    let mut mask = SigSet::empty();
    for sig in [
        Signal::SIGTERM,
        Signal::SIGINT,
        Signal::SIGHUP,
        Signal::SIGCHLD,
    ] {
        mask.add(sig);
    }
    mask.thread_block().map_err(|e| format!("signals: {e}"))?;
    let signals = SignalFd::with_flags(&mask, SfdFlags::SFD_NONBLOCK | SfdFlags::SFD_CLOEXEC)
        .map_err(|e| format!("signalfd: {e}"))?;

    let mut setup = Setup::new(cfg);
    let mut actions = Actions::default();
    actions.prepare(&setup.plan);
    let mut retry = RETRY_MIN;
    let mut last_error = String::new();
    loop {
        let result = match device::find(setup.cfg.device.as_deref()) {
            Ok(Some(pad)) => serve(pad, path, &mut setup, &signals, &mut actions, debug),
            Ok(None) => Err("no touchpad found (try `touchrail doctor`)".into()),
            Err(e) => Err(format!("cannot open the touchpad: {e}")),
        };
        match result {
            Ok(Exit::Quit) => return Ok(()),
            Ok(Exit::Reconnect) => {
                retry = RETRY_MIN;
                continue;
            }
            Ok(Exit::Gone) => {
                eprintln!("touchrail: touchpad disconnected, waiting for it");
                retry = RETRY_MIN;
                last_error.clear();
            }
            Err(e) => {
                if e != last_error {
                    eprintln!("touchrail: {e}, retrying");
                    last_error = e;
                }
            }
        }
        // Wait before looking for the touchpad again, still answering signals.
        let deadline = Instant::now() + retry;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let mut fds = [PollFd::new(signals.as_fd(), PollFlags::POLLIN)];
            let timeout = PollTimeout::try_from(left).unwrap_or(PollTimeout::MAX);
            match poll(&mut fds, timeout) {
                Ok(0) => break,
                Ok(_) | Err(Errno::EINTR) => {}
                Err(e) => return Err(format!("poll: {e}")),
            }
            let sig = drain(&signals);
            actions.pump(&setup.plan);
            if sig.quit {
                return Ok(());
            }
            if sig.reload {
                reload(path, &mut setup, &mut actions);
                break;
            }
        }
        retry = (retry * 2).min(RETRY_MAX);
    }
}

struct Session {
    pad: Pad,
    virt: VirtualDevice,
    mirror: Mirror,
    gesture: Gesture,
    start: SystemTime,
    debug: bool,
}

fn serve(
    mut pad: Pad,
    path: &Path,
    setup: &mut Setup,
    signals: &SignalFd,
    actions: &mut Actions,
    debug: bool,
) -> Result<Exit, String> {
    let name = format!("{} ({})", pad.name, pad.path.display());
    pad.dev
        .grab()
        .map_err(|e| format!("cannot grab {name}: {e} (is another program grabbing it?)"))?;
    let mut virt = pad.clone_virtual().map_err(|e| {
        format!("cannot create the virtual touchpad (is /dev/uinput writable?): {e}")
    })?;
    let syspath = virt.get_syspath().map(|p| p.display().to_string());
    eprintln!(
        "touchrail: using {name}, mirrored on {}",
        syspath.as_deref().unwrap_or("?")
    );
    let mut s = Session {
        mirror: Mirror::new(pad.slots, pad.key_codes()),
        gesture: Gesture::new(&setup.cfg),
        pad,
        virt,
        start: SystemTime::now(),
        debug,
    };
    if let Err(Some(e)) = s.resync() {
        return Err(s.fail(&name, e));
    }

    loop {
        actions.pump(&setup.plan);
        // A still finger sends no events: wake up for the gesture's next timeout.
        let timeout = match s.gesture.deadline() {
            Some(at) => {
                let left = at.saturating_sub(s.now());
                PollTimeout::try_from(Duration::from_millis(left)).unwrap_or(PollTimeout::MAX)
            }
            None => PollTimeout::NONE,
        };
        let (sig_ready, pad_ready) = {
            let mut fds = [
                PollFd::new(signals.as_fd(), PollFlags::POLLIN),
                PollFd::new(s.pad.dev.as_fd(), PollFlags::POLLIN),
            ];
            match poll(&mut fds, timeout) {
                Ok(_) | Err(Errno::EINTR) => {}
                Err(e) => return Err(format!("poll: {e}")),
            }
            let ready = |fd: &PollFd| fd.revents().is_some_and(|r| !r.is_empty());
            (ready(&fds[0]), ready(&fds[1]))
        };
        if sig_ready {
            let sig = drain(signals);
            if sig.quit {
                s.shutdown();
                return Ok(Exit::Quit);
            }
            if sig.reload {
                match reload(path, setup, actions) {
                    Reload::Failed => {}
                    Reload::DeviceChanged => {
                        s.shutdown();
                        return Ok(Exit::Reconnect);
                    }
                    Reload::Done => {
                        // Zone indexes may have changed: no gesture survives a reload.
                        s.gesture = Gesture::new(&setup.cfg);
                        s.gesture.pass_through();
                        let evs = s.mirror.frame(None, None);
                        s.emit(&evs).map_err(|e| s.fail(&name, e))?;
                    }
                }
            }
        }
        if !pad_ready {
            let now = s.now();
            if s.gesture.deadline().is_some_and(|at| now >= at) {
                let out = s.gesture.tick(now);
                if let Err(Some(e)) = s.apply(setup, actions, out, now) {
                    return Err(s.fail(&name, e));
                }
            }
            continue;
        }
        let fetched = s.pad.dev.fetch_events().map(|evs| evs.collect::<Vec<_>>());
        let events = match fetched {
            Ok(evs) => evs,
            Err(e) if e.raw_os_error() == Some(Errno::ENODEV as i32) => {
                s.shutdown();
                return Ok(Exit::Gone);
            }
            Err(e) => {
                s.shutdown();
                return Err(format!("reading {name}: {e}"));
            }
        };
        for ev in events {
            let step = match s.mirror.feed(ev) {
                Fed::Partial => Ok(()),
                Fed::Frame => s.frame(setup, actions, ev.timestamp()),
                // The rest of this batch is older than the state just read: drop it.
                Fed::Resync => s.resync().and(Err(None)),
            };
            match step {
                Ok(()) => {}
                Err(None) => break,
                Err(Some(e)) => return Err(s.fail(&name, e)),
            }
        }
    }
}

/// `Err(None)`: stop reading the current batch. `Err(Some(e))`: give the touchpad up.
type Step = Result<(), Option<io::Error>>;

impl Session {
    fn emit(&mut self, events: &[evdev::InputEvent]) -> io::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        self.virt.emit(events)
    }

    /// Release the touchpad after an I/O error, so it is never left grabbed and dead; the
    /// main loop then looks for it again.
    fn fail(&mut self, name: &str, e: io::Error) -> String {
        self.shutdown();
        format!("{name}: {e}")
    }

    /// Take the pad's state from the kernel and give every finger on it to the desktop.
    fn resync(&mut self) -> Step {
        let (state, cur) = self.pad.read_state()?;
        self.mirror.resync(state, cur);
        self.gesture.pass_through();
        let evs = self.mirror.frame(None, None);
        Ok(self.emit(&evs)?)
    }

    /// Milliseconds since the session started, on the clock the events use.
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(self.start)
            .unwrap_or_default()
            .as_millis() as u64
    }

    fn frame(&mut self, setup: &Setup, actions: &mut Actions, at: SystemTime) -> Step {
        let real = self.mirror.real();
        let touches = gesture::touches(real, self.pad.x, self.pad.y);
        let button = [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE]
            .iter()
            .any(|k| real.keys.get(&k.0) == Some(&1));
        // Event time, not processing time: frames read in one batch keep their spacing.
        let now = at
            .duration_since(self.start)
            .unwrap_or_default()
            .as_millis() as u64;
        let before = self.gesture.phase();
        let out = self.gesture.frame(&touches, button, now);
        self.apply(setup, actions, out, now)?;
        if self.debug && (!touches.is_empty() || before != self.gesture.phase()) {
            self.print_frame(&setup.cfg, now, &touches);
        }
        Ok(())
    }

    /// Run a gesture's effects, then bring the virtual pad up to date.
    fn apply(&mut self, setup: &Setup, actions: &mut Actions, out: Output, now: u64) -> Step {
        let plan = &setup.plan;
        for effect in out.effects {
            let once = match effect {
                Effect::Step { zone, up } => {
                    if self.debug {
                        let dir = if up { "up" } else { "down" };
                        let edge = edge_name(setup.cfg.zones[zone].edge);
                        eprintln!("[{now:>7}ms] step {dir} on {edge}");
                    }
                    actions.step(zone, up);
                    continue;
                }
                Effect::Tap { slot } => {
                    let evs = self.mirror.frame(None, Some(slot));
                    self.emit(&evs)?;
                    continue;
                }
                Effect::ZoneTap { zone } => ("tap", plan.zones[zone].tap.as_ref()),
                Effect::Hold { zone } => ("hold", plan.zones[zone].hold.as_ref()),
                Effect::SwipeIn { zone } => ("swipe in", plan.zones[zone].swipe_in.as_ref()),
                Effect::CornerTap { corner } => (
                    "corner tap",
                    plan.corners.get(corner).and_then(|c| c.tap.as_ref()),
                ),
                Effect::CornerHold { corner } => (
                    "corner hold",
                    plan.corners.get(corner).and_then(|c| c.hold.as_ref()),
                ),
            };
            if let (what, Some(exec)) = once {
                if self.debug {
                    eprintln!("[{now:>7}ms] {what}: {}", exec.describe());
                }
                actions.run(exec);
            }
        }
        let evs = self.mirror.frame(out.hidden, None);
        self.emit(&evs)?;
        actions.pump(plan);
        Ok(())
    }

    fn print_frame(&self, cfg: &Config, now: u64, touches: &[gesture::Touch]) {
        let mut line = format!("[{now:>7}ms]");
        for t in touches {
            let zone = self
                .gesture
                .zone_at(t.x, t.y)
                .map_or("-", |i| edge_name(cfg.zones[i].edge));
            let palm = if t.palm { " palm" } else { "" };
            line += &format!(
                " slot{} x={:5.1}% y={:5.1}% zone={zone}{palm} |",
                t.slot, t.x, t.y
            );
        }
        line += match self.gesture.phase() {
            Phase::Idle => " idle",
            Phase::Pending {
                target: Target::Corner(_),
                ..
            } => " corner (hidden)",
            Phase::Pending { .. } => " pending (hidden)",
            Phase::Active { .. } => " active (hidden)",
            Phase::Spent { .. } => " done (hidden)",
            Phase::Passthrough => " passthrough",
        };
        eprintln!("{line}");
    }

    /// Lift every virtual finger before the virtual device goes away.
    fn shutdown(&mut self) {
        let evs = self.mirror.release();
        // Best effort: the virtual pad may be what failed, and it goes away right after.
        let _ = self.emit(&evs);
        let _ = self.pad.dev.ungrab();
    }
}

pub fn edge_name(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => "left",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Bottom => "bottom",
    }
}
