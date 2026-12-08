#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod editor;
mod image_translate;
mod net;
mod ocr;
mod overlay;
mod record_bar;
mod pin;
mod record;
mod settings;
mod text_window;
mod translate;
mod types;
mod win_util;

use config::{parse_hotkey, Config};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{w, PCWSTR};
use crate::types::Rect;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW, LoadCursorW, LoadIconW,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, TrackPopupMenu, TranslateMessage, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, HICON, IDC_ARROW, IDI_APPLICATION, MB_ICONINFORMATION,
    MB_OK, MF_SEPARATOR, MF_STRING, MSG, SW_HIDE, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::Win32::Graphics::Gdi::HBRUSH;

const WM_TRAY: u32 = WM_APP + 1;
const WM_APP_RECORD_DONE: u32 = WM_APP + 30;
const WM_APP_OPEN_SETTINGS: u32 = WM_APP + 31;
const TRAY_ID: u32 = 1;

const ID_REGION: usize = 1001;
const ID_FULL: usize = 1002;
const ID_WINDOW: usize = 1003;
const ID_RECORD: usize = 1004;
const ID_HISTORY: usize = 1005;
const ID_SETTINGS: usize = 1006;
const ID_ABOUT: usize = 1007;
const ID_EXIT: usize = 1008;

const HK_REGION: i32 = 1;
const HK_FULL: i32 = 2;
const HK_WINDOW: i32 = 3;
const HK_RECORD: i32 = 4;

fn wide(text: &str, buf: &mut [u16]) {
    let encoded: Vec<u16> = text.encode_utf16().take(buf.len().saturating_sub(1)).collect();
    buf.fill(0);
    buf[..encoded.len()].copy_from_slice(&encoded);
}

pub(crate) struct App {
    hwnd: HWND,
    icon: HICON,
    config: Config,
    tray_added: bool,
    record_stop: Option<Arc<AtomicBool>>,
    record_bar: HWND,
    record_path: Option<PathBuf>,
}

impl App {
    fn add_tray(&mut self) {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = self.icon;
        wide("SnapFlow · 截图 / 录屏 / 标注", &mut nid.szTip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
        self.tray_added = true;
    }

    fn remove_tray(&mut self) {
        if !self.tray_added {
            return;
        }
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ID;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.tray_added = false;
    }

    fn notify(&self, title: &str, message: &str) {
        if !self.tray_added {
            return;
        }
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = windows::Win32::UI::Shell::NOTIFY_ICON_INFOTIP_FLAGS(1);
        wide(title, &mut nid.szInfoTitle);
        wide(message, &mut nid.szInfo);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn show_menu(&mut self) {
        unsafe {
            let menu = match CreatePopupMenu() {
                Ok(menu) => menu,
                Err(_) => return,
            };
            let _ = AppendMenuW(menu, MF_STRING, ID_REGION, w!("区域截图    Ctrl+Alt+S"));
            let _ = AppendMenuW(menu, MF_STRING, ID_FULL, w!("全屏截图    Ctrl+Alt+F"));
            let _ = AppendMenuW(menu, MF_STRING, ID_WINDOW, w!("窗口截图    Ctrl+Alt+W"));
            let _ = AppendMenuW(menu, MF_STRING, ID_RECORD, w!("区域录屏    Ctrl+Alt+R"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, ID_HISTORY, w!("历史记录…"));
            let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("设置…"));
            let _ = AppendMenuW(menu, MF_STRING, ID_ABOUT, w!("关于"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("退出"));

            let mut point = windows::Win32::Foundation::POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            self.on_command(command.0 as usize);
        }
    }

    fn on_command(&mut self, command: usize) {
        match command {
            ID_REGION => self.start_region_capture(),
            ID_FULL => self.start_full_capture(),
            ID_WINDOW => self.start_window_capture(),
            ID_RECORD => self.start_region_record(),
            ID_HISTORY => self.open_data_folder(),
            ID_SETTINGS => self.open_settings(),
            ID_ABOUT => {
                unsafe {
                    let _ = MessageBoxW(
                        self.hwnd,
                        w!("SnapFlow 1.0\n原生 Rust / Win32 实现\n截图 · 标注 · OCR · 翻译 · 录屏 · 贴图"),
                        w!("关于 SnapFlow"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
            ID_EXIT => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }

    fn open_settings(&self) {
        settings::open(self as *const App as *mut App);
    }

    fn open_data_folder(&self) {
        let directory = config::data_dir();
        let _ = std::fs::create_dir_all(&directory);
        let _ = std::process::Command::new("explorer").arg(directory).spawn();
    }

    fn reload_hotkeys(&self) {
        self.unregister_hotkeys();
        self.register_hotkeys();
    }

    fn start_region_capture(&mut self) {
        let app = self as *const App as *mut App;
        overlay::select(
            overlay::Mode::Image,
            Box::new(move |result| unsafe {
                match result {
                    overlay::OverlayResult::Selected { rect: _, image } => {
                        editor::open(image);
                    }
                    overlay::OverlayResult::Record(rect) => {
                        (*app).start_recording(rect);
                    }
                    overlay::OverlayResult::Cancelled => {}
                }
            }),
        );
    }

    fn start_full_capture(&mut self) {
        let Some((image, _)) = win_util::capture_virtual() else {
            self.notify("SnapFlow", "屏幕截图失败");
            return;
        };
        editor::open(image);
    }

    fn start_window_capture(&mut self) {
        match win_util::capture_window_at_cursor() {
            Some(image) => editor::open(image),
            None => self.notify("SnapFlow", "未找到窗口：请把鼠标移到目标窗口上再试。"),
        }
    }

    fn start_region_record(&mut self) {
        if let Some(stop) = &self.record_stop {
            stop.store(true, Ordering::SeqCst);
            return;
        }
        let app = self as *const App as *mut App;
        overlay::select(
            overlay::Mode::Record,
            Box::new(move |result| unsafe {
                if let overlay::OverlayResult::Record(rect) = result {
                    (*app).start_recording(rect);
                }
            }),
        );
    }

    fn start_recording(&mut self, rect: Rect) {
        if self.record_stop.is_some() {
            self.notify("SnapFlow", "已经有录制在进行中。");
            return;
        }
        let directory = config::data_dir().join("recordings");
        let _ = std::fs::create_dir_all(&directory);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis())
            .unwrap_or(0);
        let path = directory.join(format!("Rec_{stamp}.mp4"));
        let stop = Arc::new(AtomicBool::new(false));
        self.record_stop = Some(stop.clone());
        self.record_path = Some(path.clone());
        self.record_bar = record_bar::open(stop.clone()).unwrap_or_default();
        let hwnd_value = self.hwnd.0 as isize;
        let fps = self.config.record.fps;
        let audio = self.config.record.audio_source.clone();
        let thread_path = path.clone();
        std::thread::spawn(move || {
            let result = record::record(rect, &thread_path, fps, &audio, stop);
            let message = match result {
                Ok(()) => (true, format!("录制完成：{}", thread_path.display())),
                Err(error) => (false, format!("录制结束：{error}")),
            };
            let pointer = Box::into_raw(Box::new(message));
            unsafe {
                let hwnd = HWND(hwnd_value as *mut c_void);
                let _ = PostMessageW(hwnd, WM_APP_RECORD_DONE, WPARAM(0), LPARAM(pointer as isize));
            }
        });
        self.notify("SnapFlow", "开始录制（Ctrl+Alt+R 或悬浮条停止）");
    }

    fn register_hotkeys(&self) {
        let items = [
            (HK_REGION, self.config.hotkeys.capture_region.as_str()),
            (HK_FULL, self.config.hotkeys.capture_full.as_str()),
            (HK_WINDOW, self.config.hotkeys.capture_window.as_str()),
            (HK_RECORD, self.config.hotkeys.record_region.as_str()),
        ];
        for (id, text) in items {
            if let Some((mods, vk)) = parse_hotkey(text) {
                unsafe {
                    let _ = RegisterHotKey(self.hwnd, id, HOT_KEY_MODIFIERS(mods), vk);
                }
            }
        }
    }

    fn unregister_hotkeys(&self) {
        for id in [HK_REGION, HK_FULL, HK_WINDOW, HK_RECORD] {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam.0 as *const CREATESTRUCTW;
        if !create.is_null() {
            let app = (*create).lpCreateParams as *mut App;
            if !app.is_null() {
                (*app).hwnd = hwnd;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
            }
        }
    }
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *app_ptr;
    match msg {
        WM_TRAY => {
            let event = (lparam.0 as u32) & 0xFFFF;
            if event == WM_LBUTTONDBLCLK {
                app.open_settings();
            } else if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                app.show_menu();
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            match wparam.0 as i32 {
                HK_REGION => app.start_region_capture(),
                HK_FULL => app.start_full_capture(),
                HK_WINDOW => app.start_window_capture(),
                HK_RECORD => app.start_region_record(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_OPEN_SETTINGS => {
            app.open_settings();
            LRESULT(0)
        }
        WM_APP_RECORD_DONE => {
            let pointer = lparam.0 as *mut (bool, String);
            if !pointer.is_null() {
                let (ok, message) = *Box::from_raw(pointer);
                if !app.record_bar.is_invalid() {
                    let _ = PostMessageW(app.record_bar, WM_CLOSE, WPARAM(0), LPARAM(0));
                    app.record_bar = HWND::default();
                }
                app.record_stop = None;
                if ok {
                    if let Some(path) = app.record_path.take() {
                        let _ = std::process::Command::new("cmd")
                            .args(["/C", "start", "", &path.to_string_lossy()])
                            .spawn();
                    }
                } else {
                    app.record_path = None;
                }
                app.notify("SnapFlow", &message);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            app.on_command(wparam.0 & 0xFFFF);
            LRESULT(0)
        }
        WM_DESTROY => {
            app.unregister_hotkeys();
            app.remove_tray();
            let _ = app.config.save();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn run() -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    if std::env::args().any(|arg| arg == "--settings") {
        unsafe {
            if let Ok(existing) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(
                w!("SnapFlowHiddenWindow"),
                PCWSTR::null(),
            ) {
                if !existing.is_invalid() {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        existing,
                        WM_APP_OPEN_SETTINGS,
                        WPARAM(0),
                        LPARAM(0),
                    );
                    return Ok(());
                }
            }
        }
    }

    let mutex = unsafe { CreateMutexW(None, true, w!("SnapFlow.SingleInstance.v1")) };
    if let Ok(handle) = &mutex {
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(*handle);
            }
            unsafe {
                let _ = MessageBoxW(
                    None,
                    w!("SnapFlow 已经在运行，请在系统托盘中查看。"),
                    w!("SnapFlow"),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            return Ok(());
        }
    }

    let instance = unsafe { GetModuleHandleW(None)? };
    let icon = unsafe {
        LoadIconW(instance, PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
    };

    let window_class = w!("SnapFlowHiddenWindow");
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: HINSTANCE(instance.0),
        hIcon: icon,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hbrBackground: HBRUSH(std::ptr::null_mut()),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: window_class,
    };
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err(windows::core::Error::from_win32());
    }

    let mut app = Box::new(App {
        hwnd: HWND::default(),
        icon,
        config: Config::load(),
        tray_added: false,
        record_stop: None,
        record_bar: HWND::default(),
        record_path: None,
    });

    let hwnd = unsafe {
        CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            window_class,
            w!("SnapFlow"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            HINSTANCE(instance.0),
            Some(&mut *app as *mut App as *const c_void),
        )?
    };
    app.hwnd = hwnd;
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    app.add_tray();
    app.register_hotkeys();
    if std::env::args().any(|arg| arg == "--settings") {
        app.open_settings();
    }
    app.notify(
        "SnapFlow 已启动",
        "区域截图 Ctrl+Alt+S · 双击托盘图标打开设置 · 右键菜单",
    );

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        if let Ok(handle) = mutex {
            let _ = CloseHandle(handle);
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        unsafe {
            let text: Vec<u16> = format!("SnapFlow 启动失败：{error}\0").encode_utf16().collect();
            let _ = MessageBoxW(None, PCWSTR(text.as_ptr()), w!("SnapFlow"), MB_OK | MB_ICONINFORMATION);
        }
        std::process::exit(1);
    }
}
