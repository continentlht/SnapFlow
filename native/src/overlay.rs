use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AlphaBlend, BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, InvalidateRect, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, StretchDIBits, AC_SRC_OVER, BLENDFUNCTION,
    DIB_RGB_COLORS, HBRUSH, HGDIOBJ, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, LoadCursorW,
    RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, IDC_CROSS, SW_SHOW, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::types::{ImageBuf, Rect};
use crate::win_util;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Image,
    Record,
}

pub enum OverlayResult {
    Selected { rect: Rect, image: ImageBuf },
    Record(Rect),
    Cancelled,
}

struct OverlayState {
    frozen: ImageBuf,
    virtual_rect: Rect,
    mode: Mode,
    start: Option<(i32, i32)>,
    current: (i32, i32),
    dragging: bool,
    callback: Option<Box<dyn FnOnce(OverlayResult)>>,
    black_dc: windows::Win32::Graphics::Gdi::HDC,
    black_bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
}

static CLASS_READY: AtomicBool = AtomicBool::new(false);
const CLASS_NAME: PCWSTR = w!("SnapFlowOverlay");

pub fn select(mode: Mode, callback: Box<dyn FnOnce(OverlayResult)>) {
    let Some((frozen, virtual_rect)) = win_util::capture_virtual() else {
        callback(OverlayResult::Cancelled);
        return;
    };
    unsafe {
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: windows::Win32::Foundation::HINSTANCE(instance.0),
                hIcon: Default::default(),
                hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
                hbrBackground: HBRUSH(std::ptr::null_mut()),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: CLASS_NAME,
            };
            RegisterClassW(&wc);
        }
        let screen = GetDC(None);
        let black_dc = CreateCompatibleDC(screen);
        let black_bitmap = CreateCompatibleBitmap(screen, 1, 1);
        let old = SelectObject(black_dc, HGDIOBJ(black_bitmap.0));
        let _ = BitBlt(black_dc, 0, 0, 1, 1, screen, 0, 0, SRCCOPY);
        let _ = FillRect(black_dc, &windows::Win32::Foundation::RECT { left: 0, top: 0, right: 1, bottom: 1 }, CreateSolidBrush(COLORREF(0)));
        SelectObject(black_dc, old);
        ReleaseDC(None, screen);

        let state = Box::new(OverlayState {
            frozen,
            virtual_rect,
            mode,
            start: None,
            current: (virtual_rect.left, virtual_rect.top),
            dragging: false,
            callback: Some(callback),
            black_dc,
            black_bitmap,
        });
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("选择区域"),
            WS_POPUP,
            virtual_rect.left,
            virtual_rect.top,
            virtual_rect.width(),
            virtual_rect.height(),
            None,
            None,
            windows::Win32::Foundation::HINSTANCE(instance.0),
            Some(Box::into_raw(state) as *const c_void),
        );
        if let Ok(hwnd) = hwnd {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
}
    }
}

fn state<'a>(hwnd: HWND) -> Option<&'a mut OverlayState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut OverlayState;
    if ptr.is_null() { None } else { Some(unsafe { &mut *ptr }) }
}

unsafe fn finish(hwnd: HWND) {
    let _ = DestroyWindow(hwnd);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam.0 as *const CREATESTRUCTW;
        if !create.is_null() {
            let state = (*create).lpCreateParams as *mut OverlayState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        }
    }
    let Some(state) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            draw(hwnd, hdc, state);
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            state.current = (x, y);
            if state.dragging {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            state.start = Some((x, y));
            state.current = (x, y);
            state.dragging = true;
            SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.dragging {
                state.dragging = false;
                let _ = ReleaseCapture();
                let rect = selection(state);
                if rect.width() >= 8 && rect.height() >= 8 {
                    let callback = state.callback.take();
                    if let Some(callback) = callback {
                        match state.mode {
                            Mode::Image => {
                                let cropped = state.frozen.crop(rect);
                                callback(OverlayResult::Selected { rect, image: cropped });
                            }
                            Mode::Record => callback(OverlayResult::Record(rect)),
                        }
                    }
                    finish(hwnd);
                } else {
                    state.start = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            cancel(hwnd, state);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            match wparam.0 as u16 {
                27 => cancel(hwnd, state),
                13 => {
                    let rect = selection(state);
                    if rect.width() >= 8 && rect.height() >= 8 {
                        if let Some(callback) = state.callback.take() {
                            match state.mode {
                                Mode::Image => {
                                    let cropped = state.frozen.crop(rect);
                                    callback(OverlayResult::Selected { rect, image: cropped });
                                }
                                Mode::Record => callback(OverlayResult::Record(rect)),
                            }
                        }
                        finish(hwnd);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayState;
            if !ptr.is_null() {
                let mut state = Box::from_raw(ptr);
                let dc = state.black_dc;
                let bitmap = state.black_bitmap;
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(dc);
                if let Some(callback) = state.callback.take() {
                    callback(OverlayResult::Cancelled);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn cancel(hwnd: HWND, state: &mut OverlayState) {
    if let Some(callback) = state.callback.take() {
        callback(OverlayResult::Cancelled);
    }
    let _ = DestroyWindow(hwnd);
}

fn selection(state: &OverlayState) -> Rect {
    let Some((sx, sy)) = state.start else {
        return Rect::default();
    };
    let (cx, cy) = state.current;
    Rect::new(sx.min(cx), sy.min(cy), sx.max(cx), sy.max(cy))
}

unsafe fn draw(hwnd: HWND, hdc: windows::Win32::Graphics::Gdi::HDC, state: &OverlayState) {
    let mut client = windows::Win32::Foundation::RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let width = state.frozen.width as i32;
    let height = state.frozen.height as i32;
    let _ = StretchDIBits(
        hdc,
        0,
        0,
        width,
        height,
        0,
        0,
        width,
        height,
        Some(state.frozen.pixels.as_ptr() as *const c_void),
        &dib_info(width, height),
        DIB_RGB_COLORS,
        SRCCOPY,
    );
    let rect = selection(state);
    if rect.is_empty() {
        dim(hdc, Rect::new(0, 0, width, height), state);
    } else {
        dim(hdc, Rect::new(0, 0, width, rect.top), state);
        dim(hdc, Rect::new(0, rect.bottom, width, height), state);
        dim(hdc, Rect::new(0, rect.top, rect.left, rect.bottom), state);
        dim(hdc, Rect::new(rect.right, rect.top, width, rect.bottom), state);
        let pen = windows::Win32::Graphics::Gdi::CreatePen(
            windows::Win32::Graphics::Gdi::PS_SOLID,
            2,
            COLORREF(0x00E0_7A25),
        );
        let old = SelectObject(hdc, HGDIOBJ(pen.0));
        let brush = windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH);
        let old_brush = SelectObject(hdc, brush);
        let _ = windows::Win32::Graphics::Gdi::Rectangle(hdc, rect.left, rect.top, rect.right, rect.bottom);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        draw_handles(hdc, rect);
        draw_size(hdc, rect);
    }
    draw_hint(hdc, width, height, state.mode);
}

fn dib_info(width: i32, height: i32) -> windows::Win32::Graphics::Gdi::BITMAPINFO {
    let mut info = windows::Win32::Graphics::Gdi::BITMAPINFO::default();
    info.bmiHeader.biSize = std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = windows::Win32::Graphics::Gdi::BI_RGB.0;
    info
}

unsafe fn dim(hdc: windows::Win32::Graphics::Gdi::HDC, rect: Rect, state: &OverlayState) {
    if rect.is_empty() {
        return;
    }
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 110,
        AlphaFormat: 0,
    };
    let ok = AlphaBlend(
        hdc,
        rect.left,
        rect.top,
        rect.width(),
        rect.height(),
        state.black_dc,
        0,
        0,
        1,
        1,
        blend,
    )
    .as_bool();
    if !ok {
        let brush = CreateSolidBrush(COLORREF(0x00202020));
        let mut fill = windows::Win32::Foundation::RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let _ = FillRect(hdc, &mut fill, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

unsafe fn draw_handles(hdc: windows::Win32::Graphics::Gdi::HDC, rect: Rect) {
    let points = [
        (rect.left, rect.top),
        ((rect.left + rect.right) / 2, rect.top),
        (rect.right, rect.top),
        (rect.right, (rect.top + rect.bottom) / 2),
        (rect.right, rect.bottom),
        ((rect.left + rect.right) / 2, rect.bottom),
        (rect.left, rect.bottom),
        (rect.left, (rect.top + rect.bottom) / 2),
    ];
    let brush = windows::Win32::Graphics::Gdi::CreateSolidBrush(COLORREF(0x00FFFFFF));
    let old = SelectObject(hdc, HGDIOBJ(brush.0));
    for (x, y) in points {
        let _ = windows::Win32::Graphics::Gdi::Rectangle(hdc, x - 4, y - 4, x + 5, y + 5);
    }
    SelectObject(hdc, old);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn draw_size(hdc: windows::Win32::Graphics::Gdi::HDC, rect: Rect) {
    let text = format!("{} × {}", rect.width(), rect.height());
    let text_wide: Vec<u16> = text.encode_utf16().collect();
    let mut box_rect = windows::Win32::Foundation::RECT {
        left: rect.left,
        top: if rect.top > 30 { rect.top - 30 } else { rect.top + 6 },
        right: rect.left + 110,
        bottom: if rect.top > 30 { rect.top - 6 } else { rect.top + 30 },
    };
    let brush = CreateSolidBrush(COLORREF(0x00202020));
    let _ = FillRect(hdc, &box_rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(0x00FFFFFF));
    let _ = DrawTextW(hdc, &mut text_wide.clone(), &mut box_rect, windows::Win32::Graphics::Gdi::DT_CENTER | windows::Win32::Graphics::Gdi::DT_VCENTER | windows::Win32::Graphics::Gdi::DT_SINGLELINE);
}

unsafe fn draw_hint(hdc: windows::Win32::Graphics::Gdi::HDC, width: i32, height: i32, mode: Mode) {
    let text = match mode {
        Mode::Image => "拖动选择截图区域  ·  松开鼠标进入编辑  ·  Esc / 右键取消",
        Mode::Record => "拖动选择录制区域  ·  松开鼠标开始倒计时  ·  Esc / 右键取消",
    };
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rect = windows::Win32::Foundation::RECT {
        left: width / 2 - 260,
        top: height - 90,
        right: width / 2 + 260,
        bottom: height - 52,
    };
    let brush = CreateSolidBrush(COLORREF(0x00202020));
    let _ = FillRect(hdc, &rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(0x00FFFFFF));
    let _ = DrawTextW(hdc, &mut wide, &mut rect, windows::Win32::Graphics::Gdi::DT_CENTER | windows::Win32::Graphics::Gdi::DT_VCENTER | windows::Win32::Graphics::Gdi::DT_SINGLELINE);
}
