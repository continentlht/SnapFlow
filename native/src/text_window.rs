use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HGDIOBJ,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FW_NORMAL, HBRUSH,
    PAINTSTRUCT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW,
    GetWindowTextW, LoadCursorW, PostMessageW, RegisterClassW, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, ES_AUTOVSCROLL, ES_MULTILINE, GWLP_USERDATA,
    IDC_ARROW, SW_SHOW, WM_APP, WM_COMMAND, WM_CREATE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
    WNDCLASSW, WS_BORDER, WS_CHILD, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    WS_VSCROLL, BS_PUSHBUTTON, WM_SETFONT,
};

use crate::types::ImageBuf;
use crate::win_util;

const ID_EDIT: usize = 4001;
const ID_COPY: usize = 4002;
const ID_TRANSLATE: usize = 4003;
const ID_CLOSE: usize = 4004;
const APP_TRANSLATE: u32 = WM_APP + 40;

struct TextState {
    edit: HWND,
    font: windows::Win32::Graphics::Gdi::HFONT,
    source: String,
}

static CLASS_READY: AtomicBool = AtomicBool::new(false);
const CLASS_NAME: PCWSTR = w!("SnapFlowText");

fn instance() -> windows::Win32::Foundation::HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

fn state<'a>(hwnd: HWND) -> Option<&'a mut TextState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TextState;
    if ptr.is_null() { None } else { Some(unsafe { &mut *ptr }) }
}

pub fn open(text: String) {
    unsafe {
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance(),
                hIcon: Default::default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(std::ptr::null_mut()),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: CLASS_NAME,
            };
            RegisterClassW(&wc);
        }
        let font = CreateFontW(
            -18, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
            DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, DEFAULT_PITCH.0 as u32,
            w!("Microsoft YaHei UI"),
        );
        let state = Box::new(TextState { edit: HWND::default(), font, source: text });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("SnapFlow 文字结果"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            180,
            120,
            760,
            620,
            None,
            None,
            instance(),
            Some(Box::into_raw(state) as *const c_void),
        );
        if let Ok(hwnd) = hwnd {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(hwnd);
        }
    }
}

unsafe fn button(parent: HWND, text: &str, id: usize, x: i32, width: i32, font: windows::Win32::Graphics::Gdi::HFONT) -> HWND {
    let hwnd = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        win_util::wide(text),
        WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
        x,
        540,
        width,
        32,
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

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam.0 as *const CREATESTRUCTW;
        if !create.is_null() {
            let ptr = (*create).lpCreateParams as *mut TextState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }
    }
    let Some(state) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_CREATE => {
            let edit = CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                w!("EDIT"),
                win_util::wide(&state.source),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                        (ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                    ),
                12,
                12,
                720,
                510,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(ID_EDIT as *mut c_void),
                instance(),
                None,
            );
            if let Ok(edit) = edit {
                state.edit = edit;
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(edit, WM_SETFONT, WPARAM(state.font.0 as usize), LPARAM(1));
            }
            button(hwnd, "复制", ID_COPY, 12, 80, state.font);
            button(hwnd, "翻译", ID_TRANSLATE, 100, 80, state.font);
            button(hwnd, "关闭", ID_CLOSE, 648, 80, state.font);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = windows::Win32::Foundation::RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00F7F9FC));
            let _ = FillRect(hdc, &client, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            match id {
                ID_COPY => {
                    let text = read_edit(state.edit);
                    let _ = win_util::copy_text_to_clipboard(&text);
                }
                ID_TRANSLATE => {
                    if state.source.trim().is_empty() {
                        return LRESULT(0);
                    }
                    let source = state.source.clone();
                    let target = {
                        let chinese = source.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count();
                        if chinese * 3 >= source.chars().count() { "en" } else { "zh-CN" }
                    };
                    let hwnd_value = hwnd.0 as isize;
                    std::thread::spawn(move || {
                        let result = crate::translate::translate(&source, target);
                        let text = match result {
                            Ok(text) => format!("{source}\n\n———— 译文 ————\n\n{text}"),
                            Err(error) => format!("{source}\n\n翻译失败：{error}"),
                        };
                        let pointer = Box::into_raw(Box::new(text));
                        unsafe {
                            let _ = PostMessageW(
                                HWND(hwnd_value as *mut c_void),
                                APP_TRANSLATE,
                                WPARAM(0),
                                LPARAM(pointer as isize),
                            );
                        }
                    });
                }
                ID_CLOSE => { let _ = DestroyWindow(hwnd); }
                _ => {}
            }
            LRESULT(0)
        }
        APP_TRANSLATE => {
            let pointer = lparam.0 as *mut String;
            if !pointer.is_null() {
                let text = *Box::from_raw(pointer);
                if !state.edit.is_invalid() {
                    let mut wide: Vec<u16> = text.encode_utf16().collect();
                    wide.push(0);
                    let _ = SetWindowTextW(state.edit, PCWSTR(wide.as_ptr()));
                }
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TextState;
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

unsafe fn read_edit(edit: HWND) -> String {
    if edit.is_invalid() {
        return String::new();
    }
    let mut buffer = [0u16; 65536];
    let length = GetWindowTextW(edit, &mut buffer);
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}
