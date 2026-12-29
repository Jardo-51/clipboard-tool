//! System-tray icon with a context menu (Show history / Start on login /
//! Clear history (except favorites) / Quit).
//!
//! `tray-icon` needs an event loop on the thread that creates the icon: GTK's on
//! Linux, a Win32 message loop on Windows. eframe already owns the winit event
//! loop, so the tray runs its own on a dedicated thread and communicates with the
//! UI only through the shared [`crate::Shared`] state and the egui
//! [`egui::Context`].
//!
//! macOS allows the tray only on the main thread, so there it has to share the
//! winit event loop; that integration is deferred, and `spawn` is a no-op.

use std::sync::Arc;

use crate::Shared;

#[cfg(target_os = "linux")]
pub fn spawn(shared: Arc<Shared>, ctx: egui::Context) {
    use std::sync::Mutex;

    use gtk::glib;
    use tray_icon::menu::{MenuEvent, MenuId};

    std::thread::spawn(move || {
        if gtk::init().is_err() {
            eprintln!("tray: failed to initialize GTK; running without a tray icon");
            return;
        }

        // Keep the returned TrayIcon alive for the lifetime of the GTK loop;
        // dropping it removes the icon.
        let Some((_tray, menu)) = TrayMenu::build(shared, ctx) else {
            return;
        };

        // Menu events are delivered to a global handler, which muda may call
        // from any thread. Forward the id through a glib channel: the send
        // wakes the GTK main loop, and the receiving closure runs on this
        // thread, so it can still touch the non-Send muda item handles.
        //
        // Polling instead — the obvious alternative — costs a wakeup every
        // 100ms for the entire life of the daemon (~864k a day) to drain a
        // queue that is empty except in the moments the user has the menu open,
        // which is at odds with idling at rest.
        //
        // MainContext::channel is deprecated in favour of an async channel
        // driven by spawn_future_local; that would mean taking on
        // async-channel purely for this one wakeup path.
        #[allow(deprecated)]
        let (tx, rx) = glib::MainContext::channel::<MenuId>(glib::Priority::DEFAULT);

        // The handler must be Sync; glib's Sender is only Send.
        let tx = Mutex::new(tx);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Ok(tx) = tx.lock() {
                let _ = tx.send(event.id);
            }
        }));

        #[allow(deprecated)]
        rx.attach(None, move |id| {
            if menu.handle(&id) == AfterEvent::Quit {
                std::process::exit(0);
            }
            glib::ControlFlow::Continue
        });

        gtk::main();
    });
}

#[cfg(windows)]
pub fn spawn(shared: Arc<Shared>, ctx: egui::Context) {
    use tray_icon::menu::MenuEvent;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, TranslateMessage, MSG,
    };

    std::thread::spawn(move || {
        let Some((tray, menu)) = TrayMenu::build(shared, ctx) else {
            return;
        };

        // SAFETY: all-zero is a valid MSG.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        // Blocks until there is a message. 0 is WM_QUIT, -1 an error.
        // SAFETY: `msg` is valid for writes, and dispatched as received.
        while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // The tray's window procedure queues the clicks, and it only runs
            // while a message is dispatched, so nothing can be waiting here
            // without the loop having been woken for it.
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if menu.handle(event.id()) == AfterEvent::Quit {
                    // Windows doesn't remove the icon of a process that is gone
                    // until the mouse passes over it.
                    drop(tray);
                    std::process::exit(0);
                }
            }
        }
        eprintln!("tray: message loop ended; running without a tray icon");
    });
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn spawn(_shared: Arc<Shared>, _ctx: egui::Context) {
    // Tray support on macOS needs winit-event-loop integration; deferred.
    eprintln!("tray: not yet implemented on this platform; running without a tray icon");
}

/// What the event loop has to do after [`TrayMenu::handle`].
#[cfg(any(target_os = "linux", windows))]
#[derive(PartialEq, Eq)]
enum AfterEvent {
    Continue,
    /// The history is saved; end the process.
    Quit,
}

/// The menu's items, and what they act on. Tied to the thread that built it.
#[cfg(any(target_os = "linux", windows))]
struct TrayMenu {
    shared: Arc<Shared>,
    ctx: egui::Context,
    show: tray_icon::menu::MenuItem,
    autostart: tray_icon::menu::CheckMenuItem,
    clear: tray_icon::menu::MenuItem,
    quit: tray_icon::menu::MenuItem,
}

#[cfg(any(target_os = "linux", windows))]
impl TrayMenu {
    /// Create the tray icon with its menu. A failure is reported here.
    fn build(shared: Arc<Shared>, ctx: egui::Context) -> Option<(tray_icon::TrayIcon, Self)> {
        use tray_icon::{
            menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
            TrayIconBuilder,
        };

        // Only hint at a shortcut when one is actually registered, and use the
        // configured one rather than a hardcoded Ctrl+Shift+V.
        let show_label = match &shared.hotkey_label {
            Some(hotkey) => format!("Show history\t({hotkey})"),
            None => "Show history".to_string(),
        };
        let items = Self {
            shared,
            ctx,
            show: MenuItem::new(show_label, true, None),
            autostart: CheckMenuItem::new(
                "Start on login",
                true,
                crate::autostart::is_enabled(),
                None,
            ),
            clear: MenuItem::new("Clear history (except favorites)", true, None),
            quit: MenuItem::new("Quit", true, None),
        };

        let menu = Menu::new();
        if let Err(e) = menu.append_items(&[
            &items.show,
            &items.autostart,
            &items.clear,
            &PredefinedMenuItem::separator(),
            &items.quit,
        ]) {
            eprintln!("tray: failed to build menu: {e}");
            return None;
        }

        match TrayIconBuilder::new()
            .with_tooltip("clipboard-tool")
            .with_icon(make_icon())
            .with_menu(Box::new(menu))
            .build()
        {
            Ok(tray) => Some((tray, items)),
            Err(e) => {
                eprintln!("tray: failed to create tray icon: {e}");
                None
            }
        }
    }

    /// Carry out the menu item that was clicked.
    fn handle(&self, id: &tray_icon::menu::MenuId) -> AfterEvent {
        use std::sync::atomic::Ordering;

        if id == self.show.id() {
            self.shared.show_requested.store(true, Ordering::SeqCst);
            self.ctx.request_repaint();
        } else if id == self.clear.id() {
            if let Ok(mut h) = self.shared.history.lock() {
                h.clear_except_favorites();
            }
            // Emptied history goes to disk immediately, for the same reason
            // the popup's per-row delete does — see `crate::flush_history`.
            crate::flush_history(&self.shared);
        } else if id == self.autostart.id() {
            match crate::autostart::toggle() {
                Ok(now) => self.autostart.set_checked(now),
                Err(e) => {
                    eprintln!("tray: autostart toggle failed: {e}");
                    self.autostart.set_checked(crate::autostart::is_enabled());
                }
            }
        } else if id == self.quit.id() {
            crate::save_history(&self.shared);
            return AfterEvent::Quit;
        }
        AfterEvent::Continue
    }
}

/// A simple 32×32 clipboard glyph so we don't need to bundle an image asset.
#[cfg(any(target_os = "linux", windows))]
fn make_icon() -> tray_icon::Icon {
    const S: u32 = 32;
    let mut rgba = vec![0u8; (S * S * 4) as usize];
    let put = |buf: &mut [u8], x: u32, y: u32, c: [u8; 4]| {
        let i = ((y * S + x) * 4) as usize;
        buf[i..i + 4].copy_from_slice(&c);
    };
    let board = [0x3bu8, 0x82, 0xf6, 0xff]; // blue body
    let paper = [0xf8u8, 0xfa, 0xfc, 0xff]; // light "page"
    let clip = [0x1eu8, 0x40, 0xafu8, 0xff]; // dark clip
    for y in 0..S {
        for x in 0..S {
            if (5..27).contains(&x) && (4..29).contains(&y) {
                put(&mut rgba, x, y, board);
            }
            if (8..24).contains(&x) && (9..26).contains(&y) {
                put(&mut rgba, x, y, paper);
            }
            if (12..20).contains(&x) && (3..7).contains(&y) {
                put(&mut rgba, x, y, clip);
            }
        }
    }
    tray_icon::Icon::from_rgba(rgba, S, S).expect("valid tray icon")
}
