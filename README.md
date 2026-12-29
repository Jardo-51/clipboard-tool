# clipboard-tool

Light-weight, cross-platform clipboard **history** manager written in Rust.

It runs quietly in the background, records everything you copy, and on a global
hotkey (**Ctrl+Shift+V** by default) pops up a small centered menu of recent
items. Navigate with the **arrow keys**, press **Enter**, and the selected item
is pasted into whatever window you were using. Each row also carries a **star**
and a **trash** icon: the star pins the item to the top of the list, the trash
drops it.

- **Cross-platform**: Linux (X11 + Wayland), Windows, macOS
- **Favorites**: starred items stay pinned above the rolling history and are
  never evicted to make room for new copies
- **Resource-efficient**: native binary, no runtime/GC, size-optimized release
  profile, event-driven (idle at rest)
- **Configurable** hotkey, history size, and persistence
- **Starts on login** (optional) and lives in the system tray

## How it works

| Concern | Implementation |
|---|---|
| Clipboard watch | `clipboard-master` |
| Clipboard read | `x11rb` on Linux (one requestor window for the life of the process), `arboard` elsewhere |
| Clipboard write | `x11rb` on Linux, `arboard` elsewhere |
| Popup UI | `egui`/`eframe` (one small native window) |
| Global hotkey | `global-hotkey` (X11/Windows/macOS) or the XDG GlobalShortcuts portal via `ashpd` (Wayland) |
| Paste injection | clipboard write + Ctrl/Cmd+V through `enigo`, or the XDG RemoteDesktop portal via `ashpd` (Wayland) |
| Autostart | `auto-launch` |
| Tray | `tray-icon` |

## Platform support

| Feature | X11 | Wayland (KDE / GNOME 48+) | Wayland (wlroots: Sway/Hyprland) | Windows | macOS |
|---|---|---|---|---|---|
| Global hotkey | ✅ | ✅ portal⁵ | ⚠️ use tray "Show history" | ✅ | ✅¹ |
| Clipboard history | ✅ | ✅ | ✅ | ✅ | ✅ |
| Auto-paste | ✅ | ⚠️ needs permission² | ✅ virtual keyboard | ✅ | ✅¹ |
| Autostart | ✅ | ✅ | ✅ | ✅ | ✅ |
| Tray icon | ✅³ | ✅³ | ✅³ | ✅ | ⏳⁴ |

¹ macOS requires granting **Accessibility** permission (System Settings →
Privacy & Security → Accessibility) for the hotkey and paste injection.
² GNOME and KDE let an app press keys in other apps only with your permission,
which is requested through the XDG RemoteDesktop portal. The first paste opens a
**Remote Desktop** dialog: turn on **Allow Remote Interaction**, leave **Remember
This Selection** ticked and press **Share**, and you aren't asked again. If you
cancel, the item is still on the clipboard and you press Ctrl+V yourself. To be
asked again, delete `~/.local/share/clipboard-tool/paste-permission`. Desktops
without that portal are served by `enigo`, which uses the wlroots
virtual-keyboard protocol, or X11/XTEST.
³ Linux tray needs a StatusNotifier host. KDE and most desktops have one;
**GNOME requires the [AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/)**.
⁴ Tray on macOS needs to share the winit event loop and is not wired yet;
the app still runs and the hotkey works.
⁵ On the first start GNOME asks you to confirm the shortcut; press **Add**. From
then on the desktop's own setting counts and `hotkey` in `config.toml` is
ignored; change the shortcut in Settings → Apps → Clipboard Tool → Global
Shortcuts. The desktop only accepts shortcuts from apps it can identify, so the
app writes a desktop entry to
`~/.local/share/applications/io.github.jardo_51.ClipboardTool.desktop`.

On a Wayland session the popup runs through **XWayland**, because a regular
Wayland window can't hide itself, stay above other windows or take the focus.
Without a reachable XWayland the popup falls back to a Wayland window with
those limitations.

On **Windows**, pasting into a program that runs as administrator works only if
clipboard-tool runs as administrator too; Windows drops the key presses
otherwise. The item is still on the clipboard then. If it already runs without
administrator rights, choose **Quit** in the tray menu before you start it as
administrator; otherwise the second launch only opens the popup of the running
one.

The popup on Windows needs a graphics driver that supports OpenGL 2.0 or newer,
which some virtual machines and remote desktop sessions don't have. The app shows
an error message and closes there.

## Build & run

Building needs a stable Rust toolchain, for example from
[rustup](https://rustup.rs). On Windows rustup also offers to install the Visual
Studio C++ build tools, which are needed for linking. On Linux it needs a few
native libraries. On Debian and Ubuntu:

```sh
sudo apt install build-essential pkg-config libgtk-3-dev \
  libayatana-appindicator3-dev libxdo-dev libxkbcommon-dev libwayland-dev
```

```bash
# run the daemon; then copy a few things and press Ctrl+Shift+V (the default)
cargo run

# tests / lints / formatting
cargo test
cargo clippy
cargo fmt          # --check to verify without rewriting
```

Code is formatted with rustfmt's default style; please run `cargo fmt` before
opening a PR. The bulk-format commit is listed in `.git-blame-ignore-revs`, so
`git config blame.ignoreRevsFile .git-blame-ignore-revs` keeps `git blame`
useful (GitHub applies it automatically).

### Binary for regular usage

`cargo run` creates an un-optimized binary suitable for debugging. For everyday
use, build an optimized one:

```sh
cargo build --release
```

The result is `target/release/clipboard-tool` (`clipboard-tool.exe` on Windows,
where it runs without a console window), which can be started from anywhere.
It uses the size-optimized profile (`opt-level = "z"`, LTO, one codegen
unit), so it is much slower to link than a debug build.

On Wayland each start points the app's icon in the desktop's app grid
(`~/.local/share/applications/*.desktop`) at the executable that is running, or
at `CLIPBOARD_TOOL_EXE` if set (see [Autostart](#autostart)). So after `cargo
run`, the icon launches the debug build. Starting the release build once fixes
the entry.

### AppImage

Run the "AppImage" workflow on GitHub to build an AppImage for x86_64. It uses
the selected branch or tag, unless a different one is entered. Versions up to
0.2.0 can't be built this way, because they lack the files in `assets`. The
result is attached to the workflow run. It needs glibc 2.39 or newer.

Make the downloaded file executable before starting it. The autostart and app
grid entries point at the file. So if you move it, or replace it with a newer
build, which has a different name, quit the running app, start the file from its
new place and turn autostart off and on again.

### Windows executable

Run the "Windows EXE" workflow on GitHub to build an executable for x86_64. It
uses the selected branch or tag, unless a different one is entered. The result is
attached to the workflow run. It's a single file that runs without installation.

The executable isn't signed, so Windows may show a SmartScreen warning when it's
started for the first time. Select "More info" and "Run anyway" to start it.

Autostart points at the file here too. After moving it or replacing it with a
newer build, quit the running app, start the new file and turn autostart off and
on again.

## Autostart

```bash
clipboard-tool --enable-autostart    # start on login
clipboard-tool --disable-autostart
clipboard-tool --autostart-status
clipboard-tool --help
```

This registers the running executable as a login item: a
`~/.config/autostart/*.desktop` entry on Linux, a `Run` registry value on
Windows, and a LaunchAgent on macOS. You can also toggle it from the tray menu.

Packagers: if your package puts a launcher script at the user-facing path, set
`CLIPBOARD_TOOL_EXE` to that path. Autostart and the app grid entry use it in
preference to `current_exe()`, which would otherwise resolve past the wrapper to
the inner binary and start without its environment.

## Configuration

A commented `config.toml` is created on first run in the platform config dir
(`~/.config/clipboard-tool/config.toml` on Linux,
`%APPDATA%\clipboard-tool\config.toml` on Windows):

```toml
# global shortcut: "<modifiers>+<Code>". Modifiers: ctrl, shift, alt, super.
# The key is a physical code such as KeyV, KeyA, Digit1, F5.
hotkey = "ctrl+shift+KeyV"

# maximum number of items to remember (favorites are kept on top of this)
history_size = 100

# keep history across restarts (stored as JSON in the data dir)
persist = true
```

- Missing fields fall back to defaults; a malformed file logs a warning and uses
  defaults rather than refusing to start.
- The tray menu and `--help` show the configured `hotkey`. If the combination
  can't be registered (another application already holds it), the tray drops the
  hint rather than advertising a shortcut that does nothing — open the popup from
  **Show history** instead, or pick a different `hotkey`. On Wayland the tray
  never shows it, because the shortcut set in the desktop counts there (see
  [Platform support](#platform-support)).
- History is persisted to `~/.local/share/clipboard-tool/history.json` (Linux) or
  `%APPDATA%\clipboard-tool\history.json` (Windows), written atomically
  (temp file + rename), flushed every few seconds when it
  changes and on quit. Each entry is stored as `{"text": …, "favorite": …}`; a
  file written by an older build — a plain array of strings — still loads, with
  nothing starred. A file that can't be parsed at all is moved aside to
  `history.json.corrupt` and reported on stderr, so the next save doesn't
  overwrite the only copy of it.
- `history_size` caps the *unstarred* items only. Favorites are exempt, so
  pinning something means it is still there after a busy day of copying; they
  only go away when you unstar them or delete them — even **Clear history
  (except favorites)** leaves them alone.
- Entries larger than **1 MiB** are not recorded, so copying a large file's
  contents doesn't pull tens of megabytes into memory and into `history.json`.
  Such a copy is skipped rather than shortened — a truncated entry would be
  pasted back later as if it were the real thing — and the clipboard itself is
  untouched, so Ctrl+V still pastes it in full.

- On Windows, a copy that the program marks as not to be recorded, as password
  managers do with passwords, is left out of the history. That is, one with the
  clipboard format `ExcludeClipboardContentFromMonitorProcessing`, or with
  `CanIncludeInClipboardHistory` set to 0. On other systems, and with programs
  that don't mark their copies, passwords are recorded like any other text.

## Launching it again

On Linux and Windows only one instance runs per user. Launching the app while it
is already running, e.g. from the app grid or the Start menu, opens the popup of
the running one.

## Tray menu

- **Show history** — open the popup (same as the hotkey)
- **Start on login** — toggle autostart
- **Clear history (except favorites)** — drops every unstarred entry; starred
  ones stay. To get rid of one of those, unstar it first or delete it from the
  popup.
- **Quit** — an item pasted from the history and still on the clipboard goes
  away with the app, unless the desktop keeps a copy of the clipboard itself, as
  GNOME and KDE do

## Development notes

Project layout:

```
src/
  main.rs        # daemon wiring, session detection, CLI, event loop, egui popup
  watcher.rs     # clipboard watcher; holds reads while the session is inactive
  clipboard_windows.rs # copies marked as not to be recorded (Windows)
  x11_reader.rs  # X11 clipboard text reader with a persistent requestor window
  x11_owner.rs   # puts the pasted item on the X11 clipboard and serves it
  session.rs     # logind: is this login session the active one? (Linux)
  history.rs     # capped, de-duplicating ring buffer with pinned favorites
  config.rs      # config.toml load/defaults, hotkey parsing
  persist.rs     # JSON history load/save (atomic)
  platform/
    mod.rs       # session detection + backend selection
    inject.rs    # paste injection (portal or enigo)
    portal.rs    # Ctrl+V through the RemoteDesktop portal (Linux/Wayland)
  tray.rs        # tray on its own thread (Linux, Windows)
  wayland.rs     # GlobalShortcuts portal hotkey (Linux/Wayland)
  desktop_entry.rs # .desktop file that identifies the app to the portal (Linux)
  instance.rs    # single instance; a second launch opens the popup (Linux)
  instance_windows.rs # the same for Windows
  autostart.rs   # auto-launch wrapper + CLI
```

The Wayland portal hotkey and the tray require a live desktop session and are
verified by compilation + unit tests; they need on-device testing.

On Windows, `cargo test -- --ignored windows_` also checks the paste injection. It
opens a small window for a moment and presses Ctrl+V in it.
