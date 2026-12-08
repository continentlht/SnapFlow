use std::ffi::c_void;
use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetCursorPos, GetSystemMetrics, GetWindowRect, IsWindow,
    MessageBoxW, WindowFromPoint, GA_ROOT, MB_ICONERROR, MB_OK, SYSTEM_METRICS_INDEX,
};

use crate::types::{ImageBuf, Rect};

pub const CF_DIB: u32 = 8;
const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

pub fn virtual_rect() -> Rect {
    unsafe {
        let mut x = GetSystemMetrics(SYSTEM_METRICS_INDEX(SM_XVIRTUALSCREEN));
        let mut y = GetSystemMetrics(SYSTEM_METRICS_INDEX(SM_YVIRTUALSCREEN));
        let mut width = GetSystemMetrics(SYSTEM_METRICS_INDEX(SM_CXVIRTUALSCREEN));
        let mut height = GetSystemMetrics(SYSTEM_METRICS_INDEX(SM_CYVIRTUALSCREEN));
        if width <= 0 || height <= 0 {
            x = 0;
            y = 0;
            width = GetSystemMetrics(SYSTEM_METRICS_INDEX(0));
            height = GetSystemMetrics(SYSTEM_METRICS_INDEX(1));
        }
        Rect::new(x, y, x + width, y + height)
    }
}

pub fn cursor_pos() -> POINT {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    point
}

pub fn capture_rect(rect: Rect) -> Option<ImageBuf> {
    if rect.is_empty() {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, rect.width(), rect.height());
        let old = SelectObject(mem, HGDIOBJ(bitmap.0));
        let ok = BitBlt(
            mem,
            0,
            0,
            rect.width(),
            rect.height(),
            screen,
            rect.left,
            rect.top,
            SRCCOPY | CAPTUREBLT,
        )
        .is_ok();
        let mut result = None;
        if ok {
            result = read_bitmap(mem, bitmap, rect.width(), rect.height());
        }
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        result
    }
}

unsafe fn read_bitmap(hdc: HDC, bitmap: HBITMAP, width: i32, height: i32) -> Option<ImageBuf> {
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB.0;
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    let lines = GetDIBits(
        hdc,
        bitmap,
        0,
        height as u32,
        Some(pixels.as_mut_ptr() as *mut c_void),
        &mut info,
        DIB_RGB_COLORS,
    );
    if lines == 0 {
        return None;
    }
    for chunk in pixels.chunks_exact_mut(4) {
        chunk[3] = 255;
    }
    Some(ImageBuf { width: width as u32, height: height as u32, pixels })
}

pub fn capture_virtual() -> Option<(ImageBuf, Rect)> {
    let rect = virtual_rect();
    capture_rect(rect).map(|image| (image, rect))
}

pub fn window_rect(hwnd: HWND) -> Option<Rect> {
    if !unsafe { IsWindow(hwnd) }.as_bool() {
        return None;
    }
    let mut rect = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
    }
    let result = Rect::new(rect.left, rect.top, rect.right, rect.bottom);
    if result.is_empty() { None } else { Some(result) }
}

pub fn window_under_cursor() -> Option<HWND> {
    let point = cursor_pos();
    unsafe {
        let hwnd = WindowFromPoint(point);
        if hwnd.is_invalid() {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        if root.is_invalid() { Some(hwnd) } else { Some(root) }
    }
}

pub fn capture_window_at_cursor() -> Option<ImageBuf> {
    let hwnd = window_under_cursor()?;
    let mut class = [0u16; 128];
    unsafe {
        let length = GetClassNameW(hwnd, &mut class);
        let name = String::from_utf16_lossy(&class[..length.max(0) as usize]);
        if name == "Progman" || name == "WorkerW" || name == "Shell_TrayWnd" {
            return None;
        }
    }
    let rect = window_rect(hwnd)?;
    if rect.width() < 8 || rect.height() < 8 {
        return None;
    }
    capture_rect(rect)
}

pub fn window_title(hwnd: HWND) -> String {
    let mut buffer = [0u16; 512];
    unsafe {
        let length = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buffer);
        String::from_utf16_lossy(&buffer[..length.max(0) as usize])
    }
}

pub fn copy_image_to_clipboard(image: &ImageBuf) -> bool {
    if image.is_empty() {
        return false;
    }
    let width = image.width as i32;
    let height = image.height as i32;
    let header_size = size_of::<BITMAPINFOHEADER>();
    let stride = width as usize * 4;
    let total = header_size + stride * height as usize;
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, total);
        let handle = match handle {
            Ok(handle) if !handle.is_invalid() => handle,
            _ => return false,
        };
        let pointer = GlobalLock(handle);
        if pointer.is_null() {
            return false;
        }
        let data = pointer as *mut u8;
        std::ptr::write_bytes(data, 0, header_size);
        let header = &mut *(data as *mut BITMAPINFOHEADER);
        header.biSize = header_size as u32;
        header.biWidth = width;
        header.biHeight = height; // bottom-up for CF_DIB
        header.biPlanes = 1;
        header.biBitCount = 32;
        header.biCompression = BI_RGB.0;
        header.biSizeImage = (stride * height as usize) as u32;
        let destination = data.add(header_size);
        for row in 0..height as usize {
            let src_row = height as usize - 1 - row;
            std::ptr::copy_nonoverlapping(
                image.pixels.as_ptr().add(src_row * stride),
                destination.add(row * stride),
                stride,
            );
        }
        let _ = GlobalUnlock(handle);
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let _ = SetClipboardData(CF_DIB, windows::Win32::Foundation::HANDLE(handle.0));
        let _ = CloseClipboard();
        true
    }
}

pub fn copy_text_to_clipboard(text: &str) -> bool {
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let size = wide.len() * 2;
        let handle = match GlobalAlloc(GMEM_MOVEABLE, size) {
            Ok(handle) if !handle.is_invalid() => handle,
            _ => {
                let _ = CloseClipboard();
                return false;
            }
        };
        let pointer = GlobalLock(handle);
        if pointer.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, pointer as *mut u8, size);
        let _ = GlobalUnlock(handle);
        let _ = SetClipboardData(13, windows::Win32::Foundation::HANDLE(handle.0));
        let _ = CloseClipboard();
        true
    }
}

pub fn message_box(title: &str, text: &str) {
    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let _ = MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_OK | MB_ICONERROR);
    }
}

thread_local! {
    static WIDE_BUFFER: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn wide(text: &str) -> PCWSTR {
    WIDE_BUFFER.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        buffer.extend(text.encode_utf16());
        buffer.push(0);
        PCWSTR(buffer.as_ptr())
    })
}

pub fn rect_to_rect(rect: Rect) -> RECT {
    RECT { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
}

pub fn is_true(value: windows::Win32::Foundation::BOOL) -> bool {
    value == TRUE
}
