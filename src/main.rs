#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app_text;
mod assets;
mod attachments;
mod book;
mod chatgpt_auth;
mod code_file;
mod commands;
mod compaction;
mod goal;
mod harness;
mod model_filter;
mod models;
mod perf;
mod prediction;
mod prediction_usage;
mod provider;
mod shutdown;
mod skills;
mod sse;
mod storage;
mod suggestions;
mod theme;
mod title;
mod ui;
mod usage;

#[cfg(test)]
mod tests;

use crate::assets::{UtterAssets, register_bundled_fonts};
use crate::shutdown::{BOUNDS_DEBOUNCE, ShutdownReporter, WindowBoundsWriter};
use crate::storage::{WindowBoundsState, load_window_bounds};
use crate::ui::app::UtterApp;
use gpui::*;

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

fn open_main_window(
    cx: &mut App,
    bounds_writer: WindowBoundsWriter,
    shutdown_reporter: ShutdownReporter,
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

    cx.open_window(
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
            let bounds_writer = bounds_writer.clone();
            let shutdown_reporter = shutdown_reporter.clone();
            let last_windowed = std::rc::Rc::new(std::cell::RefCell::new(
                load_window_bounds().filter(|b| !b.maximized),
            ));
            cx.new(move |cx| {
                let last_windowed = last_windowed.clone();
                cx.observe_window_bounds(window, move |_, window, cx| {
                    let state = window_bounds_to_state(
                        window.window_bounds(),
                        &mut last_windowed.borrow_mut(),
                    );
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
                UtterApp::new(window, cx, shutdown_reporter)
            })
        },
    )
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

fn main() {
    // Hold the OS lock across startup, the event loop and the final Drop flush.
    let data_dir = storage::data_dir();
    let _profile_lock = match storage::lock_profile(&data_dir) {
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
    let shutdown_reporter = ShutdownReporter::default();
    let bounds_writer = WindowBoundsWriter::new(shutdown_reporter.clone());
    let app_reporter = shutdown_reporter.clone();
    let app_bounds_writer = bounds_writer.clone();
    let app = gpui_platform::application().with_assets(UtterAssets);
    let reopen_bounds_writer = app_bounds_writer.clone();
    let reopen_reporter = app_reporter.clone();
    app.on_reopen(move |cx| {
        if cx.windows().is_empty() {
            open_main_window(cx, reopen_bounds_writer.clone(), reopen_reporter.clone());
        }
        cx.activate(true);
    });
    app.run(move |cx: &mut App| {
        if let Err(error) = register_bundled_fonts(cx) {
            app_reporter.report_fonts(format!("{error:#}"));
            return;
        }

        #[cfg(target_os = "macos")]
        cx.bind_keys(macos_key_bindings());
        cx.on_action(|_: &Quit, cx| cx.quit());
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

        open_main_window(cx, app_bounds_writer.clone(), app_reporter.clone());
        cx.activate(true);
    });
    // The profile lock remains held until both final persistence paths finish.
    storage::shutdown_writer();
    bounds_writer.shutdown();
    shutdown_reporter.show_and_clear();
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
