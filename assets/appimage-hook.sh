# Sourced by the AppRun script of the AppImage before it starts the app.

# The app writes its own path to the autostart and desktop entries. Without this,
# that would be the path in the temporary mount, which is gone after it quits.
# If the variable already points at a file, such as a launcher script, it's kept.
if [ -n "${APPIMAGE:-}" ] && [ ! -f "${CLIPBOARD_TOOL_EXE:-}" ]; then
    export CLIPBOARD_TOOL_EXE="$APPIMAGE"
fi

# Keeps the bundled GLib from loading the modules of the host, which may need a
# newer version of it. The app doesn't use any, so the directory doesn't exist.
# this_dir is set by AppRun.
export GIO_MODULE_DIR="$this_dir/usr/lib/gio/modules"
unset GIO_EXTRA_MODULES
