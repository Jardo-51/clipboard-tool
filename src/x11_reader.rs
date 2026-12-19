//! Reads the X11 `CLIPBOARD` selection as text, through one requestor window
//! that lives as long as the process.
//!
//! This replaces `arboard::Clipboard::get_text` for the watcher on Linux.
//! arboard opens a new connection with a new window for every read, tries six
//! targets in a row with a 4 s timeout each, and closes the connection when it
//! gives up. The X server then destroys the window while the owner may still
//! have every one of those `ConvertSelection` requests queued. An owner that
//! answers late sends its `SelectionNotify` to a window that no longer exists.
//! Most owners cope, but mutter up to version 46 refuses unknown targets with
//! an `XSendEvent` that has no X error trap, so the resulting `BadWindow`
//! aborts GNOME Shell. A background session's GNOME Shell answers nothing at
//! all until the session is active again, so every request queues up there.
//!
//! Three things keep that from happening here:
//!
//! - **The window is never destroyed** while the process runs, so a late reply
//!   always has a live window to land on.
//! - **A read stops at the first unanswered request.** An owner that doesn't
//!   answer one target won't answer the next, so asking anyway would only
//!   leave more requests queued.
//! - **Late replies are told apart from current ones.** Each read carries a
//!   real server timestamp, which the owner echoes in its `SelectionNotify`,
//!   and the properties replies are written to rotate between reads, so a
//!   reply to an abandoned read can't be taken for the answer to a newer one.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::errors::{ConnectionError, ReplyError, ReplyOrIdError};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SelectionNotifyEvent, Timestamp, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

/// The text targets to ask for, best first. Same list and order as arboard's
/// `get_text`, so the same owners keep working.
const TEXT_TARGETS: [&str; 6] = [
    "UTF8_STRING",
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "STRING",
    "TEXT",
    "text/plain",
];

/// How long to wait for the owner to answer a request, or to send the next
/// chunk of an incremental (INCR) transfer. Same as arboard's per-target
/// timeout.
const REPLY_TIMEOUT: Duration = Duration::from_secs(4);
/// How long to wait for the X server to report its time. The server answers
/// this itself, so it only takes long if the connection is in trouble.
const TIMESTAMP_TIMEOUT: Duration = Duration::from_secs(1);
/// How often to check for events while waiting for a reply. x11rb has no wait
/// with a deadline; this only runs during a read, never while idle.
const POLL_INTERVAL: Duration = Duration::from_millis(5);
/// How many properties the reads rotate through. A late reply can only be
/// mixed up with a current one if it arrives this many reads late.
const PROPERTY_POOL: usize = 4;

/// Why a read produced no text.
#[derive(Debug)]
pub enum ReadError {
    /// The owner didn't answer in time. Its request may still be queued.
    Timeout,
    /// The X server refused a request, e.g. with `BadAlloc` for a reply too
    /// large to hold. The connection is still fine, so the reader and its
    /// window must be kept: dropping them would destroy the window while
    /// requests from earlier reads may still be queued at the owner.
    Protocol(String),
    /// The X server didn't report its time. As with [`Protocol`](Self::Protocol),
    /// the connection is still open, so the reader and its window must be kept.
    NoServerTime,
    /// The X connection failed. The reader should be replaced; the server has
    /// already destroyed the window along with the connection.
    Connection(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Timeout => write!(f, "the clipboard owner did not answer in time"),
            ReadError::Protocol(e) => write!(f, "X11 protocol error: {e}"),
            ReadError::NoServerTime => write!(f, "the X server did not report its time"),
            ReadError::Connection(e) => write!(f, "X11 connection error: {e}"),
        }
    }
}

impl From<ConnectionError> for ReadError {
    fn from(e: ConnectionError) -> Self {
        ReadError::Connection(e.to_string())
    }
}

impl From<ReplyError> for ReadError {
    fn from(e: ReplyError) -> Self {
        match e {
            ReplyError::ConnectionError(e) => e.into(),
            ReplyError::X11Error(e) => ReadError::Protocol(format!("{e:?}")),
        }
    }
}

impl From<ReplyOrIdError> for ReadError {
    fn from(e: ReplyOrIdError) -> Self {
        match e {
            ReplyOrIdError::ConnectionError(e) => e.into(),
            ReplyOrIdError::X11Error(e) => ReadError::Protocol(format!("{e:?}")),
            // Only creating the window allocates an ID, and without a window
            // there is no reader to keep.
            ReplyOrIdError::IdsExhausted => ReadError::Connection(e.to_string()),
        }
    }
}

struct Atoms {
    clipboard: Atom,
    incr: Atom,
    string: Atom,
    /// The property we append nothing to, so the server reports its time.
    timestamp: Atom,
    /// Same order as [`TEXT_TARGETS`].
    targets: [Atom; TEXT_TARGETS.len()],
    properties: [Atom; PROPERTY_POOL],
}

impl Atoms {
    fn intern(conn: &RustConnection) -> Result<Self, ReadError> {
        let intern = |name: &str| -> Result<Atom, ReadError> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let mut targets = [NONE; TEXT_TARGETS.len()];
        for (atom, name) in targets.iter_mut().zip(TEXT_TARGETS) {
            *atom = intern(name)?;
        }
        let mut properties = [NONE; PROPERTY_POOL];
        for (i, atom) in properties.iter_mut().enumerate() {
            *atom = intern(&format!("CLIPBOARD_TOOL_SELECTION_{i}"))?;
        }
        Ok(Atoms {
            clipboard: intern("CLIPBOARD")?,
            incr: intern("INCR")?,
            string: AtomEnum::STRING.into(),
            timestamp: intern("CLIPBOARD_TOOL_TIMESTAMP")?,
            targets,
            properties,
        })
    }
}

/// One `ConvertSelection` request, as its `SelectionNotify` has to echo it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Request {
    requestor: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: Timestamp,
}

impl Request {
    /// Whether `event` answers this request rather than an earlier one that
    /// was abandoned after a timeout.
    ///
    /// An owner sets `property` to `NONE` to refuse a target; that is still an
    /// answer. ICCCM has the owner echo the request's time. One that sends
    /// `CurrentTime` instead is accepted too, or a read from it would never
    /// succeed; for such an owner only the target and the rotating property
    /// tell a late reply apart.
    fn is_answered_by(&self, event: &SelectionNotifyEvent) -> bool {
        event.requestor == self.requestor
            && event.selection == self.selection
            && event.target == self.target
            && (event.property == self.property || event.property == NONE)
            && (event.time == self.time || event.time == CURRENT_TIME)
    }
}

/// How a reply's bytes are encoded, judging by its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    /// `STRING` is ISO 8859-1 by definition.
    Latin1,
}

/// Turn a reply into text. `None` if the bytes aren't valid in their encoding.
fn decode(bytes: Vec<u8>, encoding: Encoding) -> Option<String> {
    match encoding {
        Encoding::Utf8 => String::from_utf8(bytes).ok(),
        // Every byte of ISO 8859-1 is the Unicode code point of the same value.
        Encoding::Latin1 => Some(bytes.into_iter().map(char::from).collect()),
    }
}

pub struct X11TextReader {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
    /// Index into `atoms.properties` for the next read.
    next_property: usize,
    /// How many timestamp requests timed out without the server reporting
    /// the time yet. Their `PropertyNotify` events may still arrive, and
    /// carry older times than the one the next read asks for.
    unreported_times: usize,
}

impl X11TextReader {
    /// Connect to the display in `$DISPLAY` and create the requestor window.
    /// The window is never mapped, and lives until the reader is dropped.
    pub fn new() -> Result<Self, ReadError> {
        let (conn, screen) =
            RustConnection::connect(None).map_err(|e| ReadError::Connection(e.to_string()))?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| ReadError::Connection(format!("screen {screen} does not exist")))?;
        let (root_window, root_visual) = (root.root, root.root_visual);
        let window = conn.generate_id()?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root_window,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            root_visual,
            // Property changes report the server time, and the chunks of an
            // INCR transfer.
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
        let atoms = Atoms::intern(&conn)?;
        Ok(Self {
            conn,
            window,
            atoms,
            next_property: 0,
            unreported_times: 0,
        })
    }

    /// Read the clipboard as text. `Ok(None)` when nobody owns it or the owner
    /// offers no text.
    pub fn read_text(&mut self) -> Result<Option<String>, ReadError> {
        let owner = self
            .conn
            .get_selection_owner(self.atoms.clipboard)?
            .reply()?
            .owner;
        if owner == NONE {
            return Ok(None);
        }

        let time = self.server_time()?;
        let property = self.atoms.properties[self.next_property];
        self.next_property = (self.next_property + 1) % PROPERTY_POOL;

        for target in self.atoms.targets {
            let request = Request {
                requestor: self.window,
                selection: self.atoms.clipboard,
                target,
                property,
                time,
            };
            // A timeout ends the whole read: see the module docs.
            let Some((type_, bytes)) = self.convert(request)? else {
                continue;
            };
            let encoding = if type_ == self.atoms.string {
                Encoding::Latin1
            } else if self.atoms.targets.contains(&type_) {
                Encoding::Utf8
            } else {
                // E.g. COMPOUND_TEXT in answer to TEXT.
                continue;
            };
            if let Some(text) = decode(bytes, encoding) {
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    /// Ask the owner to convert the clipboard to `request.target` and collect
    /// the result as (type, bytes). `Ok(None)` if the owner refused.
    fn convert(&self, request: Request) -> Result<Option<(Atom, Vec<u8>)>, ReadError> {
        // Clear whatever an abandoned read left in the property, so it can't
        // be read as this reply.
        self.conn.delete_property(self.window, request.property)?;
        self.conn.convert_selection(
            request.requestor,
            request.selection,
            request.target,
            request.property,
            request.time,
        )?;
        self.conn.flush()?;

        let mut deadline = Instant::now() + REPLY_TIMEOUT;
        // Set once the owner has announced an INCR transfer: the type of the
        // chunks so far, and their bytes.
        let mut incremental: Option<(Atom, Vec<u8>)> = None;
        loop {
            let Some(event) = self.next_event(deadline)? else {
                return Err(ReadError::Timeout);
            };
            match event {
                Event::SelectionNotify(event) if incremental.is_none() => {
                    if !request.is_answered_by(&event) {
                        continue; // a late reply to an abandoned read
                    }
                    if event.property == NONE {
                        return Ok(None);
                    }
                    let (type_, value) = self.take_property(request.property)?;
                    if type_ != self.atoms.incr {
                        return Ok(Some((type_, value)));
                    }
                    // Deleting the INCR property, which `take_property` just
                    // did, tells the owner to send the first chunk.
                    incremental = Some((NONE, Vec::new()));
                    deadline = Instant::now() + REPLY_TIMEOUT;
                }
                Event::PropertyNotify(event)
                    if event.window == self.window
                        && event.atom == request.property
                        && event.state == Property::NEW_VALUE =>
                {
                    let Some((type_, bytes)) = incremental.as_mut() else {
                        continue; // the owner writing a plain reply
                    };
                    let (chunk_type, chunk) = self.take_property(request.property)?;
                    // An empty chunk ends the transfer.
                    if chunk.is_empty() {
                        return Ok(incremental);
                    }
                    *type_ = chunk_type;
                    bytes.extend_from_slice(&chunk);
                    deadline = Instant::now() + REPLY_TIMEOUT;
                }
                _ => {}
            }
        }
    }

    /// Read a property off the requestor window and delete it.
    fn take_property(&self, property: Atom) -> Result<(Atom, Vec<u8>), ReadError> {
        // `ANY` as the type, so the delete happens whatever the type is.
        let reply = self
            .conn
            .get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX / 4)?
            .reply()?;
        Ok((reply.type_, reply.value))
    }

    /// The X server's current time, for `ConvertSelection`.
    ///
    /// ICCCM asks requestors not to send `CurrentTime`. A real timestamp is
    /// also what makes each read's replies recognizable: the owner echoes it.
    /// Appending zero bytes to a property changes nothing but still produces a
    /// `PropertyNotify`, which carries the time.
    fn server_time(&mut self) -> Result<Timestamp, ReadError> {
        self.conn.change_property8(
            PropMode::APPEND,
            self.window,
            self.atoms.timestamp,
            AtomEnum::STRING,
            &[],
        )?;
        self.conn.flush()?;
        let deadline = Instant::now() + TIMESTAMP_TIMEOUT;
        loop {
            match self.next_event(deadline)? {
                Some(Event::PropertyNotify(event))
                    if event.window == self.window && event.atom == self.atoms.timestamp =>
                {
                    // The server answers in order, so the events for requests
                    // that timed out come first. Their times are older than
                    // this read, and an owner may refuse a request dated
                    // before it took the clipboard.
                    if self.unreported_times > 0 {
                        self.unreported_times -= 1;
                        continue;
                    }
                    return Ok(event.time);
                }
                // Late replies to abandoned reads can arrive here too.
                Some(_) => {}
                None => {
                    self.unreported_times += 1;
                    return Err(ReadError::NoServerTime);
                }
            }
        }
    }

    /// The next event, or `None` once `deadline` has passed without one.
    fn next_event(&self, deadline: Instant) -> Result<Option<Event>, ReadError> {
        loop {
            if let Some(event) = self.conn.poll_for_event()? {
                return Ok(Some(event));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: Request = Request {
        requestor: 10,
        selection: 20,
        target: 30,
        property: 40,
        time: 5000,
    };

    fn notify(request: Request) -> SelectionNotifyEvent {
        SelectionNotifyEvent {
            response_type: 31,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: request.property,
        }
    }

    #[test]
    fn an_echo_of_the_request_answers_it() {
        assert!(REQUEST.is_answered_by(&notify(REQUEST)));
    }

    #[test]
    fn a_refusal_answers_the_request() {
        let refusal = SelectionNotifyEvent {
            property: NONE,
            ..notify(REQUEST)
        };
        assert!(REQUEST.is_answered_by(&refusal));
    }

    #[test]
    fn a_reply_to_an_earlier_read_does_not() {
        // The abandoned read had an older timestamp. Even with the same target
        // and property, its reply must not be taken for this one.
        let late = notify(Request {
            time: 1000,
            ..REQUEST
        });
        assert!(!REQUEST.is_answered_by(&late));
        let late_refusal = SelectionNotifyEvent {
            property: NONE,
            ..late
        };
        assert!(!REQUEST.is_answered_by(&late_refusal));
    }

    #[test]
    fn a_reply_for_another_target_or_property_does_not() {
        let other_target = notify(Request {
            target: 31,
            ..REQUEST
        });
        assert!(!REQUEST.is_answered_by(&other_target));
        let other_property = notify(Request {
            property: 41,
            ..REQUEST
        });
        assert!(!REQUEST.is_answered_by(&other_property));
    }

    #[test]
    fn a_reply_for_another_window_or_selection_does_not() {
        let other_window = notify(Request {
            requestor: 11,
            ..REQUEST
        });
        assert!(!REQUEST.is_answered_by(&other_window));
        let other_selection = notify(Request {
            selection: 21,
            ..REQUEST
        });
        assert!(!REQUEST.is_answered_by(&other_selection));
    }

    #[test]
    fn an_owner_that_does_not_echo_the_time_is_still_heard() {
        // Not ICCCM-compliant, but refusing it would make that owner's
        // clipboard unreadable.
        let current_time = notify(Request {
            time: CURRENT_TIME,
            ..REQUEST
        });
        assert!(REQUEST.is_answered_by(&current_time));
    }

    fn bad_alloc() -> x11rb::x11_utils::X11Error {
        x11rb::x11_utils::X11Error {
            error_kind: x11rb::protocol::ErrorKind::Alloc,
            error_code: 11,
            sequence: 0,
            bad_value: 0,
            minor_opcode: 0,
            major_opcode: 20,
            extension_name: None,
            request_name: Some("GetProperty"),
        }
    }

    #[test]
    fn an_x11_error_keeps_the_reader() {
        // The connection survives a refused request, and so must the window.
        assert!(matches!(
            ReadError::from(ReplyError::X11Error(bad_alloc())),
            ReadError::Protocol(_)
        ));
        assert!(matches!(
            ReadError::from(ReplyOrIdError::X11Error(bad_alloc())),
            ReadError::Protocol(_)
        ));
    }

    #[test]
    fn a_broken_connection_replaces_the_reader() {
        assert!(matches!(
            ReadError::from(ConnectionError::UnknownError),
            ReadError::Connection(_)
        ));
        assert!(matches!(
            ReadError::from(ReplyError::ConnectionError(ConnectionError::UnknownError)),
            ReadError::Connection(_)
        ));
        assert!(matches!(
            ReadError::from(ReplyOrIdError::ConnectionError(
                ConnectionError::UnknownError
            )),
            ReadError::Connection(_)
        ));
    }

    #[test]
    fn decodes_utf8() {
        assert_eq!(
            decode("žluťoučký".as_bytes().to_vec(), Encoding::Utf8).as_deref(),
            Some("žluťoučký")
        );
    }

    #[test]
    fn rejects_invalid_utf8() {
        assert_eq!(decode(vec![0xff, 0xfe], Encoding::Utf8), None);
    }

    #[test]
    fn decodes_latin1() {
        // 0xE9 is "é" in ISO 8859-1, and not valid UTF-8 on its own.
        assert_eq!(
            decode(vec![b'c', b'a', b'f', 0xe9], Encoding::Latin1).as_deref(),
            Some("café")
        );
    }
}
