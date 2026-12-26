//! The `.desktop` file that gives this app an identity on Linux desktops.
//!
//! The GlobalShortcuts portal files a shortcut under the application that asked
//! for it, and GNOME refuses the request outright ("An app id is required")
//! when it can't tell which one that is. An unsandboxed process can name itself
//! through the portal's host registry, but the registry only accepts an ID that
//! has a matching `<id>.desktop` in an applications directory. A binary that is
//! run straight from a build directory has nothing installed there, so the app
//! writes the entry itself.
//!
//! This is separate from the login item in `~/.config/autostart`, which
//! [`crate::autostart`] manages and which the registry doesn't look at.

use std::path::{Path, PathBuf};

/// Application ID, and the stem of the desktop file's name. Desktops store the
/// user's shortcut under it, so changing it makes them ask for it again.
pub const APP_ID: &str = "io.github.jardo_51.ClipboardTool";

/// Make sure the desktop entry exists and launches the current executable.
/// Returns whether the file had to be written.
pub fn ensure_installed() -> Result<bool, String> {
    let dir = dirs::data_dir()
        .ok_or("no user data directory")?
        .join("applications");
    install_into(&dir, &crate::autostart::exe_path()?)
}

fn install_into(dir: &Path, exe: &Path) -> Result<bool, String> {
    let path: PathBuf = dir.join(format!("{APP_ID}.desktop"));
    let contents = render(&exe.to_string_lossy());

    // Compared rather than only checked for existence: an entry whose `Exec`
    // points at an executable that has since moved is treated as not installed.
    if std::fs::read_to_string(&path).is_ok_and(|current| current == contents) {
        return Ok(false);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    std::fs::write(&path, contents).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(true)
}

/// The entry must stay visible, i.e. without `NoDisplay`: GNOME Settings lists
/// only visible apps, and the app's page there is where its shortcut is changed.
fn render(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Clipboard Tool\n\
         Comment=Clipboard history manager\n\
         Exec={}\n\
         Icon=edit-paste\n\
         Terminal=false\n",
        quote_exec(exe)
    )
}

/// Quote a path for the `Exec` key. Two layers of escaping apply: the quoted
/// argument's own, and the one for any string value in a desktop file, which
/// doubles every backslash again. `%` introduces a field code unless doubled.
fn quote_exec(arg: &str) -> String {
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '\\' => out.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                out.push_str(r"\\");
                out.push(c);
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_id_is_accepted_by_the_portal_bindings() {
        assert!(APP_ID.parse::<ashpd::AppID>().is_ok());
    }

    #[test]
    fn exec_path_is_quoted_and_escaped() {
        assert_eq!(quote_exec("/opt/my app/ct"), r#""/opt/my app/ct""#);
        assert_eq!(quote_exec("/a%b"), r#""/a%%b""#);
        assert_eq!(quote_exec("/a$b"), r#""/a\\$b""#);
        assert_eq!(quote_exec(r"/a\b"), r#""/a\\\\b""#);
    }

    #[test]
    fn entry_is_written_once_and_follows_the_executable() {
        let dir = std::env::temp_dir().join(format!("clipboard-tool-entry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let apps = dir.join("applications");

        // The directory doesn't have to exist beforehand.
        assert_eq!(install_into(&apps, Path::new("/old/ct")), Ok(true));
        assert_eq!(install_into(&apps, Path::new("/old/ct")), Ok(false));
        // A moved executable leaves a stale `Exec`, so the entry is rewritten.
        assert_eq!(install_into(&apps, Path::new("/new/ct")), Ok(true));
        let written = std::fs::read_to_string(apps.join(format!("{APP_ID}.desktop"))).unwrap();
        assert!(written.contains("Exec=\"/new/ct\"\n"));
        assert!(!written.contains("NoDisplay"));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
