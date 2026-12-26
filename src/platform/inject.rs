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

/// Backend for Wayland sessions: the RemoteDesktop portal where the desktop has
/// one (GNOME, KDE), which asks the user for permission once, and otherwise
/// `enigo` (wlroots compositors have a virtual-keyboard protocol instead).
#[cfg(target_os = "linux")]
pub struct PortalInjector;

#[cfg(target_os = "linux")]
impl InputInjector for PortalInjector {
    fn paste(&self, text: &str) -> Result<(), String> {
        use super::portal::{press_paste, PortalError};

        set_clipboard(text)?;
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
    fn paste(&self, text: &str) -> Result<(), String> {
        set_clipboard(text)?;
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
    let v = enigo.key(Key::Unicode('v'), Direction::Click);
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
