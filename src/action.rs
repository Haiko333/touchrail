//! Running what gestures trigger: key presses and shell commands.
//!
//! Each zone runs one command at a time, so `+` and `-` can never finish out of order.
//! Steps that arrive meanwhile are queued as a net count. A command that reads
//! `$TOUCHRAIL_STEPS` gets the whole queue in one run; any other runs once per step.
//! Keys are pressed at once, once per step.

use crate::exec::{Exec, Keyboard, Plan};
use nix::sys::signal::{SigSet, SigmaskHow, sigprocmask};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Running {
    child: Child,
    cmd: String,
    since: Instant,
}

pub const STEPS_VAR: &str = "TOUCHRAIL_STEPS";
/// A zone command still running after this is killed, so a hung command cannot block its
/// zone forever.
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Queue {
    /// Steps waiting to run: positive for cmd_up, negative for cmd_down.
    pending: i32,
    running: Option<Running>,
}

#[derive(Default)]
pub struct Actions {
    zones: Vec<Queue>,
    others: Vec<Running>,
    keyboard: Option<Keyboard>,
}

/// Steps to run now (signed) and steps left in the queue.
fn take(pending: i32, coalesce: bool) -> (i32, i32) {
    if coalesce {
        (pending, 0)
    } else {
        (pending.signum(), pending - pending.signum())
    }
}

/// A command for a child process that starts with no blocked signals. The daemon blocks
/// SIGTERM and friends to read them from a signalfd; children must not inherit that, or
/// stopping the service would wait for them to time out.
pub fn command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null());
    // SAFETY: sigprocmask is async-signal-safe, as required between fork and exec.
    unsafe {
        command.pre_exec(|| {
            sigprocmask(SigmaskHow::SIG_SETMASK, Some(&SigSet::empty()), None)?;
            Ok(())
        });
    }
    command
}

fn spawn(cmd: &str, steps: i32) -> Option<Running> {
    let child = command("sh")
        .arg("-c")
        .arg(cmd)
        .env(STEPS_VAR, steps.abs().to_string())
        .spawn();
    match child {
        Ok(child) => Some(Running {
            child,
            cmd: cmd.to_string(),
            since: Instant::now(),
        }),
        Err(e) => {
            eprintln!("touchrail: cannot run `{cmd}`: {e}");
            None
        }
    }
}

/// Whether the command has finished (or was killed for running too long), logging failures.
fn done(Running { child, cmd, since }: &mut Running) -> bool {
    match child.try_wait() {
        Ok(None) if since.elapsed() < TIMEOUT => false,
        Ok(None) => {
            eprintln!("touchrail: `{cmd}` still running after {TIMEOUT:?}, killing it");
            let _ = child.kill();
            let _ = child.wait();
            true
        }
        Ok(Some(status)) => {
            if !status.success() {
                eprintln!("touchrail: `{cmd}` failed ({status})");
            }
            true
        }
        Err(e) => {
            eprintln!("touchrail: `{cmd}`: {e}");
            true
        }
    }
}

impl Actions {
    /// Queue one step of `zone`; [`Actions::pump`] starts it.
    pub fn step(&mut self, zone: usize, up: bool) {
        if self.zones.len() <= zone {
            self.zones.resize_with(zone + 1, Queue::default);
        }
        self.zones[zone].pending += if up { 1 } else { -1 };
    }

    /// Create the virtual keyboard if the plan presses keys. It is made ahead of time: the
    /// desktop needs a moment to pick up a new device, and a key sent before that is lost.
    pub fn prepare(&mut self, plan: &Plan) {
        if plan.has_actions && self.keyboard.is_none() {
            match Keyboard::new() {
                Ok(k) => self.keyboard = Some(k),
                Err(e) => eprintln!("touchrail: cannot create the virtual keyboard: {e}"),
            }
        }
    }

    fn press(&mut self, keys: &[evdev::KeyCode], times: u32) {
        let result = match &mut self.keyboard {
            Some(k) => k.press(keys, times),
            None => Err(std::io::Error::other("no virtual keyboard")),
        };
        if let Err(e) = result {
            eprintln!(
                "touchrail: cannot press {}: {e}",
                crate::exec::keys_name(keys)
            );
        }
    }

    /// Run a one-off action (tap, hold, inward swipe, corner) right away.
    pub fn run(&mut self, exec: &Exec) {
        match exec {
            Exec::Keys(k) => self.press(k, 1),
            Exec::Cmd(cmd) => self.others.extend(spawn(cmd, 1)),
            Exec::Unavailable(why) => eprintln!("touchrail: action skipped, {why}"),
        }
    }

    /// Drop queued steps, for a config whose zones may no longer match. Commands still
    /// running are kept aside so they are reaped when they end.
    pub fn clear(&mut self) {
        let zones = std::mem::take(&mut self.zones);
        self.others
            .extend(zones.into_iter().filter_map(|q| q.running));
    }

    /// Reap finished commands and start queued steps on idle zones.
    pub fn pump(&mut self, plan: &Plan) {
        self.others.retain_mut(|c| !done(c));
        let mut keys = Vec::new();
        for (q, z) in self.zones.iter_mut().zip(&plan.zones) {
            if q.running.as_mut().is_some_and(done) {
                q.running = None;
            }
            if q.running.is_some() || q.pending == 0 {
                continue;
            }
            let exec = if q.pending > 0 { &z.up } else { &z.down };
            match exec {
                Exec::Keys(k) => keys.push((*k, q.pending.unsigned_abs())),
                Exec::Cmd(cmd) => {
                    let (now, rest) = take(q.pending, cmd.contains(STEPS_VAR));
                    q.running = spawn(cmd, now);
                    q.pending = rest;
                    continue;
                }
                Exec::Unavailable(why) => eprintln!("touchrail: step skipped, {why}"),
            }
            q.pending = 0;
        }
        for (key, times) in keys {
            self.press(key, times);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::exec::Env;
    use std::time::{Duration, Instant};

    fn plan(cfg: &str) -> Plan {
        Plan::new(&Config::parse(cfg).unwrap(), &Env::default())
    }

    #[test]
    fn commands_start_with_no_blocked_signals() {
        let mut mask = SigSet::empty();
        mask.add(nix::sys::signal::Signal::SIGTERM);
        mask.thread_block().unwrap();
        let running = spawn("grep -q '^SigBlk:\\s*0*$' /proc/self/status", 1).unwrap();
        let status = running.child.wait_with_output().unwrap().status;
        mask.thread_unblock().unwrap();
        assert!(status.success(), "the command inherited blocked signals");
    }

    #[test]
    fn clear_keeps_running_commands_for_reaping() {
        let zones = plan(crate::config::DEFAULT_CONFIG);
        let mut a = Actions::default();
        a.zones.push(Queue {
            pending: 3,
            running: spawn("true", 1),
        });
        a.clear();
        assert!(a.zones.is_empty());
        assert_eq!(a.others.len(), 1);
        run_until_idle(&mut a, &zones);
        assert!(a.others.is_empty(), "reaped after the reload");
    }

    #[test]
    fn unavailable_steps_are_dropped_not_queued_forever() {
        // Outside Hyprland, the built-in workspace action has no way to run.
        let p = plan(
            "[[zone]]\nedge = \"top\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\naction = \"workspace\"\n",
        );
        let mut a = Actions::default();
        a.step(0, true);
        a.pump(&p);
        assert_eq!(a.zones[0].pending, 0);
        assert!(a.zones[0].running.is_none());
    }

    #[test]
    fn take_merges_only_commands_that_read_the_step_count() {
        assert_eq!(take(3, true), (3, 0));
        assert_eq!(take(-2, true), (-2, 0));
        assert_eq!(take(3, false), (1, 2));
        assert_eq!(take(-2, false), (-1, -1));
    }

    fn run_until_idle(a: &mut Actions, zones: &Plan) {
        let start = Instant::now();
        loop {
            a.pump(zones);
            let idle = a
                .zones
                .iter()
                .all(|q| q.running.is_none() && q.pending == 0)
                && a.others.is_empty();
            if idle || start.elapsed() > Duration::from_secs(5) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn queued_steps_run_in_order_and_merge_when_possible() {
        let dir = std::env::temp_dir().join(format!("touchrail-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("log");
        let cfg = format!(
            "[[zone]]\nedge = \"left\"\nwidth_percent = 8.0\nstep_distance_percent = 4.0\n\
             cmd_up = \"sleep 0.05; echo up $TOUCHRAIL_STEPS >> {0}\"\n\
             cmd_down = \"echo down >> {0}\"\n",
            log.display()
        );
        let zones = plan(&cfg);
        let mut a = Actions::default();

        a.step(0, true);
        a.pump(&zones); // starts "up 1", which takes 50 ms
        for _ in 0..3 {
            a.step(0, true);
        }
        a.step(0, false);
        run_until_idle(&mut a, &zones); // net +2 merged into one run
        a.step(0, false);
        a.step(0, false);
        run_until_idle(&mut a, &zones); // no $TOUCHRAIL_STEPS: one run per step

        let text = std::fs::read_to_string(&log).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(text, "up 1\nup 2\ndown\ndown\n");
    }
}
