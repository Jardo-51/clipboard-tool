//! Input-injection backend: place text on the clipboard and synthesize a
//! paste (Ctrl+V, or Cmd+V on macOS) into whatever window currently has focus.

use std::time::Duration;

use enigo::{Direction, Enigo, Key, Keyboard, Settings};

/// Paste modifier: Command on macOS, Control everywhere else.
#[cfg(target_os = "macos")]
const PASTE_MODIFIER: Key = Key::Meta;
#[cfg(not(target_os = "macos"))]
const PASTE_MODIFIER: Key = Key::Control;

/// Modifiers released before the paste is synthesized — every modifier except
/// [`PASTE_MODIFIER`].
///
/// The user may still be physically holding part of the hotkey when this runs:
/// the popup hides and pastes after `FOCUS_RETURN_DELAY` (120ms), comfortably
/// inside a normal keypress. A `Shift` left down turns our `Ctrl+V` into
/// `Ctrl+Shift+V`, which is a *different* command in GNOME Terminal, Konsole,
/// VS Code and most browsers — so nothing gets pasted, and the synthesis
/// reports success because it did exactly what it was told.
#[cfg(target_os = "macos")]
const STRAY_MODIFIERS: [Key; 3] = [Key::Shift, Key::Alt, Key::Control];
#[cfg(not(target_os = "macos"))]
const STRAY_MODIFIERS: [Key; 3] = [Key::Shift, Key::Alt, Key::Meta];

/// How long to keep the input backend open after issuing the keystroke, so it
/// isn't torn down before the keystroke has been delivered.
const INPUT_GRACE: Duration = Duration::from_millis(150);

pub trait InputInjector: Send + Sync {
    /// Put `text` on the clipboard and paste it into the focused window.
    ///
    /// The clipboard is always set first, so even if key synthesis fails
    /// (e.g. a restricted Wayland compositor) the value is available for the
    /// user to paste manually — the caller surfaces that as a hint.
    fn paste(&self, text: &str) -> Result<(), String>;
}

/// Cross-platform backend: `enigo` for the keystrokes, and for the clipboard
/// `arboard`, or [`crate::x11_owner`] on Linux.
///
/// `enigo` picks its own transport when [`Enigo::new`] runs, so there is no
/// session branching to do here: we build it with the `wayland` feature on top
/// of the default `x11rb`, and it tries the wlroots virtual-keyboard protocol
/// first, then X11/XTEST. libei is *not* compiled in (that would need enigo's
/// `libei_tokio` feature), so GNOME and KDE, which don't implement
/// `zwp_virtual_keyboard_manager_v1`, get XTEST through XWayland. Recent GNOME
/// versions ask the user to allow that on the first paste of a login session.
/// The keystroke is lost without an error if they refuse, and the user is left
/// to press Ctrl+V themselves.
pub struct EnigoInjector;

impl InputInjector for EnigoInjector {
    fn paste(&self, text: &str) -> Result<(), String> {
        // 1. Set the clipboard.
        set_clipboard(text)?;

        // 2. Synthesize the paste shortcut into the focused window.
        let mut enigo = Enigo::new(&Settings::default())
            .map_err(|e| format!("input backend unavailable: {e}"))?;

        // Drop any modifier the user is still holding from the hotkey, so the
        // target sees exactly the paste shortcut. Releasing a modifier that
        // isn't down is a no-op.
        for modifier in STRAY_MODIFIERS {
            let _ = enigo.key(modifier, Direction::Release);
        }

        enigo
            .key(PASTE_MODIFIER, Direction::Press)
            .map_err(|e| e.to_string())?;
        let v = enigo.key(Key::Unicode('v'), Direction::Click);
        // Always release the modifier, even if the 'v' click failed, so we
        // never leave Ctrl/Cmd stuck down.
        let _ = enigo.key(PASTE_MODIFIER, Direction::Release);
        v.map_err(|e| e.to_string())?;

        // 3. Don't close the input backend right behind the keystroke.
        std::thread::sleep(INPUT_GRACE);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn set_clipboard(text: &str) -> Result<(), String> {
    crate::x11_owner::set_text(text).map_err(|e| format!("failed to set clipboard: {e}"))
}

#[cfg(not(target_os = "linux"))]
fn set_clipboard(text: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .map_err(|e| format!("clipboard unavailable: {e}"))?
        .set_text(text.to_owned())
        .map_err(|e| format!("failed to set clipboard: {e}"))
}
