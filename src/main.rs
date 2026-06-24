#![windows_subsystem = "windows"]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, GetSystemMetrics, GetWindowLongPtrW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWLP_WNDPROC, GWL_EXSTYLE, SM_CXSCREEN, SM_CYSCREEN, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WNDPROC, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};

slint::slint! {
    import { LineEdit, ListView } from "std-widgets.slint";

    export component MainWindow inherits Window {
        title: "Launcher";
        width: 640px;
        height: 420px;
        no-frame: true;
        always-on-top: true;
        background: #1c1c1ef0;

        in-out property <string> query: "";
        in property <[string]> result-names: [];

        callback query-changed(string);
        callback item-activated(int);
        callback escape-pressed();

        forward-focus: search-input;

        FocusScope {
            width: parent.width;
            height: parent.height;

            capture-key-pressed(event) => {
                if (event.text == Key.Escape) {
                    escape-pressed();
                    accept
                } else {
                    reject
                }
            }

            VerticalLayout {
                padding: 20px;
                spacing: 12px;

                search-input := LineEdit {
                    placeholder-text: "Type to search apps...";
                    font-size: 22px;
                    height: 46px;
                    text <=> query;
                    edited(text) => { query-changed(text); }
                    accepted(text) => { item-activated(0); }
                }

                ListView {
                    for name[i] in result-names : Rectangle {
                        height: 42px;
                        background: row-area.has-hover ? #3a3a3a : transparent;
                        border-radius: 8px;

                        Text {
                            text: name;
                            color: white;
                            font-size: 16px;
                            vertical-alignment: center;
                            x: 14px;
                        }

                        row-area := TouchArea {
                            clicked => { item-activated(i); }
                        }
                    }
                }
            }
        }
    }
}

const WINDOW_WIDTH: i32 = 640;
const WINDOW_HEIGHT: i32 = 420;
const MAX_RESULTS: usize = 8;

struct AppEntry {
    name: String,
    name_lower: String,
    target: String,
}

const BUILTIN_APPS: &[(&str, &str)] = &[
    ("Notepad", "notepad.exe"),
    ("Calculator", "calc.exe"),
    ("Browser", "https://www.bing.com"),
    ("Terminal", "cmd.exe"),
    ("File Explorer", "explorer.exe"),
    ("Paint", "mspaint.exe"),
    ("Task Manager", "taskmgr.exe"),
    ("Control Panel", "control.exe"),
];

static ORIGINAL_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static IS_VISIBLE: AtomicBool = AtomicBool::new(false);

fn current_hwnd() -> Option<HWND> {
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        None
    } else {
        Some(HWND(raw as *mut core::ffi::c_void))
    }
}

fn set_current_hwnd(hwnd: HWND) {
    MAIN_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
}

unsafe extern "system" fn wndproc_hook(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ACTIVATE {
        let activation_state = (wparam.0 & 0xFFFF) as u32;
        if activation_state == WA_INACTIVE && IS_VISIBLE.load(Ordering::SeqCst) {
            IS_VISIBLE.store(false, Ordering::SeqCst);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    let original = ORIGINAL_WNDPROC.load(Ordering::SeqCst);
    let original_proc: WNDPROC = std::mem::transmute::<isize, WNDPROC>(original);
    CallWindowProcW(original_proc, hwnd, msg, wparam, lparam)
}

fn native_hwnd(window: &slint::Window) -> HWND {
    let slint_handle = window.window_handle();
    let handle = slint_handle
        .window_handle()
        .expect("native window handle is unavailable; the window must be shown first");
    match handle.as_raw() {
        RawWindowHandle::Win32(win32_handle) => {
            HWND(win32_handle.hwnd.get() as *mut core::ffi::c_void)
        }
        _ => panic!("expected a Win32 window handle on this platform"),
    }
}

fn install_native_window_behavior(hwnd: HWND) {
    unsafe {
        let current_ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut new_ex_style = current_ex_style as u32;
        new_ex_style &= !WS_EX_APPWINDOW.0;
        new_ex_style |= WS_EX_TOOLWINDOW.0;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex_style as isize);

        let hook_ptr = wndproc_hook as *const () as usize as isize;
        let previous_proc = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hook_ptr);
        ORIGINAL_WNDPROC.store(previous_proc, Ordering::SeqCst);
    }
}

fn show_centered(hwnd: HWND) {
    unsafe {
        let screen_width = GetSystemMetrics(SM_CXSCREEN);
        let screen_height = GetSystemMetrics(SM_CYSCREEN);
        let x = ((screen_width - WINDOW_WIDTH) / 2).max(0);
        let y = ((screen_height - WINDOW_HEIGHT) / 2).max(0);

        let _ = SetWindowPos(hwnd, HWND::default(), x, y, 0, 0, SWP_NOZORDER | SWP_NOSIZE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    IS_VISIBLE.store(true, Ordering::SeqCst);
}

fn hide_native(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    IS_VISIBLE.store(false, Ordering::SeqCst);
}

fn collect_lnk_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lnk_files(&path, out);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
}

fn discover_apps() -> Vec<AppEntry> {
    let mut apps = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for (name, target) in BUILTIN_APPS {
        let lower = name.to_lowercase();
        if seen.insert(lower.clone()) {
            apps.push(AppEntry {
                name: name.to_string(),
                name_lower: lower,
                target: target.to_string(),
            });
        }
    }

    let mut start_menu_roots: Vec<PathBuf> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        start_menu_roots
            .push(PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Ok(program_data) = std::env::var("ProgramData") {
        start_menu_roots
            .push(PathBuf::from(program_data).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }

    let mut shortcuts = Vec::new();
    for root in &start_menu_roots {
        collect_lnk_files(root, &mut shortcuts);
    }

    for path in shortcuts {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_lowercase();
        if seen.insert(lower.clone()) {
            apps.push(AppEntry {
                name: stem.to_string(),
                name_lower: lower,
                target: path.to_string_lossy().into_owned(),
            });
        }
    }

    apps.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    apps
}

fn matching_names(apps: &[AppEntry], query: &str) -> Vec<SharedString> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return apps
            .iter()
            .take(MAX_RESULTS)
            .map(|app| SharedString::from(app.name.as_str()))
            .collect();
    }

    let mut starts_with = Vec::new();
    let mut contains = Vec::new();
    for app in apps {
        if app.name_lower.starts_with(&needle) {
            starts_with.push(app);
        } else if app.name_lower.contains(&needle) {
            contains.push(app);
        }
    }

    starts_with
        .into_iter()
        .chain(contains)
        .take(MAX_RESULTS)
        .map(|app| SharedString::from(app.name.as_str()))
        .collect()
}

fn launch_app_by_name(apps: &[AppEntry], name: &str) {
    if let Some(app) = apps.iter().find(|candidate| candidate.name == name) {
        let _ = Command::new("cmd")
            .args(["/C", "start", "", app.target.as_str()])
            .spawn();
    }
}

fn main() {
    let apps = Rc::new(discover_apps());

    let main_window = MainWindow::new().expect("failed to create the launcher window");
    main_window.set_result_names(ModelRc::new(VecModel::from(matching_names(&apps, ""))));
    main_window
        .show()
        .expect("failed to request creation of the native window");

    {
        let weak_window = main_window.as_weak();
        let apps = apps.clone();
        main_window.on_query_changed(move |text| {
            if let Some(window) = weak_window.upgrade() {
                let names = matching_names(&apps, text.as_str());
                window.set_result_names(ModelRc::new(VecModel::from(names)));
            }
        });
    }

    {
        let weak_window = main_window.as_weak();
        let apps = apps.clone();
        main_window.on_item_activated(move |index| {
            if let Some(window) = weak_window.upgrade() {
                let names = window.get_result_names();
                if let Some(name) = names.row_data(index as usize) {
                    launch_app_by_name(&apps, name.as_str());
                }
            }
            if let Some(hwnd) = current_hwnd() {
                hide_native(hwnd);
            }
        });
    }

    main_window.on_escape_pressed(move || {
        if let Some(hwnd) = current_hwnd() {
            hide_native(hwnd);
        }
    });

    let hotkey_manager =
        GlobalHotKeyManager::new().expect("failed to initialize the global hotkey manager");
    let toggle_hotkey = HotKey::new(Some(Modifiers::ALT), Code::Space);
    hotkey_manager
        .register(toggle_hotkey)
        .expect("failed to register the Alt+Space hotkey");
    let toggle_hotkey_id = toggle_hotkey.id();

    let hotkey_poll_timer = Timer::default();
    {
        let weak_window = main_window.as_weak();
        let apps = apps.clone();
        hotkey_poll_timer.start(TimerMode::Repeated, Duration::from_millis(40), move || {
            if let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
                if event.id == toggle_hotkey_id && event.state == HotKeyState::Pressed {
                    if let (Some(window), Some(hwnd)) = (weak_window.upgrade(), current_hwnd()) {
                        if IS_VISIBLE.load(Ordering::SeqCst) {
                            hide_native(hwnd);
                        } else {
                            window.set_query(SharedString::new());
                            window.set_result_names(ModelRc::new(VecModel::from(matching_names(
                                &apps, "",
                            ))));
                            show_centered(hwnd);
                        }
                    }
                }
            }
        });
    }

    {
        let weak_window = main_window.as_weak();
        Timer::single_shot(Duration::from_millis(30), move || {
            if let Some(window) = weak_window.upgrade() {
                let hwnd = native_hwnd(window.window());
                set_current_hwnd(hwnd);
                install_native_window_behavior(hwnd);
                hide_native(hwnd);
            }
        });
    }

    slint::run_event_loop().expect("the Slint event loop exited with an error");

    drop(hotkey_poll_timer);
    drop(hotkey_manager);
}
