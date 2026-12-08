use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, HGDIOBJ,
    SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    FW_BOLD, FW_NORMAL, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostQuitMessage, RegisterClassW, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    HWND_TOPMOST, IDC_ARROW, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW, WM_CLOSE, WM_CREATE,
    WM_COMMAND, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETFONT, WM_TIMER, WNDCLASSW,
    WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, BS_PUSHBUTTON,
};

use crate::win_util;

const STOP_ID: usize = 5001;
const TIMER_ID: usize = 1;
static CLASS_READY: AtomicBool = AtomicBool::new(false);
const CLASS_NAME: PCWSTR = w!("SnapFlowRecordBar");

struct BarState {
    stop: Arc<AtomicBool>,
    started: Instant,
    font: windows::Win32::Graphics::Gdi::HFONT,
    big_font: windows::Win32::Graphics::Gdi::HFONT,
    button: HWND,
}

fn instance() -> windows::Win32::Foundation::HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

fn state<'a>(hwnd: HWND) -> Option<&'a mut BarState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut BarState;
    if ptr.is_null() { None } else { Some(unsafe { &mut *ptr }) }
}

pub fn open(stop: Arc<AtomicBool>) -> Option<HWND> {
    unsafe {
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(bar_proc),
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
        let font = CreateFontW(-16, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, DEFAULT_PITCH.0 as u32, w!("Microsoft YaHei UI"));
        let big_font = CreateFontW(-22, 0, 0, 0, FW_BOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, DEFAULT_PITCH.0 as u32, w!("Microsoft YaHei UI"));
        let state = Box::new(BarState { stop, started: Instant::now(), font, big_font, button: HWND::default() });
        let screen_width = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_METRICS_INDEX(0),
        );
        let x = (screen_width - 300).max(20);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("SnapFlow 录制中"),
            WS_POPUP,
            x,
            24,
            280,
            64,
            None,
            None,
            instance(),
            Some(Box::into_raw(state) as *const c_void),
        );
        if let Ok(hwnd) = hwnd {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            Some(hwnd)
        } else {
            None
        }
    }
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam.0 as *const CREATESTRUCTW;
        if !create.is_null() {
            let ptr = (*create).lpCreateParams as *mut BarState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }
    }
    let Some(state) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_CREATE => {
            let button = CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                win_util::wide("停止录制"),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                186,
                18,
                78,
                28,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(STOP_ID as *mut c_void),
                instance(),
                None,
            );
            if let Ok(button) = button {
                state.button = button;
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(button, WM_SETFONT, WPARAM(state.font.0 as usize), LPARAM(1));
            }
            SetTimer(hwnd, TIMER_ID, 1000, None);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let brush = CreateSolidBrush(COLORREF(0x001F1F1F));
            let _ = FillRect(hdc, &client, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let dot = CreateSolidBrush(COLORREF(0x003030E5));
            let dot_rect = RECT { left: 18, top: 26, right: 34, bottom: 42 };
            let _ = FillRect(hdc, &dot_rect, dot);
            let _ = DeleteObject(HGDIOBJ(dot.0));
            let elapsed = state.started.elapsed().as_secs();
            let text = format!("录制中  {:02}:{:02}", elapsed / 60, elapsed % 60);
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00FFFFFF));
            let old = windows::Win32::Graphics::Gdi::SelectObject(hdc, HGDIOBJ(state.big_font.0));
            let mut text_rect = RECT { left: 42, top: 14, right: 185, bottom: 48 };
            let _ = DrawTextW(hdc, &mut wide, &mut text_rect, windows::Win32::Graphics::Gdi::DT_LEFT | windows::Win32::Graphics::Gdi::DT_VCENTER | windows::Win32::Graphics::Gdi::DT_SINGLELINE);
            windows::Win32::Graphics::Gdi::SelectObject(hdc, old);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_COMMAND => {
            if (wparam.0 & 0xFFFF) as usize == STOP_ID {
                state.stop.store(true, Ordering::SeqCst);
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            state.stop.store(true, Ordering::SeqCst);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarState;
            if !ptr.is_null() {
                let st = Box::from_raw(ptr);
                if !st.font.is_invalid() { let _ = DeleteObject(HGDIOBJ(st.font.0)); }
                if !st.big_font.is_invalid() { let _ = DeleteObject(HGDIOBJ(st.big_font.0)); }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
