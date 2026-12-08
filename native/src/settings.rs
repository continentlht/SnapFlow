use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, HGDIOBJ, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, FW_NORMAL, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, GetWindowTextW,
    LoadCursorW, RegisterClassW, SetWindowLongPtrW, SetWindowTextW, ShowWindow, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, SW_SHOW, WM_CLOSE, WM_COMMAND, WM_CREATE,
    WM_NCCREATE, WM_NCDESTROY, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CHILD,
    WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE, BS_PUSHBUTTON, CBS_DROPDOWNLIST,
    CB_ADDSTRING, CB_SETCURSEL, CB_GETCURSEL,
};

use crate::config::{self, Config};
use crate::win_util;

const ID_SAVE: usize = 6001;
const ID_CANCEL: usize = 6002;
const ID_OPEN_DIR: usize = 6003;
const ID_REGION: usize = 6010;
const ID_FULL: usize = 6011;
const ID_WINDOW: usize = 6012;
const ID_RECORD: usize = 6013;
const ID_AUDIO: usize = 6014;
const ID_FPS: usize = 6015;
const ID_COUNTDOWN: usize = 6016;

struct SettingsState {
    config: Config,
    app: *mut crate::App,
    font: windows::Win32::Graphics::Gdi::HFONT,
    edits: Vec<HWND>,
}

unsafe impl Send for SettingsState {}

static CLASS_READY: AtomicBool = AtomicBool::new(false);
const CLASS_NAME: PCWSTR = w!("SnapFlowSettings");

fn instance() -> windows::Win32::Foundation::HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

fn state<'a>(hwnd: HWND) -> Option<&'a mut SettingsState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut SettingsState;
    if ptr.is_null() { None } else { Some(unsafe { &mut *ptr }) }
}

pub fn open(app: *mut crate::App) {
    unsafe {
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(settings_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance(),
                hIcon: Default::default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(std::ptr::null_mut()),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: CLASS_NAME,
            };
            RegisterClassW(&wc);
        }
        let config = (*app).config.clone();
        let font = CreateFontW(
            -17, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32, DEFAULT_PITCH.0 as u32, w!("Microsoft YaHei UI"),
        );
        let state = Box::new(SettingsState { config, app, font, edits: Vec::new() });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("SnapFlow 设置"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            220,
            160,
            560,
            500,
            None,
            None,
            instance(),
            Some(Box::into_raw(state) as *const c_void),
        );
        if let Ok(hwnd) = hwnd {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(hwnd);
        }
    }
}

fn control(parent: HWND, class: PCWSTR, text: &str, style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE, x: i32, y: i32, width: i32, height: i32, id: usize, font: windows::Win32::Graphics::Gdi::HFONT) -> HWND {
    unsafe {
        let hwnd = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            class,
            win_util::wide(text),
            style,
            x,
            y,
            width,
            height,
            parent,
            windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut c_void),
            instance(),
            None,
        );
        if let Ok(hwnd) = hwnd {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            hwnd
        } else {
            HWND::default()
        }
    }
}

fn label(parent: HWND, text: &str, x: i32, y: i32, width: i32, font: windows::Win32::Graphics::Gdi::HFONT) -> HWND {
    control(parent, w!("STATIC"), text, WS_CHILD | WS_VISIBLE, x, y, width, 22, 0, font)
}

fn edit(parent: HWND, text: &str, x: i32, y: i32, width: i32, id: usize, font: windows::Win32::Graphics::Gdi::HFONT) -> HWND {
    control(parent, w!("EDIT"), text, WS_CHILD | WS_VISIBLE | WS_BORDER | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0x0004), x, y, width, 26, id, font)
}

fn combo(parent: HWND, x: i32, y: i32, width: i32, id: usize, font: windows::Win32::Graphics::Gdi::HFONT) -> HWND {
    control(parent, w!("COMBOBOX"), "", WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(CBS_DROPDOWNLIST as u32), x, y, width, 200, id, font)
}

unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam.0 as *const CREATESTRUCTW;
        if !create.is_null() {
            let ptr = (*create).lpCreateParams as *mut SettingsState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }
    }
    let Some(state) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_CREATE => {
            label(hwnd, "快捷键", 20, 16, 200, state.font);
            let hotkeys = [
                ("区域截图", state.config.hotkeys.capture_region.clone(), ID_REGION),
                ("全屏截图", state.config.hotkeys.capture_full.clone(), ID_FULL),
                ("窗口截图", state.config.hotkeys.capture_window.clone(), ID_WINDOW),
                ("区域录屏", state.config.hotkeys.record_region.clone(), ID_RECORD),
            ];
            for (index, (name, value, id)) in hotkeys.into_iter().enumerate() {
                let y = 46 + index as i32 * 34;
                label(hwnd, name, 20, y + 4, 90, state.font);
                let field = edit(hwnd, &value, 120, y, 190, id, state.font);
                state.edits.push(field);
            }
            label(hwnd, "录音来源", 20, 190, 90, state.font);
            let audio = combo(hwnd, 120, 188, 220, ID_AUDIO, state.font);
            let options = ["不录音", "系统声音", "麦克风", "系统声音 + 麦克风"];
            for option in options {
                let mut wide: Vec<u16> = option.encode_utf16().collect();
                wide.push(0);
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(audio, CB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
            }
            let index = match state.config.record.audio_source.as_str() {
                "none" => 0,
                "microphone" => 2,
                "both" => 3,
                _ => 1,
            };
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(audio, CB_SETCURSEL, WPARAM(index), LPARAM(0));

            label(hwnd, "帧率 (5-60)", 20, 232, 90, state.font);
            let fps = edit(hwnd, &state.config.record.fps.to_string(), 120, 230, 80, ID_FPS, state.font);
            state.edits.push(fps);
            label(hwnd, "倒计时 (0-10 秒)", 20, 266, 120, state.font);
            let countdown = edit(hwnd, &state.config.record.countdown.to_string(), 150, 264, 80, ID_COUNTDOWN, state.font);
            state.edits.push(countdown);
            label(hwnd, "设置保存在本机 config.json；录像保存到数据目录。", 20, 304, 500, state.font);
            control(hwnd, w!("BUTTON"), "保存", WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32), 300, 380, 100, 32, ID_SAVE, state.font);
            control(hwnd, w!("BUTTON"), "取消", WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32), 410, 380, 100, 32, ID_CANCEL, state.font);
            control(hwnd, w!("BUTTON"), "打开数据目录", WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32), 20, 380, 140, 32, ID_OPEN_DIR, state.font);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            match id {
                ID_CANCEL => {
                    let _ = DestroyWindow(hwnd);
                }
                ID_OPEN_DIR => {
                    let dir = config::data_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let mut wide: Vec<u16> = dir.to_string_lossy().encode_utf16().chain(Some(0)).collect();
                    unsafe {
                        windows::Win32::UI::Shell::ShellExecuteW(
                            None,
                            w!("open"),
                            PCWSTR(wide.as_ptr()),
                            None,
                            None,
                            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
                        );
                    }
                }
                ID_SAVE => {
                    if save(hwnd, state) {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !ptr.is_null() {
                let st = Box::from_raw(ptr);
                if !st.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(st.font.0));
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn text_of(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    unsafe {
        let length = GetWindowTextW(hwnd, &mut buffer);
        String::from_utf16_lossy(&buffer[..length.max(0) as usize]).trim().to_string()
    }
}

unsafe fn save(hwnd: HWND, state: &mut SettingsState) -> bool {
    let mut result = state.config.clone();
    let keys = [
        result.hotkeys.capture_region.clone(),
        result.hotkeys.capture_full.clone(),
        result.hotkeys.capture_window.clone(),
        result.hotkeys.record_region.clone(),
    ];
    let _ = keys;
    for (index, field) in state.edits.iter().take(4).enumerate() {
        let value = text_of(*field);
        if config::parse_hotkey(&value).is_none() {
            let _ = SetWindowTextW(hwnd, win_util::wide("快捷键格式无效，例如 Ctrl+Alt+S"));
            return false;
        }
        match index {
            0 => result.hotkeys.capture_region = value,
            1 => result.hotkeys.capture_full = value,
            2 => result.hotkeys.capture_window = value,
            3 => result.hotkeys.record_region = value,
            _ => {}
        }
    }
    if state.edits.len() >= 6 {
        if let Ok(fps) = text_of(state.edits[4]).parse::<u32>() {
            result.record.fps = fps.clamp(5, 60);
        }
        if let Ok(countdown) = text_of(state.edits[5]).parse::<u32>() {
            result.record.countdown = countdown.min(10);
        }
    }
    result.record.audio_source = match windows::Win32::UI::WindowsAndMessaging::SendMessageW(
        windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, ID_AUDIO as i32).unwrap_or_default(),
        windows::Win32::UI::WindowsAndMessaging::CB_GETCURSEL,
        WPARAM(0),
        LPARAM(0),
    )
    .0
    {
        0 => "none".into(),
        2 => "microphone".into(),
        3 => "both".into(),
        _ => "system".into(),
    };
    let _ = result.save();
    (*state.app).config = result;
    (*state.app).reload_hotkeys();
    (*state.app).notify("SnapFlow", "设置已保存");
    true
}
