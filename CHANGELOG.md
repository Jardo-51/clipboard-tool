# Clipbpard Tool Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- GNOME Shell up to version 46 on Xorg no longer crashes when switching back
  to a user session in which clipboard-tool runs (with several users logged in
  at once). On Linux the clipboard is now read through one X window that lives
  as long as the app, and not at all while the session is in the background;
  a change made in the meantime is read once the session is active again.

## [0.1.0] - 2026-07-29

First released version.

