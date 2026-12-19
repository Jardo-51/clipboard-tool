//! Whether this process's login session is the active one, from logind.
//!
//! With several users logged in at once (fast user switching), only one
//! session is on the active VT. In the others the compositor may do no work at
//! all; GNOME Shell's main thread is fully blocked there. A clipboard owner in
//! such a session can't answer a read, so the watcher holds its reads until the
//! session is active again (see [`crate::watcher`]).
//!
//! If logind can't be reached (no systemd, no system bus), or stops reporting
//! the session's state, the session is assumed to be active for as long as the
//! process runs, which is what the watcher did before it knew about sessions
//! at all.

/// Spawn a background listener that calls `on_change(active)` with the
/// session's `Active` property: once with the current value, then on every
/// change.
#[cfg(target_os = "linux")]
pub fn spawn_monitor<F>(on_change: F)
where
    F: Fn(bool) + Send + 'static,
{
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("session: could not start async runtime: {e}");
                return;
            }
        };

        match runtime.block_on(run(&on_change)) {
            Ok(()) => eprintln!(
                "session: logind stopped reporting whether this login session is active; \
                 reading the clipboard regardless"
            ),
            Err(e) => eprintln!(
                "session: can't track whether this login session is active ({e}); \
                 reading the clipboard regardless"
            ),
        }
        // Fail open, as when logind can't be reached at all. If the last value
        // reported was "inactive", every read would otherwise be held until the
        // process restarts.
        on_change(true);
    });
}

/// Report the session's `Active` property until logind stops sending it,
/// e.g. because the bus connection dropped.
#[cfg(target_os = "linux")]
async fn run<F>(on_change: &F) -> zbus::Result<()>
where
    F: Fn(bool),
{
    use futures_util::StreamExt;

    let conn = zbus::Connection::system().await?;
    let path = session_path(&conn).await?;
    let session = zbus::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        path,
        "org.freedesktop.login1.Session",
    )
    .await?;

    // Yields the current value first, then each change.
    let mut changes = session.receive_property_changed::<bool>("Active").await;
    while let Some(change) = changes.next().await {
        match change.get().await {
            Ok(active) => on_change(active),
            Err(e) => eprintln!("session: could not read the Active property: {e}"),
        }
    }
    Ok(())
}

/// The D-Bus object path of the session this process belongs to.
///
/// `XDG_SESSION_ID` names it when the desktop passes it on to the processes it
/// starts. Otherwise this falls back to the user's display session, which is
/// the graphical one: it covers processes started outside the session's own
/// scope, e.g. as systemd user services, where logind's `session/auto` would
/// fail.
#[cfg(target_os = "linux")]
async fn session_path(conn: &zbus::Connection) -> zbus::Result<zbus::zvariant::OwnedObjectPath> {
    use zbus::zvariant::OwnedObjectPath;

    if let Some(id) = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|id| !id.is_empty())
    {
        let manager = zbus::Proxy::new(
            conn,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?;
        return manager.call("GetSession", &(id,)).await;
    }

    let user = zbus::Proxy::new(
        conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1/user/self",
        "org.freedesktop.login1.User",
    )
    .await?;
    let (id, path): (String, OwnedObjectPath) = user.get_property("Display").await?;
    if id.is_empty() {
        return Err(zbus::Error::Failure(
            "the user has no graphical session".into(),
        ));
    }
    Ok(path)
}

/// No-op elsewhere: there is no logind, and the session counts as active.
#[cfg(not(target_os = "linux"))]
pub fn spawn_monitor<F>(_on_change: F)
where
    F: Fn(bool) + Send + 'static,
{
}
