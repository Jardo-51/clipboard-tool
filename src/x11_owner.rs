//! Puts text on the X11 `CLIPBOARD` selection and serves it to other programs.
//!
//! This replaces `arboard::Clipboard::set_text` on Linux. arboard advertises
//! `text/plain;charset=utf-8` and `text/plain;charset=UTF-8` next to
//! `UTF8_STRING`, but answers requests only for the latter. X11 programs ask for
//! that one, so nobody notices there. On Wayland the compositor passes the
//! advertised names on to native programs, and one that picks a name arboard
//! doesn't answer pastes an empty string. Chromium-based browsers do, with
//! `text/plain;charset=UTF-8`.
//!
//! X11 has no clipboard storage: the owner has to answer every paste. So the
//! text is served from a thread of its own, until another program copies
//! something.
//!
//! Quitting the app therefore empties the clipboard if the item is still on it,
//! unless the desktop keeps a copy of everything that is copied, as GNOME and KDE
//! do. Handing it over to clipboard managers that rely on being asked to take it
//! (`SAVE_TARGETS`) isn't implemented.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, SelectionNotifyEvent,
    SelectionRequestEvent, Timestamp, Window, WindowClass, SELECTION_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, NONE};

/// The names the text is offered under. All of them are answered with the same
/// UTF-8 bytes.
const TEXT_TARGETS: [&str; 4] = [
    "UTF8_STRING",
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "text/plain",
];

/// How long to wait for the X server to report its time. The server answers
/// this itself, so it only takes long if the connection is in trouble.
const TIMESTAMP_TIMEOUT: Duration = Duration::from_secs(1);
/// How often to check for that report. x11rb has no wait with a deadline.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

type Error = Box<dyn std::error::Error>;

/// Make `text` the clipboard's contents. Returns once it is available to other
/// programs.
pub fn set_text(text: &str) -> Result<(), String> {
    let owner = Owner::take_clipboard(text).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        if let Err(e) = owner.serve() {
            eprintln!("clipboard: stopped serving the pasted item: {e}");
        }
    });
    Ok(())
}

struct Owner {
    conn: RustConnection,
    clipboard: Atom,
    targets: Atom,
    timestamp: Atom,
    /// Same order as [`TEXT_TARGETS`].
    text_targets: [Atom; TEXT_TARGETS.len()],
    /// When the clipboard was taken, which requestors may ask for.
    since: Timestamp,
    text: Vec<u8>,
}

impl Owner {
    fn take_clipboard(text: &str) -> Result<Self, Error> {
        let (conn, screen) = RustConnection::connect(None)?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .ok_or("the X screen does not exist")?;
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
            // Property changes report the server time.
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;

        let intern = |name: &str| -> Result<Atom, Error> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let clipboard = intern("CLIPBOARD")?;
        let targets = intern("TARGETS")?;
        let timestamp = intern("TIMESTAMP")?;
        let mut text_targets = [NONE; TEXT_TARGETS.len()];
        for (atom, name) in text_targets.iter_mut().zip(TEXT_TARGETS) {
            *atom = intern(name)?;
        }

        // ICCCM asks owners for a real timestamp rather than `CurrentTime`.
        let since = server_time(&conn, window, timestamp)?;
        conn.set_selection_owner(window, clipboard, since)?
            .check()?;
        // The server silently ignores a claim older than the current owner's.
        if conn.get_selection_owner(clipboard)?.reply()?.owner != window {
            return Err("another program took the clipboard".into());
        }

        Ok(Self {
            conn,
            clipboard,
            targets,
            timestamp,
            text_targets,
            since,
            text: text.as_bytes().to_vec(),
        })
    }

    /// Answer requests until another program takes the clipboard.
    fn serve(self) -> Result<(), Error> {
        loop {
            match self.conn.wait_for_event()? {
                Event::SelectionRequest(request) => self.answer(&request)?,
                Event::SelectionClear(event) if event.selection == self.clipboard => return Ok(()),
                // Among others the errors for requestors that are already gone.
                _ => {}
            }
        }
    }

    fn answer(&self, request: &SelectionRequestEvent) -> Result<(), Error> {
        // Obsolete requestors leave the property out and expect this one.
        let property = if request.property == NONE {
            request.target
        } else {
            request.property
        };

        let written = if request.target == self.targets {
            let mut offered = vec![self.targets, self.timestamp];
            offered.extend(self.text_targets);
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    AtomEnum::ATOM,
                    &offered,
                )
                .is_ok()
        } else if request.target == self.timestamp {
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    AtomEnum::INTEGER,
                    &[self.since],
                )
                .is_ok()
        } else if self.text_targets.contains(&request.target) {
            // In one piece rather than as an INCR transfer. The history's entry
            // limit is far below what fits in a request; were it ever not, this
            // fails and the request is refused.
            self.conn
                .change_property8(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    request.target,
                    &self.text,
                )
                .is_ok()
        } else {
            false
        };

        self.conn.send_event(
            false,
            request.requestor,
            EventMask::NO_EVENT,
            SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                // `NONE` tells the requestor it was refused.
                property: if written { property } else { NONE },
            },
        )?;
        self.conn.flush()?;
        Ok(())
    }
}

/// The X server's current time. Appending zero bytes to a property changes
/// nothing but still produces a `PropertyNotify`, which carries it.
fn server_time(conn: &RustConnection, window: Window, property: Atom) -> Result<Timestamp, Error> {
    conn.change_property8(PropMode::APPEND, window, property, AtomEnum::STRING, &[])?;
    conn.flush()?;
    let deadline = Instant::now() + TIMESTAMP_TIMEOUT;
    loop {
        match conn.poll_for_event()? {
            Some(Event::PropertyNotify(event)) if event.atom == property => return Ok(event.time),
            Some(_) => {}
            None if Instant::now() >= deadline => {
                return Err("the X server did not report its time".into())
            }
            None => std::thread::sleep(POLL_INTERVAL),
        }
    }
}

/// Round trips against a real X server. They need a display, so plain
/// `cargo test` skips them; run them with e.g.
/// `xvfb-run -a cargo test -- --ignored x11_`.
#[cfg(test)]
mod x_server_tests {
    use super::*;

    /// Request the clipboard as `target`. `None` if the owner refuses.
    fn request(target: &str) -> Option<(Atom, Vec<u8>, Atom)> {
        let (conn, screen) = RustConnection::connect(None).expect("these tests need an X server");
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().unwrap();
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new(),
        )
        .unwrap()
        .check()
        .unwrap();
        let atom = |name: &str| {
            let cookie = conn.intern_atom(false, name.as_bytes()).unwrap();
            cookie.reply().unwrap().atom
        };
        let (target, property) = (atom(target), atom("TEST_PROPERTY"));
        conn.convert_selection(
            window,
            atom("CLIPBOARD"),
            target,
            property,
            x11rb::CURRENT_TIME,
        )
        .unwrap();
        conn.flush().unwrap();
        loop {
            if let Event::SelectionNotify(event) = conn.wait_for_event().unwrap() {
                if event.property == NONE {
                    return None;
                }
                let value = conn
                    .get_property(true, window, property, AtomEnum::ANY, 0, u32::MAX / 4)
                    .unwrap()
                    .reply()
                    .unwrap();
                return Some((value.type_, value.value, target));
            }
        }
    }

    #[test]
    #[ignore = "needs an X server"]
    fn every_offered_name_is_answered_with_the_text() {
        let _display = crate::x11_reader::lock_test_display();
        // Larger than a request without the BIG-REQUESTS extension.
        let text = "žluťoučký kůň ".repeat(40_000);
        set_text(&text).unwrap();

        let (_, offered, _) = request("TARGETS").unwrap();
        let offered = offered.len() / 4;
        assert_eq!(
            offered,
            TEXT_TARGETS.len() + 2,
            "a name the loop below misses"
        );
        for name in TEXT_TARGETS {
            let (type_, bytes, target) = request(name).expect(name);
            assert_eq!(type_, target);
            assert!(bytes == text.as_bytes(), "wrong text for {name}");
        }
        assert!(request("TIMESTAMP").is_some());
        assert!(request("image/png").is_none());
    }

    #[test]
    #[ignore = "needs an X server"]
    fn a_later_item_replaces_the_earlier_one() {
        let _display = crate::x11_reader::lock_test_display();
        set_text("first").unwrap();
        set_text("second").unwrap();
        assert_eq!(request("UTF8_STRING").unwrap().1, b"second");
    }
}
