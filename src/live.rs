//! The fingers on the pad as they move, for `touchrail config`: a Unix socket in
//! `$XDG_RUNTIME_DIR` where the daemon writes one JSON line per frame, only while
//! someone listens, and never waits for them.

use crate::engine::Engine;
use crate::gesture::Phase;
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

const SOCKET: &str = "touchrail.live.sock";
/// A page or two at a time; more would only be the same person's leftovers.
const MAX_CLIENTS: usize = 4;
/// At most about 30 messages a second: enough to follow a finger.
const EVERY_MS: u64 = 33;
/// Longer lines are not ours.
const MAX_LINE: usize = 4096;

fn path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
    Some(PathBuf::from(dir).join(SOCKET))
}

pub struct Live {
    listener: Option<UnixListener>,
    clients: Vec<UnixStream>,
    last: Option<u64>,
    /// The last message had no finger: the page has already cleared the pad.
    was_empty: bool,
    /// A move came too soon to be sent: send it when the time comes, even if the
    /// finger then stops (a still finger sends no event to wake us).
    behind: bool,
}

impl Live {
    /// Listen, replacing a socket left by an earlier run (the lock file guarantees no
    /// other daemon of ours is running). Without a socket, the page just shows no finger.
    pub fn bind() -> Live {
        let listener = path().and_then(|p| {
            if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_socket()) {
                let _ = fs::remove_file(&p);
            }
            // Born private (XDG_RUNTIME_DIR should already be): no moment where another
            // user could connect. Nothing else runs yet, so the process-wide umask is ours.
            // SAFETY: umask only swaps the process's file mode mask.
            let old = unsafe { nix::libc::umask(0o177) };
            let bound = UnixListener::bind(&p);
            // SAFETY: as above, restoring the previous mask.
            unsafe { nix::libc::umask(old) };
            let l = bound
                .inspect_err(|e| eprintln!("touchrail: no live view ({}: {e})", p.display()))
                .ok()?;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).ok()?;
            l.set_nonblocking(true).ok()?;
            Some(l)
        });
        Live {
            listener,
            clients: Vec::new(),
            last: None,
            was_empty: true,
            behind: false,
        }
    }

    /// When to call [`Live::publish`] again, if no event comes before.
    pub fn deadline(&self) -> Option<u64> {
        let last = self.last?;
        (self.behind && !self.clients.is_empty()).then_some(last + EVERY_MS)
    }

    pub fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.listener.as_ref().map(AsFd::as_fd)
    }

    pub fn accept(&mut self) {
        let Some(l) = &self.listener else { return };
        while let Ok((stream, _)) = l.accept() {
            if self.clients.len() < MAX_CLIENTS && stream.set_nonblocking(true).is_ok() {
                self.clients.push(stream);
            }
        }
    }

    /// Send where the fingers are, if a page listens and it is time to.
    pub fn publish(&mut self, engine: &Engine, now_ms: u64) {
        if self.clients.is_empty() {
            return;
        }
        let touches = engine.touches();
        let empty = touches.is_empty();
        let due = self.last.is_none_or(|t| now_ms >= t + EVERY_MS);
        // The lift is sent at once, so a finger never stays drawn on the page.
        if empty && self.was_empty {
            return;
        }
        if !empty && !due {
            self.behind = true;
            return;
        }
        let held = match engine.gesture.phase() {
            Phase::Pending { slot, .. }
            | Phase::Active { slot, .. }
            | Phase::Spent { slot, .. } => Some(slot),
            _ => None,
        };
        let fingers: Vec<_> = touches
            .iter()
            .map(|t| {
                let x = (t.x * 10.0).round() / 10.0;
                let y = (t.y * 10.0).round() / 10.0;
                json!({ "x": x, "y": y, "held": held == Some(t.slot) })
            })
            .collect();
        let line = format!("{}\n", json!({ "fingers": fingers }));
        // A page that does not keep up is dropped rather than waited for.
        self.clients
            .retain_mut(|c| c.write_all(line.as_bytes()).is_ok());
        self.last = Some(now_ms);
        self.was_empty = empty;
        self.behind = false;
    }
}

impl Drop for Live {
    /// Leave no socket behind once the daemon stops.
    fn drop(&mut self) {
        if self.listener.is_some()
            && let Some(p) = path()
        {
            let _ = fs::remove_file(p);
        }
    }
}

/// The page's side: follow the daemon's messages, keeping only the latest in `latest`,
/// and reconnect when the daemon restarts. Runs until the process ends.
pub fn follow(latest: std::sync::Arc<std::sync::Mutex<Option<String>>>) {
    std::thread::spawn(move || {
        loop {
            if let Some(stream) = path().and_then(|p| UnixStream::connect(p).ok()) {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    match (&mut reader).take(MAX_LINE as u64 + 1).read_line(&mut line) {
                        Ok(n) if n > 0 && line.len() <= MAX_LINE => {
                            *latest.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(line.trim_end().to_string());
                        }
                        _ => break,
                    }
                }
            }
            *latest.lock().unwrap_or_else(|e| e.into_inner()) = None;
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::focus::Focus;
    use crate::mirror::tests::{abs, finger_down};
    use evdev::{AbsoluteAxisCode as Abs, EventType, InputEvent, KeyCode};

    fn frame(engine: &mut Engine, evs: &[InputEvent], at: u64) {
        for &e in evs {
            engine.feed(e);
        }
        engine.feed(InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0));
        engine.frame(at, Focus::default);
    }

    fn read(page: &mut BufReader<UnixStream>) -> Option<serde_json::Value> {
        let mut line = String::new();
        page.read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    }

    #[test]
    fn sends_held_fingers_then_the_lift_and_nothing_while_the_pad_is_empty() {
        let cfg = Config::parse(crate::config::DEFAULT_CONFIG).unwrap();
        let keys = vec![KeyCode::BTN_TOUCH.0, KeyCode::BTN_TOOL_FINGER.0];
        let mut engine = Engine::new(&cfg, 2, keys, (0, 1000), (0, 1000));
        let (daemon, page) = UnixStream::pair().unwrap();
        daemon.set_nonblocking(true).unwrap();
        page.set_nonblocking(true).unwrap();
        let mut live = Live {
            listener: None,
            clients: vec![daemon],
            last: None,
            was_empty: true,
            behind: false,
        };
        let mut page = BufReader::new(page);

        // A finger on the left rail (4% across, half way down) is held back.
        frame(&mut engine, &finger_down(0, 7, 40, 500), 0);
        live.publish(&engine, 0);
        let msg = read(&mut page).unwrap();
        assert_eq!(msg["fingers"][0]["x"], 4.0);
        assert_eq!(msg["fingers"][0]["held"], true);

        // Too soon for another message while it moves, but the lift always goes out.
        frame(&mut engine, &[abs(Abs::ABS_MT_POSITION_Y.0, 480)], 10);
        live.publish(&engine, 10);
        assert!(read(&mut page).is_none());
        assert_eq!(
            live.deadline(),
            Some(33),
            "the skipped move is sent when due"
        );
        live.publish(&engine, 33);
        assert_eq!(read(&mut page).unwrap()["fingers"][0]["y"], 48.0);
        assert_eq!(live.deadline(), None);
        frame(&mut engine, &[abs(Abs::ABS_MT_TRACKING_ID.0, -1)], 40);
        live.publish(&engine, 40);
        assert_eq!(read(&mut page).unwrap()["fingers"], serde_json::json!([]));
        live.publish(&engine, 100);
        assert!(read(&mut page).is_none(), "an empty pad is said once");
    }
}
