use std::process::{Child, Command, Stdio};

/// Shell commands started by zones. They run in the background so a slow command never
/// delays the touchpad; finished ones are reaped on each loop turn.
#[derive(Default)]
pub struct Actions {
    running: Vec<(Child, String)>,
}

impl Actions {
    pub fn run(&mut self, cmd: &str) {
        match Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .stdin(Stdio::null())
            .spawn()
        {
            Ok(child) => self.running.push((child, cmd.to_string())),
            Err(e) => eprintln!("touchrail: cannot run `{cmd}`: {e}"),
        }
    }

    pub fn reap(&mut self) {
        self.running
            .retain_mut(|(child, cmd)| match child.try_wait() {
                Ok(None) => true,
                Ok(Some(status)) => {
                    if !status.success() {
                        eprintln!("touchrail: `{cmd}` failed ({status})");
                    }
                    false
                }
                Err(e) => {
                    eprintln!("touchrail: `{cmd}`: {e}");
                    false
                }
            });
    }

    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }
}
