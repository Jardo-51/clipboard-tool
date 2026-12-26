//! Presses Ctrl+V through the XDG **RemoteDesktop** portal.
//!
//! GNOME and KDE let a program send keystrokes to others only with the user's
//! permission. XTEST through XWayland asks for it too, but can't have it
//! remembered: the dialog comes back once no paste has happened for a while.
//! The portal hands out a token with the permission, and a session started with
//! that token needs no dialog, so the user is asked once.
//!
//! The session only exists for the duration of a paste. Desktops show an
//! indicator while one is open, and GNOME ends it when the screen is locked.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ashpd::desktop::remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::PersistMode;
use ashpd::enumflags2::BitFlags;

/// XKB keysyms of the paste shortcut. Keysyms rather than key codes, so it is
/// Ctrl+V whatever key the layout has the V on, provided it has one. See
/// [`layout_has_v`] for those that don't.
const CONTROL_L: i32 = 0xffe3;
const LOWERCASE_V: i32 = 0x76;
/// The evdev code of the key with the V on a US keyboard.
const KEY_V: i32 = 47;

/// A session that takes longer than this to start had a dialog in the way.
const DIALOG_THRESHOLD: Duration = Duration::from_secs(1);
/// How long to wait after a dialog for the focus to return to the target window.
const DIALOG_FOCUS_DELAY: Duration = Duration::from_millis(300);
/// How long to keep the session open after the keystroke, so that it isn't
/// closed before the keystroke has been delivered.
const INPUT_GRACE: Duration = Duration::from_millis(150);

#[derive(Debug)]
pub enum PortalError {
    /// The desktop has no such portal. Another way to send keys may work.
    Unavailable(String),
    /// The portal is there, but the keystroke wasn't sent, e.g. because the
    /// user refused.
    Failed(String),
}

/// Held for the whole paste, which can wait for the user to answer a dialog.
static IN_PROGRESS: Mutex<()> = Mutex::new(());

/// Press Ctrl+V in the focused window. Blocks until it is done, including while
/// the desktop asks the user for permission.
pub fn press_paste() -> Result<(), PortalError> {
    // A second item picked meanwhile is on the clipboard already, so the paste
    // that is waiting will insert that one. Asking twice would be pointless.
    let Ok(_in_progress) = IN_PROGRESS.try_lock() else {
        return Err(PortalError::Failed(
            "an earlier paste is still waiting for permission".into(),
        ));
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| PortalError::Failed(format!("could not start async runtime: {e}")))?
        .block_on(run())
}

async fn run() -> Result<(), PortalError> {
    let unavailable = |e: &dyn std::fmt::Display| PortalError::Unavailable(e.to_string());
    let failed = |e: ashpd::Error| PortalError::Failed(e.to_string());

    // A connection of its own: the one `ashpd` shares is tied to the runtime
    // that first used it, which is the hotkey listener's.
    let connection = zbus::Connection::session()
        .await
        .map_err(|e| unavailable(&e))?;
    // The permission is stored under the app's ID. Without one it still works
    // for this paste, so a failure isn't fatal.
    if let Ok(app_id) = crate::desktop_entry::APP_ID.parse() {
        let _ = ashpd::register_host_app_with_connection(connection.clone(), app_id).await;
    }
    let portal = RemoteDesktop::with_connection(connection)
        .await
        .map_err(|e| unavailable(&e))?;
    let devices = portal
        .available_device_types()
        .await
        .map_err(|e| unavailable(&e))?;
    if !devices.contains(DeviceType::Keyboard) {
        return Err(PortalError::Unavailable("it offers no keyboard".into()));
    }

    let session = portal
        .create_session(Default::default())
        .await
        .map_err(failed)?;
    let token = load_token();
    portal
        .select_devices(
            &session,
            SelectDevicesOptions::default()
                .set_devices(BitFlags::from(DeviceType::Keyboard))
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(token.as_deref()),
        )
        .await
        .map_err(failed)?;

    let started = Instant::now();
    let granted = portal
        .start(&session, None, Default::default())
        .await
        .and_then(|request| request.response())
        .map_err(failed)?;
    // Each token is good for one session, which comes with the next one.
    if let Some(token) = granted.restore_token() {
        save_token(token);
    }
    if !granted.devices().contains(DeviceType::Keyboard) {
        return Err(PortalError::Failed(
            "keyboard access was not allowed".into(),
        ));
    }
    if started.elapsed() > DIALOG_THRESHOLD {
        tokio::time::sleep(DIALOG_FOCUS_DELAY).await;
    }

    // If this can't be told, assume the common case.
    let by_keysym = layout_has_v().unwrap_or(true);
    let ctrl =
        |state| portal.notify_keyboard_keysym(&session, CONTROL_L, state, Default::default());
    let mut result = ctrl(KeyState::Pressed).await;
    for state in [KeyState::Pressed, KeyState::Released] {
        let sent = if by_keysym {
            portal
                .notify_keyboard_keysym(&session, LOWERCASE_V, state, Default::default())
                .await
        } else {
            portal
                .notify_keyboard_keycode(&session, KEY_V, state, Default::default())
                .await
        };
        // Carry on after an error, so that Ctrl is never left pressed.
        result = result.and(sent);
    }
    result = result.and(ctrl(KeyState::Released).await);
    tokio::time::sleep(INPUT_GRACE).await;
    let _ = session.close().await;
    result.map_err(failed)
}

/// Whether the active keyboard layout has a V. Non-Latin ones don't, and GNOME
/// then drops the keysym without reporting an error. The key code works on
/// those: it is what a real Ctrl+V sends there, and programs expect it.
///
/// The X server knows the layout because the popup, an X11 window, has just had
/// the keyboard focus.
fn layout_has_v() -> Result<bool, Box<dyn std::error::Error>> {
    use x11rb::protocol::xkb::{ConnectionExt as _, MapPart, ID};

    let device = ID::USE_CORE_KBD.into();
    let (conn, _) = x11rb::connect(None)?;
    conn.xkb_use_extension(1, 0)?.reply()?;
    let group = usize::from(u8::from(conn.xkb_get_state(device)?.reply()?.group));
    let map = conn
        .xkb_get_map(
            device,
            MapPart::KEY_SYMS,
            MapPart::from(0u16),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0u16.into(),
            0,
            0,
            0,
            0,
            0,
            0,
        )?
        .reply()?;
    let keys = map.map.syms_rtrn.ok_or("no keysyms in the reply")?;
    Ok(keys.iter().any(|key| {
        let mut groups = key.syms.chunks(usize::from(key.width).max(1));
        // A key with fewer groups than there are layouts repeats them.
        let count = groups.len().max(1);
        groups
            .nth(group % count)
            .is_some_and(|syms| syms.contains(&(LOWERCASE_V as u32)))
    }))
}

fn token_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("clipboard-tool").join("paste-permission"))
}

fn load_token() -> Option<String> {
    let token = std::fs::read_to_string(token_path()?).ok()?;
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// Losing the token only means being asked again, so failures are reported and
/// otherwise ignored.
fn save_token(token: &str) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let Some(path) = token_path() else {
        return;
    };
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)?
            .write_all(token.as_bytes())
    };
    if let Err(e) = write() {
        eprintln!(
            "paste: cannot save the permission to {} ({e}); the desktop will ask again",
            path.display()
        );
    }
}
