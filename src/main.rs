mod action;
mod config;
mod device;
mod gesture;
mod mirror;

use action::Actions;
use config::{Config, Edge};
use device::Pad;
use evdev::KeyCode;
use evdev::uinput::VirtualDevice;
use gesture::{Effect, Gesture, Phase};
use mirror::{Fed, Mirror};
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SigSet, Signal};
use nix::sys::signalfd::{SfdFlags, SignalFd};
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const HELP: &str = "\
touchrail - turn touchpad edges into sliders for volume, brightness or any command

Usage: touchrail [--debug] [--config PATH]

  --debug        print finger positions, zones and steps (for calibration)
  --config PATH  config file (default: ~/.config/touchrail/config.toml,
                 created with defaults on first run)
  -h, --help     show this help
  -V, --version  show the version";

const RETRY_MIN: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);

struct Args {
    debug: bool,
    config: Option<PathBuf>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        debug: false,
        config: None,
    };
    let mut it = std::env::args_os().skip(1);
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--debug") => args.debug = true,
            Some("--config") => {
                args.config = Some(it.next().ok_or("--config needs a path")?.into());
            }
            Some("-h" | "--help") => {
                println!("{HELP}");
                return Ok(None);
            }
            Some("-V" | "--version") => {
                println!("touchrail {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            _ => return Err(format!("unknown argument {arg:?}\n\n{HELP}")),
        }
    }
    Ok(Some(args))
}

fn main() -> ExitCode {
    let result = parse_args().and_then(|args| match args {
        Some(args) => run(&args),
        None => Ok(()),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("touchrail: {e}");
            ExitCode::FAILURE
        }
    }
}

/// One touchrail per user: two would fight over the grab.
fn lock() -> Result<File, String> {
    // Only the private runtime dir: a shared /tmp would let others plant a symlink here.
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .ok_or("XDG_RUNTIME_DIR is not set (run touchrail inside your login session)")?;
    let path = PathBuf::from(dir).join("touchrail.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.try_lock().map_err(|_| {
        "touchrail is already running (if it is the service: systemctl --user stop touchrail)"
            .to_string()
    })?;
    Ok(file)
}

enum Exit {
    Signal,
    Gone,
}

fn run(args: &Args) -> Result<(), String> {
    let path = match &args.config {
        Some(p) => p.clone(),
        None => config::default_path().map_err(|e| e.to_string())?,
    };
    let cfg = config::load_or_create(&path)?;
    let _lock = lock()?;

    let mut mask = SigSet::empty();
    mask.add(Signal::SIGTERM);
    mask.add(Signal::SIGINT);
    mask.thread_block().map_err(|e| format!("signals: {e}"))?;
    let signals = SignalFd::with_flags(&mask, SfdFlags::SFD_NONBLOCK | SfdFlags::SFD_CLOEXEC)
        .map_err(|e| format!("signalfd: {e}"))?;

    let mut actions = Actions::default();
    let mut retry = RETRY_MIN;
    let mut last_error = String::new();
    loop {
        let result = match device::find(cfg.device.as_deref()) {
            Ok(Some(pad)) => serve(pad, &cfg, &signals, &mut actions, args.debug),
            Ok(None) => Err("no touchpad found (see the README, Troubleshooting)".into()),
            Err(e) => Err(format!("cannot open the touchpad: {e}")),
        };
        match result {
            Ok(Exit::Signal) => return Ok(()),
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
        if wait_signal(&signals, retry)? {
            return Ok(());
        }
        retry = (retry * 2).min(RETRY_MAX);
    }
}

/// Sleep for `timeout`, or less if a signal arrives. Returns whether one did.
fn wait_signal(signals: &SignalFd, timeout: Duration) -> Result<bool, String> {
    let mut fds = [PollFd::new(signals.as_fd(), PollFlags::POLLIN)];
    let timeout = PollTimeout::try_from(timeout).unwrap_or(PollTimeout::MAX);
    match poll(&mut fds, timeout) {
        Ok(n) => Ok(n > 0),
        Err(Errno::EINTR) => Ok(false),
        Err(e) => Err(format!("poll: {e}")),
    }
}

struct Session<'a> {
    pad: Pad,
    virt: VirtualDevice,
    mirror: Mirror,
    gesture: Gesture,
    cfg: &'a Config,
    start: Instant,
    debug: bool,
}

fn serve(
    mut pad: Pad,
    cfg: &Config,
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
        gesture: Gesture::new(cfg),
        pad,
        virt,
        cfg,
        start: Instant::now(),
        debug,
    };
    s.resync().map_err(|e| format!("cannot read {name}: {e}"))?;

    loop {
        actions.reap();
        let timeout = if actions.busy() {
            PollTimeout::from(200u16)
        } else {
            PollTimeout::NONE
        };
        let (sig, pad_ready) = {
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
        if sig {
            s.shutdown();
            return Ok(Exit::Signal);
        }
        if !pad_ready {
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
            match s.mirror.feed(ev) {
                Fed::Partial => {}
                Fed::Frame => s.frame(actions),
                Fed::Resync => {
                    if let Err(e) = s.resync() {
                        eprintln!("touchrail: resync failed: {e}");
                    }
                }
            }
        }
    }
}

impl Session<'_> {
    fn emit(&mut self, events: &[evdev::InputEvent]) {
        if events.is_empty() {
            return;
        }
        if let Err(e) = self.virt.emit(events) {
            eprintln!("touchrail: writing to the virtual touchpad: {e}");
        }
    }

    /// Take the pad's state from the kernel and give every finger on it to the desktop.
    fn resync(&mut self) -> std::io::Result<()> {
        let (state, cur) = self.pad.read_state()?;
        self.mirror.resync(state, cur);
        self.gesture.pass_through();
        let evs = self.mirror.frame(None, None);
        self.emit(&evs);
        Ok(())
    }

    fn frame(&mut self, actions: &mut Actions) {
        let real = self.mirror.real();
        let touches = gesture::touches(real, self.pad.x, self.pad.y);
        let button = [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE]
            .iter()
            .any(|k| real.keys.get(&k.0) == Some(&1));
        let now = self.start.elapsed().as_millis() as u64;
        let before = self.gesture.phase();
        let out = self.gesture.frame(&touches, button, now);

        for effect in &out.effects {
            match *effect {
                Effect::Step { zone, up } => {
                    let z = &self.cfg.zones[zone];
                    let cmd = if up { &z.cmd_up } else { &z.cmd_down };
                    if self.debug {
                        let dir = if up { "up" } else { "down" };
                        eprintln!("[{now:>7}ms] step {dir} on {}: {cmd}", edge_name(z.edge));
                    }
                    actions.run(cmd);
                }
                Effect::ZoneTap { zone } => {
                    if let Some(cmd) = &self.cfg.zones[zone].cmd_tap {
                        actions.run(cmd);
                    }
                }
                Effect::Tap { slot } => {
                    let evs = self.mirror.frame(None, Some(slot));
                    self.emit(&evs);
                }
            }
        }
        let evs = self.mirror.frame(out.hidden, None);
        self.emit(&evs);

        if self.debug && (!touches.is_empty() || before != self.gesture.phase()) {
            self.print_frame(now, &touches);
        }
    }

    fn print_frame(&self, now: u64, touches: &[gesture::Touch]) {
        let mut line = format!("[{now:>7}ms]");
        for t in touches {
            let zone = self
                .gesture
                .zone_at(t.x, t.y)
                .map_or("-", |i| edge_name(self.cfg.zones[i].edge));
            let palm = if t.palm { " palm" } else { "" };
            line += &format!(
                " slot{} x={:5.1}% y={:5.1}% zone={zone}{palm} |",
                t.slot, t.x, t.y
            );
        }
        line += match self.gesture.phase() {
            Phase::Idle => " idle",
            Phase::Pending { .. } => " pending (hidden)",
            Phase::Active { .. } => " active (hidden)",
            Phase::Passthrough => " passthrough",
        };
        eprintln!("{line}");
    }

    /// Lift every virtual finger before the virtual device goes away.
    fn shutdown(&mut self) {
        let evs = self.mirror.release();
        self.emit(&evs);
        let _ = self.pad.dev.ungrab();
    }
}

fn edge_name(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => "left",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Bottom => "bottom",
    }
}
