mod action;
mod catalog;
mod config;
mod daemon;
mod device;
mod doctor;
mod exec;
mod gesture;
mod mirror;
mod ui;

use std::fs::File;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "\
touchrail - turn touchpad edges into sliders for volume, brightness or any command

Usage: touchrail [COMMAND] [--config PATH] [--debug]

Commands:
  run           run the daemon (default)
  config        edit the config in a local web page
  doctor        check permissions, touchpad, config and service
  devices       list the touchpads the kernel sees
  check-config  validate the config file and exit

Options:
  --config PATH  config file (default: ~/.config/touchrail/config.toml,
                 created with defaults on first run)
  --debug        print finger positions, zones and steps (for calibration)
  -h, --help     show this help
  -V, --version  show the version

Reload the config of a running daemon with SIGHUP
(systemctl --user reload touchrail).";

#[derive(Clone, Copy, PartialEq)]
enum Cmd {
    Run,
    Config,
    Doctor,
    Devices,
    CheckConfig,
}

struct Args {
    cmd: Cmd,
    debug: bool,
    config: Option<PathBuf>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        cmd: Cmd::Run,
        debug: false,
        config: None,
    };
    let mut it = std::env::args_os().skip(1);
    let mut first = true;
    while let Some(arg) = it.next() {
        match (arg.to_str(), first) {
            (Some("run"), true) => args.cmd = Cmd::Run,
            (Some("config"), true) => args.cmd = Cmd::Config,
            (Some("doctor"), true) => args.cmd = Cmd::Doctor,
            (Some("devices"), true) => args.cmd = Cmd::Devices,
            (Some("check-config"), true) => args.cmd = Cmd::CheckConfig,
            (Some("--debug"), _) => args.debug = true,
            (Some("--config"), _) => {
                args.config = Some(it.next().ok_or("--config needs a path")?.into());
            }
            (Some("-h" | "--help"), _) => {
                println!("{HELP}");
                return Ok(None);
            }
            (Some("-V" | "--version"), _) => {
                println!("touchrail {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            _ => return Err(format!("unknown argument {arg:?}\n\n{HELP}")),
        }
        first = false;
    }
    Ok(Some(args))
}

fn main() -> ExitCode {
    let result = parse_args().and_then(|args| match args {
        Some(args) => dispatch(&args),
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

fn dispatch(args: &Args) -> Result<(), String> {
    let path = match &args.config {
        Some(p) => p.clone(),
        None => config::default_path().map_err(|e| e.to_string())?,
    };
    match args.cmd {
        Cmd::Devices => doctor::devices(),
        Cmd::CheckConfig => doctor::check_config(&path),
        Cmd::Config => ui::run(&path),
        Cmd::Doctor => {
            let running = matches!(lock(), Ok(None));
            doctor::doctor(&path, running)
        }
        Cmd::Run => {
            let cfg = config::load_or_create(&path)?;
            let mut lock = lock()?.ok_or(
                "touchrail is already running (if it is the service: systemctl --user stop touchrail)",
            )?;
            // The pid lets `touchrail config` reload exactly this daemon.
            let _ = lock
                .set_len(0)
                .and_then(|()| write!(lock, "{}", std::process::id()));
            daemon::run(&path, cfg, args.debug)
        }
    }
}

/// Only the private runtime dir: a shared /tmp would let others plant a symlink here.
pub fn lock_path() -> Result<PathBuf, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .ok_or("XDG_RUNTIME_DIR is not set (run touchrail inside your login session)")?;
    Ok(PathBuf::from(dir).join("touchrail.lock"))
}

/// One touchrail per user: two would fight over the grab. `None` if another holds it.
fn lock() -> Result<Option<File>, String> {
    let path = lock_path()?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
    }
}
