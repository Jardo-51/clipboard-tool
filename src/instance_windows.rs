//! Keeps the app to one instance per login session (Windows counterpart of
//! `instance.rs`).
//!
//! One named event does both jobs. Whoever creates it is the first instance, and
//! signaling it asks that instance to open its popup. Windows destroys the event
//! along with the last handle to it, so it can't be left over from a crash.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{
    GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading::{
    CreateEventExW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE,
    SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

/// `Local\` scopes the name to the login session, as is the clipboard.
const EVENT_NAME: &str = r"Local\io.github.jardo_51.ClipboardTool.show";

/// Who may use the event: full access for the system and administrators, and
/// `EVENT_MODIFY_STATE | SYNCHRONIZE` for whoever is logged in.
///
/// By default an event made by an elevated process is closed to the same user's
/// normal ones, so a normal launch couldn't signal an instance that runs as
/// administrator.
const EVENT_ACCESS: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x100002;;;IU)";

pub enum Claim {
    /// This is the only instance, as long as the value is kept.
    First(Instance),
    /// Another one runs, and was asked to open its popup if it let us.
    AlreadyRunning,
}

pub struct Instance {
    event: OwnedHandle,
}

/// Claim to be the only instance. An error means it couldn't be determined, in
/// which case starting anyway beats not starting.
pub fn claim() -> Result<Claim, String> {
    claim_named(EVENT_NAME).map_err(|e| e.to_string())
}

fn claim_named(name: &str) -> std::io::Result<Claim> {
    let (event, existed) = match create_event(name, EVENT_ACCESS) {
        Ok(created) => created,
        // It exists, but isn't ours to signal. Two instances would overwrite
        // each other's history, so not opening the popup is the lesser evil.
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            return Ok(Claim::AlreadyRunning);
        }
        Err(e) => return Err(e),
    };
    if !existed {
        return Ok(Claim::First(Instance { event }));
    }

    // Windows lets only the program the user just started take the focus, which
    // is this one. Pass that on, so the popup can have it. Best effort.
    // SAFETY: no preconditions.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    // SAFETY: `event` is a valid event handle.
    if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Claim::AlreadyRunning)
}

/// Create the event, or open it if it exists, which the returned flag tells.
/// `access` (in SDDL) only applies to a new one.
fn create_event(name: &str, access: &str) -> std::io::Result<(OwnedHandle, bool)> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (name, access) = (wide(name), wide(access));

    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `access` is NUL-terminated, and `descriptor` valid for writes.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            access.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };

    // Auto-reset and initially unsignaled. A signal sent before the first
    // instance waits for it isn't lost: the event stays set until then.
    // Asks only for the rights that `EVENT_ACCESS` gives to everyone logged in.
    // SAFETY: `name` is NUL-terminated, and it and `attributes` outlive the call.
    let handle = unsafe {
        CreateEventExW(
            &attributes,
            name.as_ptr(),
            0,
            EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
        )
    };
    // Set on success too, so read it before anything else can change it.
    // SAFETY: no preconditions.
    let error = unsafe { GetLastError() };
    // SAFETY: allocated by the conversion above, and not used anymore.
    unsafe { LocalFree(descriptor) };
    if handle.is_null() {
        return Err(std::io::Error::from_raw_os_error(error as i32));
    }
    // SAFETY: a valid handle that nothing else owns.
    let event = unsafe { OwnedHandle::from_raw_handle(handle) };
    Ok((event, error == ERROR_ALREADY_EXISTS))
}

impl Instance {
    /// Call `on_launch` each time the app is launched again.
    pub fn spawn_listener<F>(self, on_launch: F)
    where
        F: Fn() + Send + 'static,
    {
        std::thread::spawn(move || {
            // SAFETY: `self` keeps the handle open.
            while unsafe { WaitForSingleObject(self.event.as_raw_handle(), INFINITE) }
                == WAIT_OBJECT_0
            {
                on_launch();
            }
            eprintln!("instance: stopped listening for further launches");
            // Still the only instance, so don't close the event.
            std::mem::forget(self);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_second_launch_notifies_the_first() {
        let name = format!(r"Local\clipboard-tool-test-{}", std::process::id());

        let Claim::First(first) = claim_named(&name).unwrap() else {
            panic!("nothing else runs, yet the claim failed");
        };
        // Before the first instance listens: it is told once it does.
        assert!(matches!(claim_named(&name).unwrap(), Claim::AlreadyRunning));

        let (tx, rx) = std::sync::mpsc::channel();
        first.spawn_listener(move || tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the launch during startup was lost");

        assert!(matches!(claim_named(&name).unwrap(), Claim::AlreadyRunning));
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the first instance was not told");
    }

    #[test]
    fn an_instance_that_cannot_be_signaled_still_counts() {
        let name = format!(r"Local\clipboard-tool-test-denied-{}", std::process::id());
        // An empty access list: nobody may open it.
        let (_event, existed) = create_event(&name, "D:").unwrap();
        assert!(!existed);
        assert!(matches!(claim_named(&name).unwrap(), Claim::AlreadyRunning));
    }

    #[test]
    fn the_claim_ends_with_the_instance() {
        let name = format!(r"Local\clipboard-tool-test-end-{}", std::process::id());
        let first = claim_named(&name).unwrap();
        assert!(matches!(first, Claim::First(_)));
        drop(first);
        assert!(matches!(claim_named(&name).unwrap(), Claim::First(_)));
    }
}
