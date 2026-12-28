//! Tells whether the program that filled the Windows clipboard asks clipboard
//! managers not to record the contents, as password managers do.
//!
//! The formats are described in
//! <https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats#cloud-clipboard-and-clipboard-history-formats>.

use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

/// Its presence is enough, whatever the data.
const EXCLUDE_FORMAT: &str = "ExcludeClipboardContentFromMonitorProcessing";
/// A `DWORD`: 0 keeps the contents out of the clipboard history.
const HISTORY_FORMAT: &str = "CanIncludeInClipboardHistory";

/// Whether the current contents are marked as not to be recorded.
///
/// Fails with [`arboard::Error::ClipboardOccupied`] if that takes opening the
/// clipboard and another program has it open.
pub fn is_marked_private() -> Result<bool, arboard::Error> {
    if is_available(format_id(EXCLUDE_FORMAT)) {
        return Ok(true);
    }
    let history = format_id(HISTORY_FORMAT);
    // Hardly any copy has it, so mostly the clipboard needn't be opened.
    if !is_available(history) {
        return Ok(false);
    }

    // SAFETY: no preconditions; closed below.
    if unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
        return Err(arboard::Error::ClipboardOccupied);
    }
    // Something else may have been copied since the check above.
    let private = is_available(history) && forbids_history(read_dword(history));
    // SAFETY: opened above.
    unsafe { CloseClipboard() };
    Ok(private)
}

/// Decide by the value of [`HISTORY_FORMAT`]. One that can't be read counts as a
/// no: programs add the format to keep something out.
fn forbids_history(value: Option<u32>) -> bool {
    value.unwrap_or(0) == 0
}

/// The id of a named format, the same in every program. 0 if it failed, which is
/// no valid format and so never available.
fn format_id(name: &str) -> u32 {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: `name` is NUL-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

fn is_available(format: u32) -> bool {
    // SAFETY: no preconditions.
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

/// Read a `DWORD` from the clipboard, which the caller has open.
fn read_dword(format: u32) -> Option<u32> {
    // SAFETY: the clipboard is open, so the memory behind the handle stays valid.
    // It is only read while locked, and only if it is large enough.
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() || GlobalSize(handle) < size_of::<u32>() {
            return None;
        }
        let data = GlobalLock(handle);
        if data.is_null() {
            return None;
        }
        let value = data.cast::<u32>().read_unaligned();
        GlobalUnlock(handle);
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_nonzero_value_allows_the_history() {
        assert!(forbids_history(Some(0)));
        assert!(!forbids_history(Some(1)));
        assert!(forbids_history(None));
    }
}
