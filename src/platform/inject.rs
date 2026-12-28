//! Pasting in two steps: place text on the clipboard, then synthesize a paste
//! (Ctrl+V, or Cmd+V on macOS) into whatever window currently has focus.

#[cfg(windows)]
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
#[cfg(not(target_os = "linux"))]
use std::time::Instant;

use enigo::{Direction, Enigo, Key, Keyboard, Settings};

/// Paste modifier: Command on macOS, Control everywhere else.
#[cfg(target_os = "macos")]
const PASTE_MODIFIER: Key = Key::Meta;
#[cfg(not(target_os = "macos"))]
const PASTE_MODIFIER: Key = Key::Control;

/// The key pressed together with [`PASTE_MODIFIER`].
///
/// On Windows this is the virtual key, which exists in every keyboard layout.
/// `enigo` looks `Unicode('v')` up in the current layout, and types a plain "v"
/// if the layout has none (Cyrillic, Greek).
#[cfg(target_os = "windows")]
const PASTE_KEY: Key = Key::V;
#[cfg(not(target_os = "windows"))]
const PASTE_KEY: Key = Key::Unicode('v');

/// Modifiers released before the paste is synthesized — every modifier except
/// [`PASTE_MODIFIER`].
///
/// The user may still be physically holding part of the hotkey when this runs.
/// The popup waits for the release of those it can see before it hides, but it
/// can't see Super on Linux, and another can be pressed in the meantime. A
/// `Shift` left down turns our `Ctrl+V` into `Ctrl+Shift+V`, which is a
/// *different* command in GNOME Terminal, Konsole, VS Code and most browsers —
/// so nothing gets pasted, and the synthesis reports success because it did
/// exactly what it was told.
#[cfg(target_os = "macos")]
const STRAY_MODIFIERS: [Key; 3] = [Key::Shift, Key::Alt, Key::Control];
#[cfg(not(target_os = "macos"))]
const STRAY_MODIFIERS: [Key; 3] = [Key::Shift, Key::Alt, Key::Meta];

/// How long to keep the input backend open after issuing the keystroke, so it
/// isn't torn down before the keystroke has been delivered.
const INPUT_GRACE: Duration = Duration::from_millis(150);

pub trait InputInjector: Send + Sync {
    /// Press the paste shortcut in the focused window.
    ///
    /// The item is on the clipboard by then (see [`set_clipboard`]), so even if
    /// this fails (e.g. a restricted Wayland compositor) the user can paste it
    /// manually — the caller surfaces that as a hint.
    fn press_paste(&self) -> Result<(), String>;
}

/// Backend for Wayland sessions: the RemoteDesktop portal where the desktop has
/// one (GNOME, KDE), which asks the user for permission once, and otherwise
/// `enigo` (wlroots compositors have a virtual-keyboard protocol instead).
#[cfg(target_os = "linux")]
pub struct PortalInjector;

#[cfg(target_os = "linux")]
impl InputInjector for PortalInjector {
    fn press_paste(&self) -> Result<(), String> {
        use super::portal::{press_paste, PortalError};

        match press_paste() {
            Ok(()) => Ok(()),
            Err(PortalError::Failed(e)) => Err(e),
            Err(PortalError::Unavailable(e)) => press_paste_with_enigo()
                .map_err(|enigo| format!("{enigo}; no RemoteDesktop portal either: {e}")),
        }
    }
}

/// Backend for everything else, using `enigo` for the keystrokes.
pub struct EnigoInjector;

impl InputInjector for EnigoInjector {
    fn press_paste(&self) -> Result<(), String> {
        press_paste_with_enigo()
    }
}

/// `enigo` picks its own transport: built with the `wayland` feature on top of
/// the default `x11rb`, it tries the wlroots virtual-keyboard protocol first,
/// then X11/XTEST.
fn press_paste_with_enigo() -> Result<(), String> {
    let mut enigo =
        Enigo::new(&Settings::default()).map_err(|e| format!("input backend unavailable: {e}"))?;

    // Drop any modifier the user is still holding from the hotkey, so the
    // target sees exactly the paste shortcut. Releasing a modifier that
    // isn't down is a no-op.
    for modifier in STRAY_MODIFIERS {
        let _ = enigo.key(modifier, Direction::Release);
    }

    enigo
        .key(PASTE_MODIFIER, Direction::Press)
        .map_err(|e| e.to_string())?;
    let v = enigo.key(PASTE_KEY, Direction::Click);
    // Always release the modifier, even if the 'v' click failed, so we
    // never leave Ctrl/Cmd stuck down.
    let _ = enigo.key(PASTE_MODIFIER, Direction::Release);
    v.map_err(|e| e.to_string())?;

    // Don't close the input backend right behind the keystroke.
    std::thread::sleep(INPUT_GRACE);
    Ok(())
}

/// Put `text` on the clipboard: through [`crate::x11_owner`] on Linux, `arboard`
/// elsewhere.
///
/// Call this while the popup still has the focus: KWin ignores a clipboard taken
/// by an X11 program unless an X11 window is active (5.27, and still 6.0.0), and
/// Ctrl+V in a Wayland window then pastes what was there before.
#[cfg(target_os = "linux")]
pub fn set_clipboard(text: &str) -> Result<(), String> {
    crate::x11_owner::set_text(text).map_err(|e| format!("failed to set clipboard: {e}"))
}

#[cfg(not(target_os = "linux"))]
pub fn set_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    retry_while_occupied(OCCUPIED_TIMEOUT, || clipboard.set_text(text))
        .map_err(|e| format!("failed to set clipboard: {e}"))?;
    #[cfg(windows)]
    OWN_SEQUENCE.store(sequence_number(), Ordering::SeqCst);
    Ok(())
}

/// How long to keep trying while another program has the clipboard open. Giving up
/// means that nothing is pasted, but this blocks the UI thread, so it is shorter
/// than what the watcher allows itself.
#[cfg(not(target_os = "linux"))]
const OCCUPIED_TIMEOUT: Duration = Duration::from_millis(300);

/// Repeat `attempt` until it gets hold of the clipboard or `timeout` is over.
/// There is no pause in between: `arboard` itself waits about 25 ms before it
/// reports the clipboard as occupied.
#[cfg(not(target_os = "linux"))]
fn retry_while_occupied<T>(
    timeout: Duration,
    mut attempt: impl FnMut() -> Result<T, arboard::Error>,
) -> Result<T, arboard::Error> {
    let started = Instant::now();
    loop {
        match attempt() {
            Err(arboard::Error::ClipboardOccupied) if started.elapsed() < timeout => {}
            result => return result,
        }
    }
}

/// The clipboard's sequence number after the last [`set_clipboard`]. 0 before the
/// first one.
#[cfg(windows)]
static OWN_SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// Whether the clipboard still holds what [`set_clipboard`] put there. Doesn't
/// open the clipboard.
#[cfg(windows)]
pub fn holds_own_text() -> bool {
    let own = OWN_SEQUENCE.load(Ordering::SeqCst);
    own != 0 && own == sequence_number()
}

/// Windows increments it with every change of the clipboard. 0 if this process
/// may not access the clipboard.
#[cfg(windows)]
fn sequence_number() -> u32 {
    // SAFETY: no preconditions.
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use super::*;
    use arboard::Error;

    #[test]
    fn an_occupied_clipboard_is_tried_again() {
        let mut attempts = 0;
        let result = retry_while_occupied(Duration::from_secs(60), || {
            attempts += 1;
            if attempts < 3 {
                Err(Error::ClipboardOccupied)
            } else {
                Ok(())
            }
        });
        assert!(result.is_ok());
        assert_eq!(attempts, 3);
    }

    #[test]
    fn a_clipboard_that_stays_occupied_is_given_up() {
        let result: Result<(), _> =
            retry_while_occupied(Duration::from_millis(20), || Err(Error::ClipboardOccupied));
        assert!(matches!(result, Err(Error::ClipboardOccupied)));
    }

    #[test]
    fn other_errors_are_not_tried_again() {
        let mut attempts = 0;
        let result: Result<(), _> = retry_while_occupied(Duration::from_secs(60), || {
            attempts += 1;
            Err(Error::ContentNotAvailable)
        });
        assert!(matches!(result, Err(Error::ContentNotAvailable)));
        assert_eq!(attempts, 1);
    }
}

/// Presses real keys, so it is ignored by default and needs an unlocked desktop.
/// Run it with `cargo test -- --ignored windows_`. It checks that its own window
/// has the focus before it presses anything.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::time::Instant;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn pump(duration: Duration) {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            // SAFETY: `msg` is valid for writes, and dispatched as received.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn text_of(window: HWND) -> String {
        let mut buf = [0u16; 256];
        // SAFETY: `buf` is as long as stated.
        let len = unsafe { GetWindowTextW(window, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..len as usize])
    }

    #[test]
    #[ignore = "presses keys on the real desktop"]
    fn windows_paste_reaches_the_focused_window() {
        // A bare text box as a window of its own.
        // SAFETY: the strings are NUL-terminated and outlive the call.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_POPUP | WS_BORDER | WS_VISIBLE,
                100,
                100,
                300,
                60,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!window.is_null());
        // SAFETY: a window of this thread.
        unsafe { SetForegroundWindow(window) };
        pump(Duration::from_millis(300));

        let before = arboard::Clipboard::new().unwrap().get_text().ok();
        set_clipboard("pasted žluťoučký 🗑").unwrap();
        // Right before the keys are pressed: they go to whatever has the focus.
        // SAFETY: no preconditions.
        let focused = unsafe { GetForegroundWindow() } == window;
        let pressed = focused.then(|| EnigoInjector.press_paste());
        pump(Duration::from_millis(300));
        let text = text_of(window);

        // SAFETY: a window of this thread.
        unsafe { DestroyWindow(window) };
        if let Some(before) = before {
            set_clipboard(&before).unwrap();
        }
        assert!(focused, "the test window didn't get the focus");
        pressed.unwrap().unwrap();
        assert_eq!(text, "pasted žluťoučký 🗑");
    }
}
