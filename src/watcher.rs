//! Clipboard watcher: records each new clipboard text into the shared history.
//!
//! `clipboard-master` reports that the clipboard changed; the text itself is
//! read by [`Reader`]. On Linux that is [`crate::x11_reader`], which reads
//! through one window that lives as long as the process; elsewhere it's
//! `arboard`.
//!
//! Reads are held while this login session isn't the active one ([`Gate`]):
//! the owner there may not answer until the session comes back, and on GNOME
//! Shell up to 46 a pile of unanswered requests is what led to its crashes.
//! The last change made in the meantime is read once, shortly after the
//! session becomes active again.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::Shared;

/// How long after the session becomes active to read a change held while it
/// wasn't. The compositor is still waking up in the first moments; there is no
/// hurry, as nobody can have pasted from the popup in the meantime.
const REACTIVATION_DELAY: Duration = Duration::from_secs(1);

/// Spawn the thread that watches the clipboard, and the session monitor that
/// holds its reads while the session is in the background.
pub fn spawn(shared: Arc<Shared>) {
    let watcher = Arc::new(Watcher {
        shared,
        gate: Gate::default(),
        reader: Mutex::new(Reader::new()),
    });

    let on_session = Arc::clone(&watcher);
    crate::session::spawn_monitor(move |active| {
        if on_session.gate.set_active(active) {
            let watcher = Arc::clone(&on_session);
            std::thread::spawn(move || {
                std::thread::sleep(REACTIVATION_DELAY);
                // Through the gate again: the session may have gone back to
                // the background during the delay.
                if watcher.gate.on_change() {
                    watcher.read_and_record();
                }
            });
        }
    });

    std::thread::spawn(move || watch(watcher));
}

fn watch(watcher: Arc<Watcher>) {
    use clipboard_master::{CallbackResult, ClipboardHandler, Master};

    struct Handler(Arc<Watcher>);

    impl ClipboardHandler for Handler {
        fn on_clipboard_change(&mut self) -> CallbackResult {
            if self.0.gate.on_change() {
                self.0.read_and_record();
            }
            CallbackResult::Next
        }

        fn on_clipboard_error(&mut self, error: std::io::Error) -> CallbackResult {
            eprintln!("clipboard watch error: {error}");
            CallbackResult::Next
        }
    }

    match Master::new(Handler(watcher)) {
        Ok(mut master) => {
            if let Err(e) = master.run() {
                eprintln!("clipboard master stopped: {e}");
            }
        }
        Err(e) => eprintln!("failed to start clipboard master: {e}"),
    }
}

struct Watcher {
    shared: Arc<Shared>,
    gate: Gate,
    /// Locked for the whole read, which serializes the watcher thread and a
    /// read after the session comes back.
    reader: Mutex<Reader>,
}

impl Watcher {
    fn read_and_record(&self) {
        let Ok(mut reader) = self.reader.lock() else {
            return;
        };
        let started = self.gate.read_started();
        let text = match reader.read() {
            ReadOutcome::Text(text) => text,
            ReadOutcome::Nothing => return,
            ReadOutcome::TimedOut => {
                drop(reader);
                // The session went to the background during the read, or came
                // back from it just after: read once more now or when it next
                // becomes active.
                if self.gate.after_timeout(started) {
                    self.read_and_record();
                }
                return;
            }
        };
        drop(reader);
        let changed = self
            .shared
            .history
            .lock()
            .map(|mut hist| hist.push(text))
            .unwrap_or(false);
        if changed {
            self.shared.dirty.store(true, Ordering::SeqCst);
        }
    }
}

/// Decides when the watcher may read, given whether the session is active.
///
/// Each method that returns `bool` answers "read now?". The atomics are only
/// ever touched through these methods, which hand out at most one `true` per
/// held change, however the watcher thread and the session monitor interleave.
struct Gate {
    active: AtomicBool,
    /// A change arrived, or a read was cut short, while the session wasn't
    /// active, and nothing has read the clipboard since.
    pending: AtomicBool,
    /// How many times the session has gone to the background. A read that
    /// times out with this unchanged, in an active session, was ignored by a
    /// slow owner rather than by a sleeping one.
    deactivations: AtomicU64,
}

impl Default for Gate {
    /// Active until logind says otherwise, so a system without logind reads
    /// as it always did.
    fn default() -> Self {
        Self {
            active: AtomicBool::new(true),
            pending: AtomicBool::new(false),
            deactivations: AtomicU64::new(0),
        }
    }
}

impl Gate {
    /// The clipboard changed. In the background the change is only noted.
    fn on_change(&self) -> bool {
        self.active.load(Ordering::SeqCst) || self.hold()
    }

    /// Call when a read starts, and hand the result to
    /// [`after_timeout`](Self::after_timeout) if the read times out.
    fn read_started(&self) -> u64 {
        self.deactivations.load(Ordering::SeqCst)
    }

    /// A read started at `started` timed out. If the session left the
    /// foreground meanwhile, the owner was asleep rather than slow, and the
    /// read is worth trying again once it's awake. Otherwise trying again
    /// would only wait out the same timeout.
    fn after_timeout(&self, started: u64) -> bool {
        let switched = self.deactivations.load(Ordering::SeqCst) != started;
        if !switched && self.active.load(Ordering::SeqCst) {
            return false;
        }
        self.hold()
    }

    /// logind reported the session's `Active` property.
    fn set_active(&self, active: bool) -> bool {
        let was_active = self.active.swap(active, Ordering::SeqCst);
        if was_active && !active {
            self.deactivations.fetch_add(1, Ordering::SeqCst);
        }
        active && self.pending.swap(false, Ordering::SeqCst)
    }

    /// Note a change for later. The session can become active between the
    /// caller's check and this, after [`set_active`](Self::set_active) looked
    /// for held changes and found none, so look again afterwards.
    fn hold(&self) -> bool {
        self.pending.store(true, Ordering::SeqCst);
        self.active.load(Ordering::SeqCst) && self.pending.swap(false, Ordering::SeqCst)
    }
}

enum ReadOutcome {
    Text(String),
    /// No text on the clipboard, or it couldn't be read for a reason that
    /// trying again wouldn't fix.
    Nothing,
    /// The owner didn't answer in time.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    TimedOut,
}

/// Reads the clipboard's text through one X connection and window for the
/// life of the process. See [`crate::x11_reader`] for why it has to be one.
#[cfg(target_os = "linux")]
struct Reader(Option<crate::x11_reader::X11TextReader>);

#[cfg(target_os = "linux")]
impl Reader {
    fn new() -> Self {
        Self(Self::connect())
    }

    fn connect() -> Option<crate::x11_reader::X11TextReader> {
        crate::x11_reader::X11TextReader::new()
            .map_err(|e| eprintln!("failed to open clipboard: {e}"))
            .ok()
    }

    fn read(&mut self) -> ReadOutcome {
        use crate::x11_reader::ReadError;

        // Only reconnects after the connection broke, which already took the
        // old window with it.
        if self.0.is_none() {
            self.0 = Self::connect();
        }
        let Some(reader) = self.0.as_mut() else {
            return ReadOutcome::Nothing;
        };
        match reader.read_text() {
            Ok(Some(text)) => ReadOutcome::Text(text),
            Ok(None) => ReadOutcome::Nothing,
            Err(ReadError::Timeout) => ReadOutcome::TimedOut,
            // The connection is still open. Keep the reader, so its window
            // stays alive for any reply still queued at the owner.
            Err(e @ (ReadError::Protocol(_) | ReadError::NoServerTime)) => {
                eprintln!("clipboard read failed: {e}");
                ReadOutcome::Nothing
            }
            Err(e @ ReadError::Connection(_)) => {
                eprintln!("clipboard read failed: {e}");
                self.0 = None;
                ReadOutcome::Nothing
            }
        }
    }
}

/// How long to leave the clipboard alone after a change on Windows.
///
/// Only one program can have it open at a time, and many (everything that copies
/// through OLE, such as .NET) open it twice per copy: to announce the text, and
/// again to store it. A read in between makes the second one fail, and as the
/// text isn't there yet, the read also waits for the program it is blocking. The
/// user then gets an error from the program they copied in.
#[cfg(windows)]
const SETTLE_DELAY: Duration = Duration::from_millis(100);

/// How often, and how many times, to try again while another program has the
/// clipboard open. Giving up loses the copy, as no other change is reported.
#[cfg(not(target_os = "linux"))]
const OCCUPIED_INTERVAL: Duration = Duration::from_millis(50);
#[cfg(not(target_os = "linux"))]
const OCCUPIED_RETRIES: usize = 10;

#[cfg(not(target_os = "linux"))]
struct Reader(Option<arboard::Clipboard>);

#[cfg(not(target_os = "linux"))]
impl Reader {
    fn new() -> Self {
        Self(
            arboard::Clipboard::new()
                .map_err(|e| eprintln!("failed to open clipboard: {e}"))
                .ok(),
        )
    }

    fn read(&mut self) -> ReadOutcome {
        let Some(clipboard) = self.0.as_mut() else {
            return ReadOutcome::Nothing;
        };
        #[cfg(windows)]
        {
            std::thread::sleep(SETTLE_DELAY);
            // The item being pasted, which the popup records itself. The paste
            // is due about now, and reading could keep the target program from
            // opening the clipboard.
            if crate::platform::holds_own_text() {
                return ReadOutcome::Nothing;
            }
        }

        let mut retries = OCCUPIED_RETRIES;
        loop {
            match read_text(clipboard) {
                Ok(text) => return ReadOutcome::Text(text),
                Err(arboard::Error::ClipboardOccupied) if retries > 0 => {
                    retries -= 1;
                    std::thread::sleep(OCCUPIED_INTERVAL);
                }
                Err(arboard::Error::ClipboardOccupied) => {
                    eprintln!("clipboard read failed: another program keeps it open");
                    return ReadOutcome::Nothing;
                }
                // Mostly a clipboard without text, or one not to be recorded.
                Err(_) => return ReadOutcome::Nothing,
            }
        }
    }
}

/// The clipboard's text, unless the program that put it there asks not to record
/// it, as password managers do.
#[cfg(windows)]
fn read_text(clipboard: &mut arboard::Clipboard) -> Result<String, arboard::Error> {
    use crate::clipboard_windows::is_marked_private;

    // Checked on both sides of the read, which opens the clipboard on its own:
    // a password copied in between would otherwise slip through.
    if is_marked_private()? {
        return Err(arboard::Error::ContentNotAvailable);
    }
    let text = clipboard.get_text()?;
    if is_marked_private()? {
        return Err(arboard::Error::ContentNotAvailable);
    }
    Ok(text)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn read_text(clipboard: &mut arboard::Clipboard) -> Result<String, arboard::Error> {
    clipboard.get_text()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_right_away_in_an_active_session() {
        let gate = Gate::default();
        assert!(gate.on_change());
        assert!(gate.on_change());
    }

    #[test]
    fn holds_changes_in_the_background_and_reads_once_on_return() {
        let gate = Gate::default();
        assert!(!gate.set_active(false));
        assert!(!gate.on_change());
        assert!(!gate.on_change());
        // Several changes in the background still make a single read: only
        // the last one is on the clipboard by then.
        assert!(gate.set_active(true));
        assert!(!gate.set_active(true));
    }

    #[test]
    fn coming_back_with_nothing_held_reads_nothing() {
        let gate = Gate::default();
        gate.set_active(false);
        assert!(!gate.set_active(true));
    }

    #[test]
    fn logind_reporting_active_at_startup_reads_nothing() {
        // The monitor's first report is the current value.
        assert!(!Gate::default().set_active(true));
    }

    #[test]
    fn a_timeout_from_a_slow_owner_is_not_retried() {
        let gate = Gate::default();
        let started = gate.read_started();
        assert!(!gate.after_timeout(started));
        // Nor read again when the session next comes back.
        gate.set_active(false);
        assert!(!gate.set_active(true));
    }

    #[test]
    fn a_read_cut_short_by_a_switch_is_retried_on_return() {
        let gate = Gate::default();
        let started = gate.read_started();
        gate.set_active(false);
        assert!(!gate.after_timeout(started));
        assert!(gate.set_active(true));
    }

    #[test]
    fn a_read_that_outlasts_a_whole_switch_is_retried_at_once() {
        // The session left and came back while the read was waiting, so the
        // return found nothing held. The retry has to happen here instead.
        let gate = Gate::default();
        let started = gate.read_started();
        gate.set_active(false);
        assert!(!gate.set_active(true));
        assert!(gate.after_timeout(started));
    }

    #[test]
    fn a_read_after_return_that_times_out_is_not_retried_forever() {
        // The deactivation counted against the first read is not counted
        // again against the retry it led to.
        let gate = Gate::default();
        gate.set_active(false);
        gate.on_change();
        assert!(gate.set_active(true));
        let started = gate.read_started();
        assert!(!gate.after_timeout(started));
    }
}
