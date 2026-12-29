//! Platform abstraction for OS integration that differs across Linux
//! (X11/Wayland), Windows, and macOS.
//!
//! The input-injection trait is intentionally object-safe and `Send + Sync` so
//! a single boxed instance can live in the shared app state and be called from
//! a background thread (injection must happen off the UI thread, after the
//! popup has yielded focus).

mod inject;
#[cfg(target_os = "linux")]
mod portal;

#[cfg(windows)]
pub use inject::holds_own_text;
pub use inject::{set_clipboard, InputInjector};

/// Build the input injector appropriate for the current OS/session.
///
/// Desktops that guard synthetic input with a permission (GNOME, KDE) get the
/// portal-based backend, which falls back to `enigo` where there is no such
/// portal. `enigo` itself selects between the Wayland virtual-keyboard protocol
/// and X11 at runtime.
pub fn default_injector() -> Box<dyn InputInjector> {
    #[cfg(target_os = "linux")]
    if detect_session() == SessionType::Wayland {
        return Box::new(inject::PortalInjector);
    }
    Box::new(inject::EnigoInjector)
}

/// Detected Linux session type, used to pick backends. Harmless on non-Linux
/// (always returns [`SessionType::Other`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    X11,
    Wayland,
    Other,
}

/// Whether the popup has to be an X11 window even though the session isn't X11.
///
/// The popup hides, reappears centered above the other windows and takes the
/// focus. A regular Wayland window can do none of that: the protocol has no
/// request for it, and winit's `set_visible`, `set_window_level`, `focus_window`
/// and `set_outer_position` do nothing there. The "hidden" popup then stays on
/// screen as a black rectangle, and opening it paints it wherever it is in the
/// stack. XWayland windows can do all of it, so use one whenever an X server is
/// available. Without one the native Wayland window is still better than none.
///
/// Connects to the X server to find out: once told to use X11, winit doesn't fall
/// back to Wayland, and a set `DISPLAY` can be stale or refuse the connection.
#[cfg(target_os = "linux")]
pub fn popup_needs_x11() -> bool {
    detect_session() == SessionType::Wayland && x11rb::connect(None).is_ok()
}

pub fn detect_session() -> SessionType {
    // `XDG_SESSION_TYPE` is the primary signal; `WAYLAND_DISPLAY` is a fallback
    // for environments that don't set it.
    match std::env::var("XDG_SESSION_TYPE").ok().as_deref() {
        Some("wayland") => SessionType::Wayland,
        Some("x11") => SessionType::X11,
        _ => {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                SessionType::Wayland
            } else if std::env::var_os("DISPLAY").is_some() {
                SessionType::X11
            } else {
                SessionType::Other
            }
        }
    }
}
