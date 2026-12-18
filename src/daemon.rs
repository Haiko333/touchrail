//! The running daemon: wait for the touchpad, grab it, mirror it, run zone commands.

use crate::action::Actions;
use crate::catalog::Desktop;
use crate::config::{self, Config, Edge};
use crate::device::{self, Pad};
use crate::engine::{Engine, Reaction};
use crate::exec::{self, Exec, Plan};
use crate::focus;
use crate::gesture::{self, Effect, Phase, Target};
use crate::live::Live;
use crate::mirror::Fed;
use evdev::EventType;
use evdev::raw_stream::RawDevice;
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
const KEYBOARD_RESCAN: Duration = Duration::from_secs(10);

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
    pub desktop: Desktop,
}

impl Setup {
    pub fn new(cfg: Config) -> Setup {
        let env = exec::detect();
        let plan = Plan::new(&cfg, &env);
        if cfg.zones.iter().any(|z| z.app.is_some()) && !focus::knows_focus(env.desktop) {
            eprintln!(
                "touchrail: rails with `app` only work on Hyprland, Sway and niri: here they never apply"
            );
        }
        if cfg.pause_in_fullscreen && !focus::knows_fullscreen(env.desktop) {
            eprintln!(
                "touchrail: pause_in_fullscreen only works on Hyprland and Sway: here rails stay on"
            );
        }
        for (what, e) in plan.describe(&cfg) {
            if let Exec::Unavailable(why) = e {
                eprintln!("touchrail: {what} is unavailable: {why}");
            }
        }
        Setup {
            cfg,
            plan,
            desktop: env.desktop,
        }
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
    let mut live = Live::bind();
    loop {
        let result = match device::find(setup.cfg.device.as_deref()) {
            Ok(Some(pad)) => serve(
                pad,
                path,
                &mut setup,
                &signals,
                &mut actions,
                &mut live,
                debug,
            ),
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
    /// Read, never grabbed, to ignore rails while typing.
    keyboards: Vec<RawDevice>,
    /// How many keyboards were found; fewer now means one went away (asleep, unplugged).
    keyboards_found: usize,
    keyboards_scanned: Instant,
    virt: VirtualDevice,
    engine: Engine,
    start: SystemTime,
    debug: bool,
}

fn serve(
    mut pad: Pad,
    path: &Path,
    setup: &mut Setup,
    signals: &SignalFd,
    actions: &mut Actions,
    live: &mut Live,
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
        engine: Engine::new(&setup.cfg, pad.slots, pad.key_codes(), pad.x, pad.y),
        keyboards: Vec::new(),
        keyboards_found: 0,
        keyboards_scanned: Instant::now(),
        pad,
        virt,
        start: SystemTime::now(),
        debug,
    };
    s.open_keyboards(&setup.cfg);
    if let Err(Some(e)) = s.resync() {
        return Err(s.fail(&name, e));
    }

    loop {
        actions.pump(&setup.plan);
        // A still finger sends no events: wake up for the gesture's next timeout.
        let next = [s.engine.gesture.deadline(), live.deadline()]
            .into_iter()
            .flatten()
            .min();
        let timeout = match next {
            Some(at) => {
                let left = at.saturating_sub(s.now());
                PollTimeout::try_from(Duration::from_millis(left)).unwrap_or(PollTimeout::MAX)
            }
            None => PollTimeout::NONE,
        };
        let (sig_ready, pad_ready, keys_ready, live_ready) = {
            let mut fds = vec![
                PollFd::new(signals.as_fd(), PollFlags::POLLIN),
                PollFd::new(s.pad.dev.as_fd(), PollFlags::POLLIN),
            ];
            let live_at = live.fd().map(|fd| {
                fds.push(PollFd::new(fd, PollFlags::POLLIN));
                fds.len() - 1
            });
            let keys_from = fds.len();
            fds.extend(
                s.keyboards
                    .iter()
                    .map(|k| PollFd::new(k.as_fd(), PollFlags::POLLIN)),
            );
            match poll(&mut fds, timeout) {
                Ok(_) | Err(Errno::EINTR) => {}
                Err(e) => return Err(format!("poll: {e}")),
            }
            let ready = |fd: &PollFd| fd.revents().is_some_and(|r| !r.is_empty());
            let keys: Vec<bool> = fds[keys_from..].iter().map(ready).collect();
            let live_ready = live_at.is_some_and(|i| ready(&fds[i]));
            (ready(&fds[0]), ready(&fds[1]), keys, live_ready)
        };
        s.read_keyboards(&keys_ready);
        s.rescan_keyboards();
        if live_ready {
            live.accept();
        }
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
                        // Also picks up keyboards plugged in since.
                        s.open_keyboards(&setup.cfg);
                        let evs = s.engine.reconfigure(&setup.cfg);
                        s.emit(&evs).map_err(|e| s.fail(&name, e))?;
                    }
                }
            }
        }
        if !pad_ready {
            let now = s.now();
            if s.engine.gesture.deadline().is_some_and(|at| now >= at) {
                let r = s.engine.tick(now);
                if let Err(Some(e)) = s.apply(setup, actions, r, now) {
                    return Err(s.fail(&name, e));
                }
            }
            live.publish(&s.engine, now);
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
            let step = match s.engine.feed(ev) {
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
        live.publish(&s.engine, s.now());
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
        let state = self.pad.read_state()?;
        let evs = self.engine.pass_through(Some(state));
        Ok(self.emit(&evs)?)
    }

    /// Milliseconds since the session started, on the clock the events use.
    fn now(&self) -> u64 {
        self.ms(SystemTime::now())
    }

    fn ms(&self, at: SystemTime) -> u64 {
        at.duration_since(self.start)
            .unwrap_or_default()
            .as_millis() as u64
    }

    /// The keyboards to watch, when the config ignores rails while typing.
    // shortcut: a keyboard plugged in for the first time counts from the next reload or
    // reconnection; watch udev for new devices if that turns out to matter.
    fn open_keyboards(&mut self, cfg: &Config) {
        self.keyboards = if cfg.ignore_after_typing_ms == 0 {
            Vec::new()
        } else {
            device::keyboards()
        };
        if cfg.ignore_after_typing_ms > 0 && self.keyboards.is_empty() {
            eprintln!(
                "touchrail: no keyboard is readable, so rails also take fingers while typing \
                 (see `touchrail doctor`)"
            );
        }
        self.keyboards_found = self.keyboards.len();
        self.keyboards_scanned = Instant::now();
    }

    /// A keyboard that went away (Bluetooth asleep, dock unplugged) comes back on a new
    /// device node: look again, at most every KEYBOARD_RESCAN, until all are back.
    fn rescan_keyboards(&mut self) {
        if self.keyboards.len() < self.keyboards_found
            && self.keyboards_scanned.elapsed() >= KEYBOARD_RESCAN
        {
            self.keyboards = device::keyboards();
            self.keyboards_scanned = Instant::now();
        }
    }

    /// Note the keys typed on the keyboards that have events; drop the ones unplugged.
    fn read_keyboards(&mut self, ready: &[bool]) {
        let mut gone = Vec::new();
        for (i, kb) in self.keyboards.iter_mut().enumerate() {
            if !ready.get(i).copied().unwrap_or(false) {
                continue;
            }
            let events = match kb.fetch_events() {
                Ok(events) => events,
                Err(e) if e.raw_os_error() == Some(Errno::ENODEV as i32) => {
                    gone.push(i);
                    continue;
                }
                // Anything else is passing: read it again next time.
                Err(_) => continue,
            };
            let typed = events
                .filter(|ev| {
                    ev.event_type() == EventType::KEY
                        && ev.value() != 0
                        && device::is_typing(ev.code())
                })
                .last();
            if let Some(ev) = typed {
                let at = ev
                    .timestamp()
                    .duration_since(self.start)
                    .unwrap_or_default();
                self.engine.typed(at.as_millis() as u64);
            }
        }
        for i in gone.into_iter().rev() {
            self.keyboards.remove(i);
        }
    }

    fn frame(&mut self, setup: &Setup, actions: &mut Actions, at: SystemTime) -> Step {
        // Event time, not processing time: frames read in one batch keep their spacing.
        let now = self.ms(at);
        let before = self.engine.gesture.phase();
        let desktop = setup.desktop;
        let r = self.engine.frame(now, || focus::focused(desktop));
        self.apply(setup, actions, r, now)?;
        if self.debug {
            let touches = self.engine.touches();
            if !touches.is_empty() || before != self.engine.gesture.phase() {
                eprintln!("{}", frame_line(&self.engine, &setup.cfg, now, &touches));
            }
        }
        Ok(())
    }

    /// Run a gesture's effects, then bring the virtual pad up to date.
    fn apply(&mut self, setup: &Setup, actions: &mut Actions, r: Reaction, now: u64) -> Step {
        let plan = &setup.plan;
        for effect in r.effects {
            if self.debug {
                eprintln!("[{now:>7}ms] {}", effect_line(&setup.cfg, plan, effect));
            }
            match effect {
                Effect::Step { zone, up } => actions.step(zone, up),
                other => {
                    if let Some(exec) = once_exec(plan, other) {
                        actions.run(exec);
                    }
                }
            }
        }
        for evs in &r.frames {
            self.emit(evs)?;
        }
        actions.pump(plan);
        Ok(())
    }

    /// Lift every virtual finger before the virtual device goes away.
    fn shutdown(&mut self) {
        let evs = self.engine.mirror.release();
        // Best effort: the virtual pad may be what failed, and it goes away right after.
        let _ = self.emit(&evs);
        let _ = self.pad.dev.ungrab();
    }
}

/// One `--debug` line: each finger, its zone and the gesture's phase.
pub fn frame_line(engine: &Engine, cfg: &Config, now: u64, touches: &[gesture::Touch]) -> String {
    let mut line = format!("[{now:>7}ms]");
    for t in touches {
        let zone = engine
            .gesture
            .zone_at(t.x, t.y)
            .map_or("-", |i| edge_name(cfg.zones[i].edge));
        let palm = if t.palm { " palm" } else { "" };
        line += &format!(
            " slot{} x={:5.1}% y={:5.1}% zone={zone}{palm} |",
            t.slot, t.x, t.y
        );
    }
    line += match engine.gesture.phase() {
        Phase::Idle => " idle",
        Phase::Pending {
            target: Target::Corner(_),
            ..
        } => " corner (hidden)",
        Phase::Pending { .. } => " pending (hidden)",
        Phase::Active { .. } => " active (hidden)",
        Phase::Spent { .. } => " done (hidden)",
        Phase::TapWait { .. } => " corner tapped, waiting for a second tap",
        Phase::Passthrough => " passthrough",
    };
    line
}

/// What a one-off effect (tap, hold, inward swipe, corner) runs. Steps are queued
/// instead, and replayed taps are already in the reaction's frames.
fn once_exec(plan: &Plan, effect: Effect) -> Option<&Exec> {
    match effect {
        Effect::Step { .. } | Effect::Tap { .. } => None,
        Effect::ZoneTap { zone } => plan.zones[zone].tap.as_ref(),
        Effect::Hold { zone } => plan.zones[zone].hold.as_ref(),
        Effect::SwipeIn { zone } => plan.zones[zone].swipe_in.as_ref(),
        Effect::CornerTap { corner } => plan.corners.get(corner)?.tap.as_ref(),
        Effect::CornerHold { corner } => plan.corners.get(corner)?.hold.as_ref(),
        Effect::CornerDoubleTap { corner } => plan.corners.get(corner)?.double_tap.as_ref(),
    }
}

/// One `--debug` line for an effect, with what it runs here.
pub fn effect_line(cfg: &Config, plan: &Plan, effect: Effect) -> String {
    let edge = |zone: usize| edge_name(cfg.zones[zone].edge);
    let what = match effect {
        Effect::Step { zone, up } => {
            let dir = if up { "up" } else { "down" };
            return format!("step {dir} on {}", edge(zone));
        }
        Effect::Tap { slot } => return format!("tap replayed to the desktop (slot {slot})"),
        Effect::ZoneTap { zone } => format!("tap on {}", edge(zone)),
        Effect::Hold { zone } => format!("hold on {}", edge(zone)),
        Effect::SwipeIn { zone } => format!("swipe in from {}", edge(zone)),
        Effect::CornerTap { .. } => "corner tap".into(),
        Effect::CornerHold { .. } => "corner hold".into(),
        Effect::CornerDoubleTap { .. } => "corner double tap".into(),
    };
    let runs = once_exec(plan, effect).map_or("nothing".into(), Exec::describe);
    format!("{what}: {runs}")
}

pub fn edge_name(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => "left",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Bottom => "bottom",
    }
}
