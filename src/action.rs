//! Shell commands run by zones.
//!
//! Each zone runs one command at a time, so `+` and `-` can never finish out of order.
//! Steps that arrive meanwhile are queued as a net count. A command that reads
//! `$TOUCHRAIL_STEPS` gets the whole queue in one run; any other runs once per step.

use crate::config::Zone;
use nix::sys::signal::{SigSet, SigmaskHow, sigprocmask};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

pub const STEPS_VAR: &str = "TOUCHRAIL_STEPS";

#[derive(Default)]
struct Queue {
    /// Steps waiting to run: positive for cmd_up, negative for cmd_down.
    pending: i32,
    running: Option<(Child, String)>,
}

#[derive(Default)]
pub struct Actions {
    zones: Vec<Queue>,
    others: Vec<(Child, String)>,
}

/// Steps to run now (signed) and steps left in the queue.
fn take(pending: i32, coalesce: bool) -> (i32, i32) {
    if coalesce {
        (pending, 0)
    } else {
        (pending.signum(), pending - pending.signum())
    }
}

fn spawn(cmd: &str, steps: i32) -> Option<(Child, String)> {
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(cmd)
        .env(STEPS_VAR, steps.abs().to_string())
        .stdin(Stdio::null());
    // The daemon blocks SIGTERM and friends to read them from a signalfd; commands must
    // not inherit that, or stopping the service would wait for them to time out.
    // SAFETY: sigprocmask is async-signal-safe, as required between fork and exec.
    unsafe {
        command.pre_exec(|| {
            sigprocmask(SigmaskHow::SIG_SETMASK, Some(&SigSet::empty()), None)?;
            Ok(())
        });
    }
    let child = command.spawn();
    match child {
        Ok(child) => Some((child, cmd.to_string())),
        Err(e) => {
            eprintln!("touchrail: cannot run `{cmd}`: {e}");
            None
        }
    }
}

/// Whether the command has finished, logging failures.
fn done((child, cmd): &mut (Child, String)) -> bool {
    match child.try_wait() {
        Ok(None) => false,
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

    /// Run a one-off command (a zone's cmd_tap) right away.
    pub fn run(&mut self, cmd: &str) {
        self.others.extend(spawn(cmd, 1));
    }

    /// Drop queued steps, for a config whose zones may no longer match.
    pub fn clear(&mut self) {
        for q in &mut self.zones {
            q.pending = 0;
        }
    }

    /// Reap finished commands and start queued steps on idle zones.
    pub fn pump(&mut self, zones: &[Zone]) {
        self.others.retain_mut(|c| !done(c));
        for (q, z) in self.zones.iter_mut().zip(zones) {
            if q.running.as_mut().is_some_and(done) {
                q.running = None;
            }
            if q.running.is_some() || q.pending == 0 {
                continue;
            }
            let cmd = if q.pending > 0 {
                &z.cmd_up
            } else {
                &z.cmd_down
            };
            let (now, rest) = take(q.pending, cmd.contains(STEPS_VAR));
            q.pending = rest;
            q.running = spawn(cmd, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::time::{Duration, Instant};

    #[test]
    fn commands_start_with_no_blocked_signals() {
        let mut mask = SigSet::empty();
        mask.add(nix::sys::signal::Signal::SIGTERM);
        mask.thread_block().unwrap();
        let (child, _) = spawn("grep -q '^SigBlk:\\s*0*$' /proc/self/status", 1).unwrap();
        let status = child.wait_with_output().unwrap().status;
        mask.thread_unblock().unwrap();
        assert!(status.success(), "the command inherited blocked signals");
    }

    #[test]
    fn take_merges_only_commands_that_read_the_step_count() {
        assert_eq!(take(3, true), (3, 0));
        assert_eq!(take(-2, true), (-2, 0));
        assert_eq!(take(3, false), (1, 2));
        assert_eq!(take(-2, false), (-1, -1));
    }

    fn run_until_idle(a: &mut Actions, zones: &[Zone]) {
        let start = Instant::now();
        loop {
            a.pump(zones);
            let idle = a
                .zones
                .iter()
                .all(|q| q.running.is_none() && q.pending == 0);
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
        let zones = Config::parse(&cfg).unwrap().zones;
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
