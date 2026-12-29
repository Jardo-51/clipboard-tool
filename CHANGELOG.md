# Clipbpard Tool Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.0] - Unreleased

### Added

- On Linux and Windows, launching the app while it is already running opens the popup instead of starting a second
  instance.
- On Windows, there is a tray icon with the same menu as on Linux.
- On Windows, copies marked as not to be recorded, as password managers do with passwords, are left out of the history.

### Changed

- On Windows, the app takes about 60% less memory. The popup is now drawn with OpenGL, which needs a graphics driver
  that supports OpenGL 2.0 or newer.
- On Wayland, the tray menu no longer shows the hotkey from `config.toml`, since the desktop's own setting counts there.

### Fixed

- On Wayland, the popup no longer stays on the desktop as a black rectangle while it should be hidden, and it
  opens above the other windows with the keyboard focus. It now runs through XWayland there.
- On GNOME with Wayland, the global hotkey works again instead of being refused with "An app id is required".
  GNOME asks to confirm the shortcut on the first start; it can be changed on the app's page in Settings.
- On Wayland, items picked in the popup can be pasted into Chromium-based browsers, which got an empty text before.
- On GNOME and KDE with Wayland, the permission to paste into other apps is requested once and remembered, instead of
  being requested again after every longer pause.
- On Wayland, a `hotkey` with `super` is no longer rejected by the desktop.
- With several monitors, the popup is centered on one of them instead of relative to the corner of the whole desktop.
- On X11, the popup gets the keyboard focus also with window managers that don't focus new windows by themselves.
- On Windows, copying in other programs no longer fails now and then while the app runs.
- On Windows, starting on login works also if the path to the app contains a space. If you enabled it with an older
  version from such a path, turn it off and on again, or run `clipboard-tool --enable-autostart` once.
- On Windows, `--help` and the other command-line options print their output in release builds.
- On Windows, items are pasted also with keyboard layouts that have no "v", such as Cyrillic or Greek.
- On Windows, the popup has no button in the taskbar.

## [0.2.0] - 2026-12-26

### Changed

- [#15](https://github.com/Jardo-51/clipboard-tool/issues/15) The popup now opens with the first item below the favorites selected
  (usually the latest copied one, or an item you just unstarred) instead of the first favorite.

### Fixed

- [#12](https://github.com/Jardo-51/clipboard-tool/issues/12) GNOME Shell up to version 46 on Xorg no longer crashes when switching back
  to a user session in which clipboard-tool runs (with several users logged in at once).

## [0.1.0] - 2026-07-29

First released version.

