#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app_text;
mod assets;
mod attachments;
mod book;
mod catalog;
mod code_file;
mod commands;
mod compaction;
mod goal;
mod harness;
mod local;
mod model_filter;
mod models;
mod notifications;
mod perf;
mod prediction;
mod prediction_usage;
mod process_metrics;
mod provider;
mod providers;
mod shutdown;
mod skills;
mod sse;
mod storage;
mod theme;
mod title;
mod tray;
mod ui;
mod updater;
mod usage;

#[cfg(test)]
mod tests;

use crate::assets::{UtterAssets, register_bundled_fonts};
use crate::shutdown::{BOUNDS_DEBOUNCE, ShutdownReporter, WindowBoundsWriter};
use crate::storage::{WindowBoundsState, load_window_bounds};
use crate::tray::{TrayEvent, TrayHandle};
use crate::ui::app::UtterApp;
use crate::ui::quick_overlay::{QuickOverlayView, quick_overlay_bounds};
use gpui::*;
use std::cell::RefCell;
use std::rc::Rc;

actions!(
    utter,
    [
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        ToggleFullScreen
    ]
);

#[cfg(any(target_os = "macos", test))]
fn macos_key_bindings() -> [KeyBinding; 5] {
    [
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
    ]
}

#[derive(Default)]
struct WindowShell {
    main: Option<WindowHandle<UtterApp>>,
    overlay: Option<WindowHandle<QuickOverlayView>>,
    // A second toggle changes the desired result, never starts another open.
    opening: Option<bool>,
    quitting: bool,
}

fn close_quick_overlay_window(shell: &RefCell<WindowShell>, cx: &mut App) {
    let overlay = {
        let mut shell = shell.borrow_mut();
        if let Some(wanted) = &mut shell.opening {
            *wanted = false;
        }
        shell.overlay.take()
    };
    if let Some(handle) = overlay {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

fn show_main_window(shell: &RefCell<WindowShell>, cx: &mut App) {
    let main = shell.borrow().main;
    if let Some(main) = main {
        let _ = main.update(cx, UtterApp::on_restored_from_tray);
    }
}

fn toggle_quick_overlay_window(shell: &Rc<RefCell<WindowShell>>, cx: &mut App) {
    let (main, overlay) = {
        let mut shell = shell.borrow_mut();
        if let Some(wanted) = &mut shell.opening {
            *wanted = !*wanted;
            return;
        }
        (shell.main, shell.overlay.take())
    };
    if let Some(overlay) = overlay
        && overlay
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    let Some(main) = main else { return };
    shell.borrow_mut().opening = Some(true);
    let (display_id, bounds) = quick_overlay_bounds(cx);
    let open_task = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            kind: WindowKind::PopUp,
            window_background: if cfg!(target_os = "windows") {
                WindowBackgroundAppearance::Opaque
            } else {
                WindowBackgroundAppearance::Transparent
            },
            window_decorations: Some(WindowDecorations::Client),
            titlebar: None,
            focus: true,
            show: true,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| QuickOverlayView::new(main, window, cx)),
    );
    let shell = shell.clone();
    cx.spawn(async move |cx| {
        let result = open_task.await;
        cx.update(move |cx| {
            let wanted = shell.borrow_mut().opening.take() == Some(true);
            match result {
                Ok(handle) if wanted => {
                    shell.borrow_mut().overlay = Some(handle);
                    #[cfg(target_os = "macos")]
                    cx.activate(true);
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                }
                Ok(handle) => {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                Err(_) if wanted => {
                    let _ = main.update(cx, |app, window, cx| {
                        app.on_restored_from_tray(window, cx);
                        app.show_toast(app.settings.language.quick_overlay_open_failed(), None, cx);
                    });
                }
                Err(_) => {}
            }
        });
    })
    .detach();
}

fn open_main_window(
    shell: &Rc<RefCell<WindowShell>>,
    cx: &mut App,
    bounds_writer: WindowBoundsWriter,
    shutdown_reporter: ShutdownReporter,
    tray: TrayHandle,
    tray_events_tx: flume::Sender<TrayEvent>,
) {
    let window_bounds = if let Some(saved) = load_window_bounds() {
        let bounds = Bounds::new(
            point(px(saved.x), px(saved.y)),
            size(px(saved.width), px(saved.height)),
        );
        // Guard against restoring off-screen after monitor disconnect or
        // Windows minimized (-32000, -32000) coordinates.
        let displays = cx.displays();
        let visible = displays.is_empty()
            || displays.iter().any(|d| {
                let db = d.bounds();
                let overlap_x = (bounds.right().min(db.right()) - bounds.left().max(db.left()))
                    .max(Pixels::ZERO);
                let overlap_y = (bounds.bottom().min(db.bottom()) - bounds.top().max(db.top()))
                    .max(Pixels::ZERO);
                overlap_x >= px(120.0) && overlap_y >= px(60.0)
            });
        let safe_bounds = if visible {
            bounds
        } else {
            Bounds::centered(
                None,
                size(
                    px(saved.width.clamp(820.0, 1920.0)),
                    px(saved.height.clamp(600.0, 1200.0)),
                ),
                cx,
            )
        };
        if saved.maximized {
            WindowBounds::Maximized(safe_bounds)
        } else {
            WindowBounds::Windowed(safe_bounds)
        }
    } else {
        WindowBounds::Windowed(Bounds::centered(None, size(px(1280.0), px(820.0)), cx))
    };

    let close_shell = shell.clone();
    let reporter = shutdown_reporter.clone();
    let open_task = cx.open_window(
        WindowOptions {
            window_bounds: Some(window_bounds),
            // Frameless: the native caption is hidden and `ui/titlebar.rs` draws
            // the strip, with native drag/snap/min/max/close via control areas
            // (and positioned macOS traffic lights).
            titlebar: Some(TitlebarOptions {
                title: Some("Utter Harness".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.0), px(12.0))),
            }),
            window_min_size: Some(size(px(820.0), px(600.0))),
            ..Default::default()
        },
        move |window, cx| {
            let mut last_windowed = load_window_bounds().filter(|b| !b.maximized);
            let entity = cx.new(|cx| {
                cx.observe_window_bounds(window, move |_, window, cx| {
                    let state = window_bounds_to_state(window.window_bounds(), &mut last_windowed);
                    if state.width < 640.0 || state.height < 420.0 {
                        return;
                    }
                    let task_writer = bounds_writer.clone();
                    if let Some(sequence) = bounds_writer.begin_update(state) {
                        cx.spawn(async move |_, _| {
                            smol::Timer::after(BOUNDS_DEBOUNCE).await;
                            task_writer.send_if_current(sequence);
                        })
                        .detach();
                    }
                })
                .detach();
                UtterApp::new(window, cx, shutdown_reporter, tray, tray_events_tx)
            });

            let app_for_close = entity.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if !close_shell.borrow().quitting
                    && let Some(app) = app_for_close.upgrade()
                    && app.read(cx).should_minimize_to_tray()
                    && tray::hide_window_to_tray(window, cx)
                {
                    app.update(cx, |app, cx| app.on_hidden_to_tray(cx));
                    return false;
                }
                close_shell.borrow_mut().quitting = true;
                close_quick_overlay_window(&close_shell, cx);
                true
            });

            entity
        },
    );
    let store_shell = shell.clone();
    cx.spawn(async move |cx| {
        let result = open_task.await;
        cx.update(move |cx| match result {
            Ok(handle) => store_shell.borrow_mut().main = Some(handle),
            Err(error) => {
                reporter.report_window_open(format!("{error:#}"));
                cx.quit();
            }
        });
    })
    .detach();
}

fn window_bounds_to_state(
    wb: WindowBounds,
    last_windowed: &mut Option<WindowBoundsState>,
) -> WindowBoundsState {
    match wb {
        WindowBounds::Windowed(b) => {
            let state = WindowBoundsState {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                width: f32::from(b.size.width),
                height: f32::from(b.size.height),
                maximized: false,
            };
            if state.width >= 640.0 && state.height >= 420.0 {
                *last_windowed = Some(state);
            }
            state
        }
        WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => {
            if let Some(prev) = last_windowed {
                WindowBoundsState {
                    maximized: true,
                    ..*prev
                }
            } else {
                WindowBoundsState {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: f32::from(b.size.width),
                    height: f32::from(b.size.height),
                    maximized: true,
                }
            }
        }
    }
}

fn format_profile_lock_error(
    data_dir: &std::path::Path,
    error: &storage::ProfileLockError,
) -> String {
    match error {
        storage::ProfileLockError::AlreadyLocked => {
            format!(
                "{}\n\n{}",
                app_text::Language::English.profile_locked(),
                data_dir.display()
            )
        }
        storage::ProfileLockError::AccessDenied { .. } => format!(
            "{}\n\n{}\n{error}",
            app_text::Language::English.profile_access_denied(),
            data_dir.display()
        ),
        storage::ProfileLockError::Io { .. } => format!(
            "{}\n\n{}\n{error}",
            app_text::Language::English.profile_open_failed(),
            data_dir.display()
        ),
    }
}

fn acquire_profile_lock_for_startup(
    data_dir: &std::path::Path,
    wait_for_relaunch: bool,
) -> std::result::Result<std::fs::File, storage::ProfileLockError> {
    let max_attempts = if wait_for_relaunch { 50 } else { 1 };
    for attempt in 0..max_attempts {
        match storage::lock_profile(data_dir) {
            Ok(lock) => return Ok(lock),
            Err(storage::ProfileLockError::AlreadyLocked) if attempt + 1 < max_attempts => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(err) => return Err(err),
        }
    }
    Err(storage::ProfileLockError::AlreadyLocked)
}

fn main() {
    let is_updated_relaunch = std::env::args_os().any(|arg| arg == updater::RELAUNCH_ARG);
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(updater::INSTALL_ARG)) {
        if let Err(error) = std::env::current_exe()
            .and_then(|path| updater::finish_windows_update(&path, is_updated_relaunch))
        {
            rfd::MessageDialog::new()
                .set_title("Utter Harness")
                .set_description(
                    app_text::Language::English.update_failed_detail(&error.to_string()),
                )
                .set_level(rfd::MessageLevel::Warning)
                .show();
        }
        return;
    }

    // Hold the OS lock across startup, the event loop and the final Drop flush.
    let data_dir = storage::data_dir();
    let profile_lock = match acquire_profile_lock_for_startup(&data_dir, is_updated_relaunch) {
        Ok(lock) => lock,
        Err(error) => {
            rfd::MessageDialog::new()
                .set_title("Utter Harness")
                .set_description(format_profile_lock_error(&data_dir, &error))
                .set_level(rfd::MessageLevel::Error)
                .show();
            return;
        }
    };
    providers::updates::load(&data_dir);
    let shutdown_reporter = ShutdownReporter::default();
    let bounds_writer = WindowBoundsWriter::new(shutdown_reporter.clone());
    let tray_for_shutdown: Rc<RefCell<Option<TrayHandle>>> = Rc::new(RefCell::new(None));
    let tray_store = tray_for_shutdown.clone();
    let shell = Rc::new(RefCell::new(WindowShell::default()));
    let reopen_shell = shell.clone();
    let app_reporter = shutdown_reporter.clone();
    let app_bounds_writer = bounds_writer.clone();
    let app = gpui_platform::application()
        .with_assets(UtterAssets)
        .with_quit_mode(QuitMode::LastWindowClosed);
    app.on_reopen(move |cx| show_main_window(&reopen_shell, cx));
    app.run(move |cx: &mut App| {
        if let Err(error) = register_bundled_fonts(cx) {
            app_reporter.report_fonts(format!("{error:#}"));
            cx.quit();
            return;
        }

        // Start tray / global-hotkey after platform init (required on macOS for Carbon).
        let (tray_events_tx, events) = flume::unbounded();
        let tray = tray::start_tray(tray_events_tx.clone());
        *tray_store.borrow_mut() = Some(tray.clone());

        #[cfg(target_os = "macos")]
        cx.bind_keys(macos_key_bindings());
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);

        let quit_tx = tray_events_tx.clone();
        cx.on_action(move |_: &Quit, _| {
            let _ = quit_tx.send(TrayEvent::QuitApp);
        });
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        cx.on_action(|_: &Minimize, cx| {
            if let Some(win) = cx.active_window() {
                let _ = win.update(cx, |_, window, _| window.minimize_window());
            }
        });
        cx.on_action(|_: &Zoom, cx| {
            if let Some(win) = cx.active_window() {
                let _ = win.update(cx, |_, window, _| window.zoom_window());
            }
        });
        cx.on_action(|_: &ToggleFullScreen, cx| {
            if let Some(win) = cx.active_window() {
                let _ = win.update(cx, |_, window, _| window.toggle_fullscreen());
            }
        });
        cx.set_menus(vec![
            Menu::new("Utter Harness").items([
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Utter Harness", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Utter Harness", Quit),
            ]),
            Menu::new("Window").items([
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
                MenuItem::separator(),
                MenuItem::action("Toggle Full Screen", ToggleFullScreen),
            ]),
        ]);

        // One queue: UI commands remain usable even without a native tray producer.
        let dispatch_shell = shell.clone();
        cx.spawn(async move |cx| {
            while let Ok(event) = events.recv_async().await {
                let shell = &dispatch_shell;
                if shell.borrow().quitting {
                    break;
                }
                cx.update(|cx| match event {
                    #[cfg(windows)]
                    TrayEvent::ShowMainWindow => show_main_window(shell, cx),
                    #[cfg(windows)]
                    TrayEvent::HideMainWindow => {
                        let main = shell.borrow().main;
                        if let Some(main) = main {
                            let _ = main.update(cx, UtterApp::hide_from_tray_menu);
                        }
                    }
                    #[cfg(windows)]
                    TrayEvent::NativeStateChanged => {
                        let main = shell.borrow().main;
                        if let Some(main) = main {
                            let _ = main.update(cx, UtterApp::on_tray_state_changed);
                        }
                    }
                    TrayEvent::ToggleQuickOverlay => toggle_quick_overlay_window(shell, cx),
                    TrayEvent::QuitApp | TrayEvent::RestartIfIdle => {
                        if event == TrayEvent::RestartIfIdle {
                            let main = shell.borrow().main;
                            let ready = main.is_some_and(|window| {
                                window
                                    .update(cx, |app, _, cx| app.prepare_update_restart(cx))
                                    .unwrap_or(false)
                            });
                            if !ready {
                                return;
                            }
                        }
                        shell.borrow_mut().quitting = true;
                        close_quick_overlay_window(shell, cx);
                        cx.quit();
                    }
                });
            }
        })
        .detach();

        open_main_window(
            &shell,
            cx,
            app_bounds_writer,
            app_reporter,
            tray,
            tray_events_tx,
        );
        cx.activate(true);
    });
    // The profile lock remains held until tray and both final persistence paths finish.
    let tray_to_stop = tray_for_shutdown.borrow_mut().take();
    if let Some(tray) = tray_to_stop {
        tray.shutdown();
    }
    storage::shutdown_writer();
    bounds_writer.shutdown();
    shutdown_reporter.show_and_clear();
    drop(profile_lock);

    if let Some(restart) = shutdown_reporter.take_restart()
        && let Err(error) = updater::spawn_relaunch(&restart)
    {
        rfd::MessageDialog::new()
            .set_title("Utter Harness")
            .set_description(format!(
                "{}\n\n{error}",
                app_text::Language::English.update_relaunch_failed()
            ))
            .set_level(rfd::MessageLevel::Warning)
            .show();
    }
}

#[cfg(test)]
mod startup_tests {
    use super::{app_text, format_profile_lock_error};
    use crate::storage::ProfileLockError;
    use std::path::Path;

    #[test]
    fn profile_lock_dialog_distinguishes_lock_from_access_and_io_errors() {
        let dir = Path::new("C:/example/Utter-Harness");

        let locked = format_profile_lock_error(dir, &ProfileLockError::AlreadyLocked);
        assert!(locked.starts_with(app_text::Language::English.profile_locked()));
        assert!(locked.contains("C:/example/Utter-Harness"));
        assert!(!locked.contains("create profile folder"));

        let denied = format_profile_lock_error(
            dir,
            &ProfileLockError::from_io(
                "create profile folder",
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied"),
            ),
        );
        assert!(denied.starts_with(app_text::Language::English.profile_access_denied()));
        assert!(denied.contains("create profile folder: access denied"));
        assert!(!denied.contains("Another instance"));

        let io_err = format_profile_lock_error(
            dir,
            &ProfileLockError::from_io(
                "open profile.lock",
                std::io::Error::new(std::io::ErrorKind::NotFound, "missing parent"),
            ),
        );
        assert!(io_err.starts_with(app_text::Language::English.profile_open_failed()));
        assert!(io_err.contains("open profile.lock: missing parent"));
        assert!(!io_err.contains("Another instance"));
    }

    #[test]
    fn macos_menu_keybindings_parse_cleanly() {
        assert_eq!(super::macos_key_bindings().len(), 5);
    }
}
