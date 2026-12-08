use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetDC, InvalidateRect,
    LineTo, MoveToEx, ReleaseDC, SelectObject, StretchDIBits, HBRUSH, HGDIOBJ, PAINTSTRUCT, PS_SOLID,
    SRCCOPY, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, GetWindowLongPtrW, LoadCursorW, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenu, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MF_STRING, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_SHOW, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WM_SETFOCUS,
};

use crate::types::{ImageBuf, Rect};
use crate::win_util;

const CLOSE_ID: usize = 3101;
const COPY_ID: usize = 3102;
const RESET_ID: usize = 3103;

struct PinState {
    image: ImageBuf,
    scale: f32,
    dragging: Option<(i32, i32)>,
    saved_scale: f32,
}

static CLASS_READY: AtomicBool = AtomicBool::new(false);
const CLASS_NAME: PCWSTR = w!("SnapFlowPin");

fn instance() -> windows::Win32::Foundation::HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

fn state<'a>(hwnd: HWND) -> Option<&'a mut PinState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PinState;
    if ptr.is_null() { None } else { Some(unsafe { &mut *ptr }) }
}

pub fn show(image: ImageBuf) {
    if image.is_empty() {
        return;
    }
    unsafe {
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(pin_proc),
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
        let cursor = win_util::cursor_pos();
        let max_width = 1600.0_f32;
        let max_height = 900.0_f32;
        let scale = (max_width / image.width as f32)
            .min(max_height / image.height as f32)
            .min(1.0);
        let width = (image.width as f32 * scale) as i32;
        let height = (image.height as f32 * scale) as i32;
        let screen = win_util::virtual_rect();
        let x = (cursor.x - width / 2).clamp(screen.left + 20, (screen.right - width - 20).max(screen.left + 20));
        let y = (cursor.y - height / 2).clamp(screen.top + 20, (screen.bottom - height - 20).max(screen.top + 20));
        let state = Box::new(PinState {
            image,
            scale,
            dragging: None,
            saved_scale: scale,
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("SnapFlow 贴图"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            instance(),
            Some(Box::into_raw(state) as *const c_void),
        );
        if let Ok(hwnd) = hwnd {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(hwnd);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
    }
}

unsafe extern "system" fn pin_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam.0 as *const CREATESTRUCTW;
        if !create.is_null() {
            let ptr = (*create).lpCreateParams as *mut PinState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }
    }
    let Some(state) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
            let bg = CreateSolidBrush(COLORREF(0x001F2329));
            let _ = FillRect(hdc, &client, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));
            let mut info = windows::Win32::Graphics::Gdi::BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = state.image.width as i32;
            info.bmiHeader.biHeight = -(state.image.height as i32);
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = windows::Win32::Graphics::Gdi::BI_RGB.0;
            let _ = StretchDIBits(
                hdc,
                0,
                0,
                client.right,
                client.bottom,
                0,
                0,
                state.image.width as i32,
                state.image.height as i32,
                Some(state.image.pixels.as_ptr() as *const c_void),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            let pen = CreatePen(PS_SOLID, 1, COLORREF(0x00808080));
            let old = SelectObject(hdc, HGDIOBJ(pen.0));
            let brush = windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH);
            let old_brush = SelectObject(hdc, brush);
            let _ = windows::Win32::Graphics::Gdi::Rectangle(hdc, 0, 0, client.right, client.bottom);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let mut rect = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect);
            state.dragging = Some((point.x - rect.left, point.y - rect.top));
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some((dx, dy)) = state.dragging {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    point.x - dx,
                    point.y - dy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            state.dragging = None;
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let factor = if delta > 0 { 1.15 } else { 0.87 };
            state.scale = (state.scale * factor).clamp(0.1, 4.0);
            let width = (state.image.width as f32 * state.scale) as i32;
            let height = (state.image.height as f32 * state.scale) as i32;
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, width, height, SWP_NOMOVE | SWP_SHOWWINDOW);
            let _ = InvalidateRect(hwnd, None, true);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let menu = CreatePopupMenu().unwrap_or_default();
            let _ = AppendMenuW(menu, MF_STRING, COPY_ID, win_util::wide("复制图片"));
            let _ = AppendMenuW(menu, MF_STRING, RESET_ID, win_util::wide("重置大小"));
            let _ = AppendMenuW(menu, MF_STRING, CLOSE_ID, win_util::wide("关闭"));
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(hwnd);
            let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, 0, hwnd, None);
            let _ = DestroyMenu(menu);
            match command.0 as usize {
                COPY_ID => {
                    let _ = win_util::copy_image_to_clipboard(&state.image);
                }
                RESET_ID => {
                    state.scale = state.saved_scale;
                    let width = (state.image.width as f32 * state.scale) as i32;
                    let height = (state.image.height as f32 * state.scale) as i32;
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, width, height, SWP_NOMOVE | SWP_SHOWWINDOW);
                    let _ = InvalidateRect(hwnd, None, true);
                }
                CLOSE_ID => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x1B {
                let _ = DestroyWindow(hwnd);
            } else if wparam.0 == 0x43 && (GetKeyState(0x11) as u16 & 0x8000) != 0 {
                let _ = win_util::copy_image_to_clipboard(&state.image);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PinState;
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
