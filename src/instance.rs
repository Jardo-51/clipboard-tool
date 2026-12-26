//! Keeps the app to one instance per user.
//!
//! The app has an entry in the desktop's app grid (see
//! [`crate::desktop_entry`]), so it is easily launched while it already runs. A
//! second daemon would record everything twice and add a second tray icon.
//! Instead, a second launch opens the popup of the running one and exits.
//!
//! A lock file decides who is first: the kernel releases it however the process
//! ends, so unlike the socket next to it, it can't be left over from a crash.
//! Connecting to the socket is the whole message; nothing is sent over it.

use std::fs::{File, TryLockError};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

/// How often, and how many times, to look for the running instance's socket. It
/// is missing for a moment while that instance starts.
const CONNECT_INTERVAL: Duration = Duration::from_millis(100);
const CONNECT_ATTEMPTS: usize = 10;

pub enum Claim {
    /// This is the only instance, as long as the value is kept.
    First(Instance),
    /// Another one runs, and was asked to open its popup.
    AlreadyRunning,
}

pub struct Instance {
    listener: UnixListener,
    _lock: File,
}

/// Claim to be the only instance. An error means it couldn't be determined, in
/// which case starting anyway beats not starting.
pub fn claim() -> Result<Claim, String> {
    let dir = dirs::runtime_dir().ok_or("no user runtime directory")?;
    claim_in(&dir).map_err(|e| e.to_string())
}

fn claim_in(dir: &Path) -> std::io::Result<Claim> {
    let socket = dir.join("clipboard-tool.sock");
    let lock = File::create(dir.join("clipboard-tool.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            for _ in 0..CONNECT_ATTEMPTS {
                if UnixStream::connect(&socket).is_ok() {
                    break;
                }
                std::thread::sleep(CONNECT_INTERVAL);
            }
            return Ok(Claim::AlreadyRunning);
        }
        Err(TryLockError::Error(e)) => return Err(e),
    }

    // Holding the lock means that a socket found here has no owner anymore.
    match std::fs::remove_file(&socket) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    Ok(Claim::First(Instance {
        listener: UnixListener::bind(&socket)?,
        _lock: lock,
    }))
}

impl Instance {
    /// Call `on_launch` each time the app is launched again.
    pub fn spawn_listener<F>(self, on_launch: F)
    where
        F: Fn() + Send + 'static,
    {
        std::thread::spawn(move || {
            while self.listener.accept().is_ok() {
                on_launch();
            }
            eprintln!("instance: stopped listening for further launches");
            // Still the only instance, so don't release the lock.
            std::mem::forget(self);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_launch_notifies_the_first() {
        let dir = std::env::temp_dir().join(format!("clipboard-tool-inst-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Left over from an instance that crashed.
        drop(UnixListener::bind(dir.join("clipboard-tool.sock")).unwrap());

        let Claim::First(first) = claim_in(&dir).unwrap() else {
            panic!("a leftover socket was taken for a running instance");
        };
        let (tx, rx) = std::sync::mpsc::channel();
        first.spawn_listener(move || tx.send(()).unwrap());

        assert!(matches!(claim_in(&dir).unwrap(), Claim::AlreadyRunning));
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the first instance was not told");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
