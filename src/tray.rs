//! Native system tray / background hiding, global hotkey registration, and
//! working-set trimming helpers.
//!
//! - **Windows**: Dedicated `"utter-tray"` thread running a blocking
//!   `GetMessageW` loop with `Shell_NotifyIconW`, localized popup
//!   menu, `TaskbarCreated` recovery, `RegisterHotKey` (`MOD_NOREPEAT`),
//!   `ShowWindow(SW_HIDE / SW_SHOW / SW_RESTORE)`, and `SetProcessWorkingSetSize`.
//! - **macOS**: Uses `cx.hide()` / `cx.activate(true)` + Dock `on_reopen` for
//!   background hiding and Carbon `RegisterEventHotKey` for global shortcuts.
//! - **Linux / other**: Clean no-op stubs so closing the window never traps
//!   the user without a tray icon.

use std::sync::Arc;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::sync::Mutex;

pub const DEFAULT_QUICK_OVERLAY_HOTKEY: &str = "Alt+Space";
pub const PRESET_QUICK_OVERLAY_HOTKEYS: [&str; 4] =
    ["Alt+Space", "Ctrl+Space", "Ctrl+Shift+Space", "Ctrl+Alt+U"];

pub const GLOBAL_HOTKEY_SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    #[cfg(windows)]
    ShowMainWindow,
    #[cfg(windows)]
    HideMainWindow,
    #[cfg(windows)]
    NativeStateChanged,
    ToggleQuickOverlay,
    RestartIfIdle,
    QuitApp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HotkeyStatus {
    #[default]
    Off,
    #[cfg(windows)]
    Pending,
    Registered,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuLabels {
    pub open_app: String,
    pub hide_to_tray: String,
    pub quick_composer: String,
    pub quit: String,
    pub main_visible: bool,
    pub hotkey_hint: Option<String>,
}

impl TrayMenuLabels {
    pub fn new(
        text: crate::app_text::Language,
        main_visible: bool,
        hotkey: Option<GlobalHotkey>,
    ) -> Self {
        Self {
            open_app: text.tray_open_app().into(),
            hide_to_tray: text.tray_hide_to_tray().into(),
            quick_composer: text.tray_quick_composer().into(),
            quit: text.tray_quit().into(),
            main_visible,
            hotkey_hint: hotkey.map(|hk| hk.display_keys().join("+")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyKey {
    Space,
    Letter(u8),
    Digit(u8),
    Function(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub key: HotkeyKey,
}

impl GlobalHotkey {
    pub fn has_primary_modifier(&self) -> bool {
        self.ctrl || self.alt || self.super_key
    }

    /// Parses a `+`-separated chord such as `"Ctrl+Space"` or `"Alt+Shift+U"`.
    /// Requires at least one primary modifier (`ctrl`, `alt`, or `super`).
    pub fn parse(raw: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut super_key = false;
        let mut key: Option<HotkeyKey> = None;

        for part in raw.split('+') {
            let token = part.trim().to_ascii_lowercase();
            match token.as_str() {
                "ctrl" | "control" if !ctrl => ctrl = true,
                "alt" | "option" | "opt" if !alt => alt = true,
                "shift" if !shift => shift = true,
                "super" | "win" | "meta" | "cmd" | "command" if !super_key => super_key = true,
                other => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(parse_hotkey_key(other)?);
                }
            }
        }

        let hk = Self {
            ctrl,
            alt,
            shift,
            super_key,
            key: key?,
        };
        hk.is_usable().then_some(hk)
    }

    /// Canonical persisted representation (always e.g. `"Ctrl+Shift+Space"`).
    pub fn canonical(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        if self.super_key {
            parts.push("Super".into());
        }
        parts.push(self.key_label());
        parts.join("+")
    }

    /// Platform-friendly keycap labels for Settings and tooltips.
    pub fn display_keys(&self) -> Vec<String> {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push(if cfg!(target_os = "macos") {
                "⌃".into()
            } else {
                "Ctrl".into()
            });
        }
        if self.alt {
            parts.push(if cfg!(target_os = "macos") {
                "⌥".into()
            } else {
                "Alt".into()
            });
        }
        if self.shift {
            parts.push("Shift".into());
        }
        if self.super_key {
            parts.push(if cfg!(target_os = "macos") {
                "⌘".into()
            } else if cfg!(target_os = "windows") {
                "Win".into()
            } else {
                "Super".into()
            });
        }
        parts.push(self.key_label());
        parts
    }

    pub fn from_gpui_keystroke(ks: &gpui::Keystroke) -> Option<Self> {
        let key = parse_hotkey_key(&ks.key.to_ascii_lowercase())?;
        let hk = Self {
            ctrl: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
            super_key: ks.modifiers.platform,
            key,
        };
        hk.is_usable().then_some(hk)
    }

    // Don't let a persisted chord steal the application's exit shortcut.
    fn is_usable(&self) -> bool {
        let quit = if cfg!(target_os = "macos") {
            self.super_key && !self.ctrl
        } else {
            self.ctrl && !self.super_key
        };
        self.has_primary_modifier()
            && !(quit && !self.alt && !self.shift && self.key == HotkeyKey::Letter(b'Q'))
    }

    fn key_label(&self) -> String {
        match self.key {
            HotkeyKey::Space => "Space".into(),
            HotkeyKey::Letter(b) => (b as char).to_string(),
            HotkeyKey::Digit(d) => d.to_string(),
            HotkeyKey::Function(n) => format!("F{n}"),
        }
    }
}

fn parse_hotkey_key(token: &str) -> Option<HotkeyKey> {
    if matches!(token, "space" | "spacebar" | " ") {
        return Some(HotkeyKey::Space);
    }
    if token.len() == 1 {
        let b = token.as_bytes()[0];
        if b.is_ascii_alphabetic() {
            return Some(HotkeyKey::Letter(b.to_ascii_uppercase()));
        }
        if b.is_ascii_digit() {
            return Some(HotkeyKey::Digit(b - b'0'));
        }
    }
    if let Some(rest) = token.strip_prefix('f')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=12).contains(&n)
    {
        return Some(HotkeyKey::Function(n));
    }
    None
}

/// True when a GPUI key name is purely a modifier key (ignored while recording).
pub fn is_modifier_key_name(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "control"
            | "ctrl"
            | "alt"
            | "option"
            | "shift"
            | "platform"
            | "super"
            | "meta"
            | "win"
            | "command"
            | "cmd"
            | "fn"
            | "capslock"
    )
}

#[derive(Clone)]
pub struct TrayHandle {
    inner: Arc<platform::TrayInner>,
}

impl TrayHandle {
    pub fn can_hide_to_tray(&self) -> bool {
        self.inner.can_hide_to_tray()
    }

    pub fn hotkey_status(&self) -> HotkeyStatus {
        self.inner.hotkey_status()
    }

    pub fn sync_hotkey(&self, hotkey: Option<GlobalHotkey>) {
        self.inner.sync_hotkey(hotkey);
    }

    pub fn update_menu(&self, labels: TrayMenuLabels) {
        self.inner.update_menu(labels);
    }

    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

pub fn start_tray(tx: flume::Sender<TrayEvent>) -> TrayHandle {
    let labels = TrayMenuLabels::new(crate::app_text::Language::English, true, None);
    TrayHandle {
        inner: Arc::new(platform::TrayInner::start(labels, tx)),
    }
}

pub fn hide_window_to_tray(window: &gpui::Window, cx: &mut gpui::App) -> bool {
    platform::hide_window_to_tray(window, cx)
}

pub fn show_window_from_tray(window: &gpui::Window, cx: &mut gpui::App) {
    platform::show_window_from_tray(window, cx);
}

pub fn trim_working_set() {
    platform::trim_working_set();
}

pub fn cursor_monitor_id() -> Option<u64> {
    platform::cursor_monitor_id()
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{
        GlobalHotkey, HotkeyKey, HotkeyStatus, TrayEvent, TrayMenuLabels, lock_unpoisoned,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetSystemMetrics,
        GetWindowLongPtrW, IDI_APPLICATION, IMAGE_ICON, IsIconic, LR_SHARED, LoadIconW, LoadImageW,
        MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, SetMenuDefaultItem, SetWindowLongPtrW, ShowWindow, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WM_APP, WM_CANCELMODE,
        WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_NCDESTROY, WM_NULL,
        WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
    };

    const TRAY_ICON_ID: u32 = 1;
    const HOTKEY_ID: i32 = 1;
    const WM_TRAY_ICON: u32 = WM_APP + 1;
    const WM_TRAY_SYNC_HOTKEY: u32 = WM_APP + 2;

    const IDM_SHOW_HIDE: usize = 1001;
    const IDM_QUICK_OVERLAY: usize = 1002;
    const IDM_QUIT: usize = 1003;

    // Publish the HWND and check shutdown under the same lock. A slow shell
    // must never strand a worker in GetMessage after the app has exited.
    #[derive(Default)]
    struct Control {
        hwnd: Option<isize>,
        stopped: bool,
        hotkey: Option<GlobalHotkey>,
        status: HotkeyStatus,
    }

    struct TrayShared {
        labels: Mutex<TrayMenuLabels>,
        tx: flume::Sender<TrayEvent>,
        control: Mutex<Control>,
        tray_added: AtomicBool,
    }

    impl TrayShared {
        fn notify(&self) {
            let _ = self.tx.send(TrayEvent::NativeStateChanged);
        }

        fn stopped(&self) {
            let mut control = lock_unpoisoned(&self.control);
            control.hwnd = None;
            control.stopped = true;
            control.status = HotkeyStatus::Failed;
            self.tray_added.store(false, Ordering::Release);
            drop(control);
            self.notify();
        }
    }

    pub struct TrayInner {
        shared: Arc<TrayShared>,
        worker: Mutex<Option<JoinHandle<()>>>,
    }

    impl TrayInner {
        pub fn start(initial_labels: TrayMenuLabels, tx: flume::Sender<TrayEvent>) -> Self {
            let shared = Arc::new(TrayShared {
                labels: Mutex::new(initial_labels),
                tx,
                control: Mutex::default(),
                tray_added: AtomicBool::new(false),
            });
            let worker_shared = shared.clone();
            let worker = std::thread::Builder::new()
                .name("utter-tray".into())
                .spawn(move || {
                    run_tray_thread(&worker_shared);
                    worker_shared.stopped();
                })
                .ok();
            if worker.is_none() {
                shared.stopped();
            }
            Self {
                shared,
                worker: Mutex::new(worker),
            }
        }

        pub fn can_hide_to_tray(&self) -> bool {
            self.shared.tray_added.load(Ordering::Acquire)
        }

        pub fn hotkey_status(&self) -> HotkeyStatus {
            lock_unpoisoned(&self.shared.control).status
        }

        pub fn sync_hotkey(&self, hotkey: Option<GlobalHotkey>) {
            let mut control = lock_unpoisoned(&self.shared.control);
            if control.stopped {
                return;
            }
            control.hotkey = hotkey;
            control.status = if hotkey.is_some() {
                HotkeyStatus::Pending
            } else {
                HotkeyStatus::Off
            };
            // If still starting, the worker picks up the latest request itself.
            if let Some(hwnd) = control.hwnd
                && unsafe { PostMessageW(hwnd as HWND, WM_TRAY_SYNC_HOTKEY, 0, 0) } == 0
            {
                control.status = HotkeyStatus::Failed;
            }
        }

        pub fn update_menu(&self, labels: TrayMenuLabels) {
            *lock_unpoisoned(&self.shared.labels) = labels;
        }

        pub fn shutdown(&self) {
            let Some(worker) = lock_unpoisoned(&self.worker).take() else {
                return;
            };
            {
                let mut control = lock_unpoisoned(&self.shared.control);
                control.stopped = true;
                if let Some(hwnd) = control.hwnd {
                    unsafe {
                        // End TrackPopupMenuEx's nested message loop first.
                        PostMessageW(hwnd as HWND, WM_CANCELMODE, 0, 0);
                        PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
                    }
                }
            }
            let _ = worker.join();
        }
    }

    impl Drop for TrayInner {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    struct WindowState<'a> {
        shared: &'a TrayShared,
        taskbar_created_msg: u32,
        nid: NOTIFYICONDATAW,
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn copy_wide_tip(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        for (i, ch) in text.encode_utf16().take(dst.len() - 1).enumerate() {
            dst[i] = ch;
        }
    }

    fn load_tray_icon() -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
        unsafe {
            let module = GetModuleHandleW(null());
            let cx = GetSystemMetrics(SM_CXSMICON).max(16);
            let cy = GetSystemMetrics(SM_CYSMICON).max(16);
            // Resource ID 1 matches winresource's embedded app icon (MAKEINTRESOURCEW(1)).
            let icon = LoadImageW(
                module,
                std::ptr::without_provenance::<u16>(1),
                IMAGE_ICON,
                cx,
                cy,
                LR_SHARED,
            );
            if !icon.is_null() {
                return icon;
            }
            LoadIconW(null_mut(), IDI_APPLICATION)
        }
    }

    fn add_tray_icon(state: &WindowState) {
        // TaskbarCreated is also broadcast on DPI changes, when the icon
        // may still exist. If neither call works, restore any hidden window.
        let ok = unsafe {
            Shell_NotifyIconW(NIM_ADD, &state.nid) != 0
                || Shell_NotifyIconW(NIM_MODIFY, &state.nid) != 0
        };
        if state.shared.tray_added.swap(ok, Ordering::AcqRel) != ok {
            state.shared.notify();
        }
    }

    fn remove_tray_icon(state: &WindowState) {
        if state.shared.tray_added.swap(false, Ordering::AcqRel) {
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &state.nid);
            }
        }
    }

    fn hotkey_to_win32(hk: GlobalHotkey) -> (u32, u32) {
        let mut mods = MOD_NOREPEAT;
        if hk.ctrl {
            mods |= MOD_CONTROL;
        }
        if hk.alt {
            mods |= MOD_ALT;
        }
        if hk.shift {
            mods |= MOD_SHIFT;
        }
        if hk.super_key {
            mods |= MOD_WIN;
        }
        let vk = match hk.key {
            HotkeyKey::Space => 0x20,
            HotkeyKey::Letter(b) => u32::from(b),
            HotkeyKey::Digit(d) => 0x30 + u32::from(d),
            HotkeyKey::Function(n) => 0x70 + u32::from(n - 1),
        };
        (mods, vk)
    }

    fn apply_hotkey(hwnd: HWND, state: &WindowState) {
        let requested = lock_unpoisoned(&state.shared.control).hotkey;
        unsafe { UnregisterHotKey(hwnd, HOTKEY_ID) };
        let status = if let Some(hk) = requested {
            let (mods, vk) = hotkey_to_win32(hk);
            if unsafe { RegisterHotKey(hwnd, HOTKEY_ID, mods, vk) } != 0 {
                HotkeyStatus::Registered
            } else {
                HotkeyStatus::Failed
            }
        } else {
            HotkeyStatus::Off
        };
        let mut control = lock_unpoisoned(&state.shared.control);
        if control.hotkey == requested && control.status != status {
            control.status = status;
            drop(control);
            state.shared.notify();
        }
    }

    fn show_context_menu(hwnd: HWND, state: &WindowState) {
        let labels = lock_unpoisoned(&state.shared.labels).clone();
        unsafe {
            let hmenu = CreatePopupMenu();
            if hmenu.is_null() {
                return;
            }
            let show_hide_text = if labels.main_visible {
                to_wide_null(&labels.hide_to_tray)
            } else {
                to_wide_null(&labels.open_app)
            };
            AppendMenuW(hmenu, MF_STRING, IDM_SHOW_HIDE, show_hide_text.as_ptr());
            if !labels.main_visible {
                SetMenuDefaultItem(hmenu, 0, 1);
            }
            let quick_label = if let Some(hint) = &labels.hotkey_hint {
                format!("{}\t{hint}", labels.quick_composer)
            } else {
                labels.quick_composer
            };
            let quick_w = to_wide_null(&quick_label);
            AppendMenuW(hmenu, MF_STRING, IDM_QUICK_OVERLAY, quick_w.as_ptr());
            AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
            let quit_w = to_wide_null(&labels.quit);
            AppendMenuW(hmenu, MF_STRING, IDM_QUIT, quit_w.as_ptr());

            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenuEx(
                hmenu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                hwnd,
                null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(hmenu);

            match cmd as usize {
                IDM_SHOW_HIDE => {
                    let ev = if labels.main_visible {
                        TrayEvent::HideMainWindow
                    } else {
                        TrayEvent::ShowMainWindow
                    };
                    let _ = state.shared.tx.send(ev);
                }
                IDM_QUICK_OVERLAY => {
                    let _ = state.shared.tx.send(TrayEvent::ToggleQuickOverlay);
                }
                IDM_QUIT => {
                    let _ = state.shared.tx.send(TrayEvent::QuitApp);
                }
                _ => {}
            }
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
        if ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        // TrackPopupMenuEx, Shell_NotifyIconW and DestroyWindow can re-enter
        // this procedure. The message loop owns the state, never the callback.
        let state = unsafe { &*ptr };

        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            add_tray_icon(state);
            return 0;
        }

        match msg {
            WM_TRAY_ICON => {
                let code = (lparam as usize & 0xFFFF) as u32;
                match code {
                    WM_LBUTTONUP => {
                        let _ = state.shared.tx.send(TrayEvent::ShowMainWindow);
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        show_context_menu(hwnd, state);
                    }
                    _ => {}
                }
                0
            }
            WM_HOTKEY => {
                if wparam as i32 == HOTKEY_ID
                    && lock_unpoisoned(&state.shared.control).status == HotkeyStatus::Registered
                {
                    let _ = state.shared.tx.send(TrayEvent::ToggleQuickOverlay);
                }
                0
            }
            WM_TRAY_SYNC_HOTKEY => {
                apply_hotkey(hwnd, state);
                0
            }
            WM_CLOSE | WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            WM_NCDESTROY => unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            },
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn run_tray_thread(shared: &TrayShared) {
        unsafe {
            let class_name = to_wide_null("UtterHarnessTrayWindow");
            let hinstance = GetModuleHandleW(null());
            let mut wc: WNDCLASSW = zeroed();
            wc.lpfnWndProc = Some(tray_wnd_proc);
            wc.hInstance = hinstance;
            wc.lpszClassName = class_name.as_ptr();
            RegisterClassW(&wc);

            // Top-level invisible WS_OVERLAPPED window (not HWND_MESSAGE) so we
            // receive TaskbarCreated broadcasts when Explorer restarts.
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                hinstance,
                null::<c_void>(),
            );
            if hwnd.is_null() {
                return;
            }

            let taskbar_created_name = to_wide_null("TaskbarCreated");
            let taskbar_created_msg = RegisterWindowMessageW(taskbar_created_name.as_ptr());

            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ICON_ID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_ICON;
            nid.hIcon = load_tray_icon();
            let mut tip = [0; 128];
            copy_wide_tip(&mut tip, "Utter Harness");
            nid.szTip = tip;

            let state = WindowState {
                shared,
                taskbar_created_msg,
                nid,
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &raw const state as isize);
            {
                let mut control = lock_unpoisoned(&shared.control);
                if control.stopped {
                    drop(control);
                    DestroyWindow(hwnd);
                    return;
                }
                control.hwnd = Some(hwnd as isize);
            }
            apply_hotkey(hwnd, &state);
            add_tray_icon(&state);

            let mut msg: MSG = zeroed();
            loop {
                if lock_unpoisoned(&shared.control).stopped {
                    break;
                }
                if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            lock_unpoisoned(&shared.control).hwnd = None;
            UnregisterHotKey(hwnd, HOTKEY_ID);
            remove_tray_icon(&state);
            DestroyWindow(hwnd);
        }
    }

    pub fn hide_window_to_tray(window: &gpui::Window, _cx: &mut gpui::App) -> bool {
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return false;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return false;
        };
        let hwnd = win32.hwnd.get() as HWND;
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
        true
    }

    pub fn show_window_from_tray(window: &gpui::Window, cx: &mut gpui::App) {
        let handle = window.window_handle();
        // SW_SHOW can synchronously call GPUI's paint and input callbacks.
        // Resolve a still-live HWND, then release the App borrow before showing it.
        cx.spawn(async move |cx| {
            let Ok(Some(hwnd)) = handle.update(cx, |_, window, _| {
                let handle = HasWindowHandle::window_handle(window).ok()?;
                let RawWindowHandle::Win32(win32) = handle.as_raw() else {
                    return None;
                };
                Some(win32.hwnd.get() as HWND)
            }) else {
                return;
            };
            unsafe {
                let command = if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                };
                ShowWindow(hwnd, command);
            }
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        })
        .detach();
    }

    pub fn trim_working_set() {
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    pub fn cursor_monitor_id() -> Option<u64> {
        unsafe {
            let mut pt: POINT = zeroed();
            if GetCursorPos(&mut pt) == 0 {
                return None;
            }
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if monitor.is_null() {
                None
            } else {
                Some(monitor as usize as u64)
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{
        GlobalHotkey, HotkeyKey, HotkeyStatus, TrayEvent, TrayMenuLabels, lock_unpoisoned,
    };
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::Mutex;

    type OSStatus = i32;
    type FourCharCode = u32;
    type EventTargetRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHandlerCallRef = *mut c_void;
    type EventRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;

    #[repr(C)]
    struct EventTypeSpec {
        event_class: FourCharCode,
        event_kind: u32,
    }

    #[repr(C)]
    struct EventHotKeyID {
        signature: FourCharCode,
        id: u32,
    }

    type EventHandlerProcPtr =
        unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: EventHandlerProcPtr,
            in_num_types: usize,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> OSStatus;
        fn RemoveEventHandler(in_handler_ref: EventHandlerRef) -> OSStatus;
        fn GetEventParameter(
            event: EventRef,
            name: FourCharCode,
            desired_type: FourCharCode,
            actual_type: *mut FourCharCode,
            size: usize,
            actual_size: *mut usize,
            data: *mut c_void,
        ) -> OSStatus;
        fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> OSStatus;
        fn UnregisterEventHotKey(in_hot_key: EventHotKeyRef) -> OSStatus;
    }

    const K_EVENT_CLASS_KEYBOARD: FourCharCode = u32::from_be_bytes(*b"keyb");
    const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    const HOTKEY_SIGNATURE: FourCharCode = u32::from_be_bytes(*b"UTTR");
    const HOTKEY_ID: u32 = 1;

    const CMD_KEY: u32 = 1 << 8;
    const SHIFT_KEY: u32 = 1 << 9;
    const OPTION_KEY: u32 = 1 << 11;
    const CONTROL_KEY: u32 = 1 << 12;

    struct CarbonState {
        handler: usize,
        hotkey_ref: usize,
        tx_ptr: usize,
    }

    unsafe extern "C" fn hotkey_handler(
        _call_ref: EventHandlerCallRef,
        event: EventRef,
        user_data: *mut c_void,
    ) -> OSStatus {
        let mut id = EventHotKeyID {
            signature: 0,
            id: 0,
        };
        let status = unsafe {
            GetEventParameter(
                event,
                u32::from_be_bytes(*b"----"), // kEventParamDirectObject
                u32::from_be_bytes(*b"hkid"), // typeEventHotKeyID
                null_mut(),
                std::mem::size_of::<EventHotKeyID>(),
                null_mut(),
                (&raw mut id).cast(),
            )
        };
        if status != 0 || id.signature != HOTKEY_SIGNATURE || id.id != HOTKEY_ID {
            return -9874; // eventNotHandledErr
        }
        let tx = unsafe { &*user_data.cast::<flume::Sender<TrayEvent>>() };
        let _ = tx.send(TrayEvent::ToggleQuickOverlay);
        0
    }

    fn key_to_mac_keycode(key: HotkeyKey) -> Option<u32> {
        Some(match key {
            HotkeyKey::Space => 49,
            HotkeyKey::Letter(b'A') => 0,
            HotkeyKey::Letter(b'B') => 11,
            HotkeyKey::Letter(b'C') => 8,
            HotkeyKey::Letter(b'D') => 2,
            HotkeyKey::Letter(b'E') => 14,
            HotkeyKey::Letter(b'F') => 3,
            HotkeyKey::Letter(b'G') => 5,
            HotkeyKey::Letter(b'H') => 4,
            HotkeyKey::Letter(b'I') => 34,
            HotkeyKey::Letter(b'J') => 38,
            HotkeyKey::Letter(b'K') => 40,
            HotkeyKey::Letter(b'L') => 37,
            HotkeyKey::Letter(b'M') => 46,
            HotkeyKey::Letter(b'N') => 45,
            HotkeyKey::Letter(b'O') => 31,
            HotkeyKey::Letter(b'P') => 35,
            HotkeyKey::Letter(b'Q') => 12,
            HotkeyKey::Letter(b'R') => 15,
            HotkeyKey::Letter(b'S') => 1,
            HotkeyKey::Letter(b'T') => 17,
            HotkeyKey::Letter(b'U') => 32,
            HotkeyKey::Letter(b'V') => 9,
            HotkeyKey::Letter(b'W') => 13,
            HotkeyKey::Letter(b'X') => 7,
            HotkeyKey::Letter(b'Y') => 16,
            HotkeyKey::Letter(b'Z') => 6,
            HotkeyKey::Digit(0) => 29,
            HotkeyKey::Digit(1) => 18,
            HotkeyKey::Digit(2) => 19,
            HotkeyKey::Digit(3) => 20,
            HotkeyKey::Digit(4) => 21,
            HotkeyKey::Digit(5) => 23,
            HotkeyKey::Digit(6) => 22,
            HotkeyKey::Digit(7) => 26,
            HotkeyKey::Digit(8) => 28,
            HotkeyKey::Digit(9) => 25,
            HotkeyKey::Function(1) => 122,
            HotkeyKey::Function(2) => 120,
            HotkeyKey::Function(3) => 99,
            HotkeyKey::Function(4) => 118,
            HotkeyKey::Function(5) => 96,
            HotkeyKey::Function(6) => 97,
            HotkeyKey::Function(7) => 98,
            HotkeyKey::Function(8) => 100,
            HotkeyKey::Function(9) => 101,
            HotkeyKey::Function(10) => 109,
            HotkeyKey::Function(11) => 103,
            HotkeyKey::Function(12) => 111,
            _ => return None,
        })
    }

    struct MacTrayState {
        carbon: Option<CarbonState>,
        status: HotkeyStatus,
    }

    pub struct TrayInner {
        state: Mutex<MacTrayState>,
    }

    impl TrayInner {
        pub fn start(_initial_labels: TrayMenuLabels, tx: flume::Sender<TrayEvent>) -> Self {
            let tx_box = Box::new(tx);
            let tx_ptr = Box::into_raw(tx_box) as usize;
            let mut handler: EventHandlerRef = null_mut();
            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    hotkey_handler,
                    1,
                    &spec,
                    tx_ptr as *mut c_void,
                    &mut handler,
                )
            };
            if status != 0 {
                unsafe {
                    drop(Box::from_raw(tx_ptr as *mut flume::Sender<TrayEvent>));
                }
                return Self {
                    state: Mutex::new(MacTrayState {
                        carbon: None,
                        status: HotkeyStatus::Off,
                    }),
                };
            }
            Self {
                state: Mutex::new(MacTrayState {
                    carbon: Some(CarbonState {
                        handler: handler as usize,
                        hotkey_ref: 0,
                        tx_ptr,
                    }),
                    status: HotkeyStatus::Off,
                }),
            }
        }

        pub fn can_hide_to_tray(&self) -> bool {
            true
        }

        pub fn hotkey_status(&self) -> HotkeyStatus {
            lock_unpoisoned(&self.state).status
        }

        pub fn sync_hotkey(&self, hotkey: Option<GlobalHotkey>) {
            let mut guard = lock_unpoisoned(&self.state);
            if let Some(carbon) = guard.carbon.as_mut()
                && carbon.hotkey_ref != 0
            {
                unsafe {
                    UnregisterEventHotKey(carbon.hotkey_ref as EventHotKeyRef);
                }
                carbon.hotkey_ref = 0;
            }
            let Some(hk) = hotkey else {
                guard.status = HotkeyStatus::Off;
                return;
            };
            let Some(carbon) = guard.carbon.as_mut() else {
                guard.status = HotkeyStatus::Failed;
                return;
            };
            let Some(keycode) = key_to_mac_keycode(hk.key) else {
                guard.status = HotkeyStatus::Failed;
                return;
            };
            let mut mods = 0u32;
            if hk.ctrl {
                mods |= CONTROL_KEY;
            }
            if hk.alt {
                mods |= OPTION_KEY;
            }
            if hk.shift {
                mods |= SHIFT_KEY;
            }
            if hk.super_key {
                mods |= CMD_KEY;
            }
            let id = EventHotKeyID {
                signature: HOTKEY_SIGNATURE,
                id: HOTKEY_ID,
            };
            let mut out: EventHotKeyRef = null_mut();
            let status = unsafe {
                RegisterEventHotKey(keycode, mods, id, GetApplicationEventTarget(), 0, &mut out)
            };
            if status == 0 && !out.is_null() {
                carbon.hotkey_ref = out as usize;
                guard.status = HotkeyStatus::Registered;
            } else {
                guard.status = HotkeyStatus::Failed;
            }
        }

        pub fn update_menu(&self, _labels: TrayMenuLabels) {}

        pub fn shutdown(&self) {
            let mut guard = lock_unpoisoned(&self.state);
            guard.status = HotkeyStatus::Off;
            if let Some(state) = guard.carbon.take() {
                unsafe {
                    if state.hotkey_ref != 0 {
                        UnregisterEventHotKey(state.hotkey_ref as EventHotKeyRef);
                    }
                    // Never free callback data if Carbon still owns the handler.
                    if RemoveEventHandler(state.handler as EventHandlerRef) == 0 {
                        drop(Box::from_raw(state.tx_ptr as *mut flume::Sender<TrayEvent>));
                    }
                }
            }
        }
    }

    impl Drop for TrayInner {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    pub fn hide_window_to_tray(_window: &gpui::Window, cx: &mut gpui::App) -> bool {
        cx.hide();
        true
    }

    pub fn show_window_from_tray(window: &gpui::Window, cx: &mut gpui::App) {
        cx.activate(true);
        window.activate_window();
    }

    pub fn trim_working_set() {}

    pub fn cursor_monitor_id() -> Option<u64> {
        None
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod platform {
    use super::{GlobalHotkey, HotkeyStatus, TrayEvent, TrayMenuLabels};

    pub struct TrayInner;

    impl TrayInner {
        pub fn start(_initial_labels: TrayMenuLabels, _tx: flume::Sender<TrayEvent>) -> Self {
            Self
        }

        pub fn can_hide_to_tray(&self) -> bool {
            false
        }

        pub fn hotkey_status(&self) -> HotkeyStatus {
            HotkeyStatus::Off
        }

        pub fn sync_hotkey(&self, _hotkey: Option<GlobalHotkey>) {}

        pub fn update_menu(&self, _labels: TrayMenuLabels) {}

        pub fn shutdown(&self) {}
    }

    pub fn hide_window_to_tray(_window: &gpui::Window, _cx: &mut gpui::App) -> bool {
        false
    }

    pub fn show_window_from_tray(window: &gpui::Window, _cx: &mut gpui::App) {
        window.activate_window();
    }

    pub fn trim_working_set() {}

    pub fn cursor_monitor_id() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tray_tests {
    use super::{
        DEFAULT_QUICK_OVERLAY_HOTKEY, GlobalHotkey, HotkeyKey, PRESET_QUICK_OVERLAY_HOTKEYS,
        is_modifier_key_name,
    };

    #[test]
    fn hotkey_parser_accepts_valid_chords_and_normalizes_aliases() {
        let def = GlobalHotkey::parse(DEFAULT_QUICK_OVERLAY_HOTKEY).unwrap();
        assert_eq!(
            def,
            GlobalHotkey {
                ctrl: false,
                alt: true,
                shift: false,
                super_key: false,
                key: HotkeyKey::Space,
            }
        );
        assert_eq!(def.canonical(), "Alt+Space");

        for preset in PRESET_QUICK_OVERLAY_HOTKEYS {
            let parsed = GlobalHotkey::parse(preset).expect("preset must parse");
            assert_eq!(parsed.canonical(), preset);
            assert!(parsed.has_primary_modifier());
        }

        let aliased = GlobalHotkey::parse("control + option + shift + spacebar").unwrap();
        assert_eq!(aliased.canonical(), "Ctrl+Alt+Shift+Space");

        let cmd = GlobalHotkey::parse("cmd+f12").unwrap();
        assert_eq!(cmd.canonical(), "Super+F12");
        assert_eq!(cmd.key, HotkeyKey::Function(12));

        let digit = GlobalHotkey::parse("alt+9").unwrap();
        assert_eq!(digit.canonical(), "Alt+9");
        assert_eq!(digit.key, HotkeyKey::Digit(9));
    }

    #[test]
    fn hotkey_parser_rejects_unmodified_and_malformed_chords() {
        for bad in [
            "",
            "Space",
            "Shift+A",
            "Shift+Space",
            "Ctrl+",
            "+Ctrl+A",
            "Ctrl++Space",
            "Ctrl+Control+K",
            if cfg!(target_os = "macos") {
                "Cmd+Q"
            } else {
                "Ctrl+Q"
            },
            "Ctrl+Alt",
            "Ctrl+A+B",
            "Ctrl+F13",
            "Ctrl+F0",
            "Ctrl+Enter",
        ] {
            assert!(
                GlobalHotkey::parse(bad).is_none(),
                "expected None for {bad:?}"
            );
        }
    }

    #[test]
    fn hotkey_from_gpui_keystroke_enforces_primary_modifier() {
        let plain = gpui::Keystroke::parse("space").unwrap();
        assert!(GlobalHotkey::from_gpui_keystroke(&plain).is_none());

        let shift_only = gpui::Keystroke::parse("shift-k").unwrap();
        assert!(GlobalHotkey::from_gpui_keystroke(&shift_only).is_none());

        let chord = gpui::Keystroke::parse("ctrl-space").unwrap();
        assert_eq!(
            GlobalHotkey::from_gpui_keystroke(&chord)
                .unwrap()
                .canonical(),
            "Ctrl+Space"
        );

        let alt_u = gpui::Keystroke::parse("ctrl-alt-u").unwrap();
        assert_eq!(
            GlobalHotkey::from_gpui_keystroke(&alt_u)
                .unwrap()
                .canonical(),
            "Ctrl+Alt+U"
        );

        assert!(is_modifier_key_name("control"));
        assert!(is_modifier_key_name("Shift"));
        assert!(!is_modifier_key_name("space"));
    }
}
