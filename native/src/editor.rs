use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, GetDC,
    InvalidateRect, LineTo, MoveToEx, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    StretchBlt, StretchDIBits, TextOutW, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLORONCOLOR,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, FW_NORMAL, HBRUSH, HDC, HFONT, HGDIOBJ,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, GetClientRect, GetWindowLongPtrW, GetWindowTextW, LoadCursorW,
    MessageBoxW, RegisterClassW, SetWindowLongPtrW, SetWindowTextW, ShowWindow, TrackPopupMenu,
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, MB_ICONINFORMATION, MB_OK,
    MF_STRING, SW_SHOW, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_COMMAND, WM_CREATE, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN,
    WM_SIZE,
    WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CHILD, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    ES_AUTOHSCROLL, BS_PUSHBUTTON,
};

use crate::types::{ImageBuf, Rect};
use crate::win_util;

const TOOL_BASE: usize = 2000;
const ID_SELECT: usize = 2000;
const ID_PEN: usize = 2001;
const ID_MARKER: usize = 2002;
const ID_RECT: usize = 2003;
const ID_ELLIPSE: usize = 2004;
const ID_ARROW: usize = 2005;
const ID_TEXT: usize = 2006;
const ID_MOSAIC: usize = 2007;
const ID_CROP: usize = 2008;
const ID_UNDO: usize = 2009;
const ID_REDO: usize = 2010;
const ID_COLOR: usize = 2011;
const ID_WIDTH: usize = 2012;
const ID_SAVE: usize = 2013;
const ID_COPY: usize = 2014;
const ID_PIN: usize = 2015;
const ID_OCR: usize = 2016;
const ID_TRANSLATE: usize = 2017;
const ID_CLOSE: usize = 2018;
const ID_TRANSLATE_IMAGE: usize = 2019;
const ID_EDIT_TEXT: usize = 2100;

const APP_OCR: u32 = WM_APP + 20;
const APP_TRANSLATED_IMAGE: u32 = WM_APP + 21;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tool {
    Select,
    Pen,
    Marker,
    Rect,
    Ellipse,
    Arrow,
    Text,
    Mosaic,
    Crop,
}

#[derive(Clone, Debug)]
struct Annotation {
    tool: Tool,
    points: Vec<(f32, f32)>,
    color: u32,
    width: i32,
    text: String,
}

impl Annotation {
    fn bounds(&self) -> Rect {
        if self.points.is_empty() {
            return Rect::default();
        }
        let mut left = f32::MAX;
        let mut top = f32::MAX;
        let mut right = f32::MIN;
        let mut bottom = f32::MIN;
        for (x, y) in &self.points {
            left = left.min(*x);
            top = top.min(*y);
            right = right.max(*x);
            bottom = bottom.max(*y);
        }
        let pad = self.width as f32 * 0.6 + 4.0;
        Rect::new(
            (left - pad) as i32,
            (top - pad) as i32,
            (right + pad) as i32,
            (bottom + pad) as i32,
        )
    }
}

struct EditorState {
    base: ImageBuf,
    annotations: Vec<Annotation>,
    undo: Vec<Vec<Annotation>>,
    redo: Vec<Vec<Annotation>>,
    tool: Tool,
    color: u32,
    width: i32,
    drag_start: Option<(f32, f32)>,
    drag_current: (f32, f32),
    active: Option<Annotation>,
    canvas: HWND,
    status: HWND,
    font: HFONT,
    fit_scale: f32,
    fit_origin: (i32, i32),
    text_edit: HWND,
    text_origin: (f32, f32),
    last_ocr: String,
}

static mut TEXT_EDIT_OWNER: isize = 0;
static mut TEXT_EDIT_ORIGIN: (f32, f32) = (0.0, 0.0);
static mut TEXT_EDIT_OLD_PROC: isize = 0;

static EDITOR_CLASS_READY: AtomicBool = AtomicBool::new(false);
static CANVAS_CLASS_READY: AtomicBool = AtomicBool::new(false);
const EDITOR_CLASS: PCWSTR = w!("SnapFlowEditor");
const CANVAS_CLASS: PCWSTR = w!("SnapFlowCanvas");

fn instance() -> windows::Win32::Foundation::HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

fn state<'a>(hwnd: HWND) -> Option<&'a mut EditorState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut EditorState;
    if ptr.is_null() { None } else { Some(unsafe { &mut *ptr }) }
}

fn canvas_state<'a>(hwnd: HWND) -> Option<&'a mut EditorState> {
    state(hwnd)
}

pub fn open(image: ImageBuf) {
    if image.is_empty() {
        return;
    }
    let image = if image.width > 2560 || image.height > 1440 {
        let scale = (2560.0 / image.width as f32).min(1440.0 / image.height as f32);
        image.scaled(
            (image.width as f32 * scale) as u32,
            (image.height as f32 * scale) as u32,
        )
    } else {
        image
    };
    unsafe {
        if !EDITOR_CLASS_READY.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(editor_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance(),
                hIcon: Default::default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(std::ptr::null_mut()),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: EDITOR_CLASS,
            };
            RegisterClassW(&wc);
        }
        if !CANVAS_CLASS_READY.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(canvas_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance(),
                hIcon: Default::default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(std::ptr::null_mut()),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: CANVAS_CLASS,
            };
            RegisterClassW(&wc);
        }
        let font = CreateFontW(
            -18, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
            DEFAULT_CHARSET.0 as u32, windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, DEFAULT_PITCH.0 as u32,
            w!("Microsoft YaHei UI"),
        );
        let state = Box::new(EditorState {
            base: image,
            annotations: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            tool: Tool::Select,
            color: 0x00FF3B30,
            width: 4,
            drag_start: None,
            drag_current: (0.0, 0.0),
            active: None,
            canvas: HWND::default(),
            status: HWND::default(),
            font,
            fit_scale: 1.0,
            fit_origin: (0, 0),
            text_edit: HWND::default(),
            text_origin: (0.0, 0.0),
            last_ocr: String::new(),
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            EDITOR_CLASS,
            w!("SnapFlow 标注"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            120,
            80,
            1280,
            820,
            None,
            None,
            instance(),
            Some(Box::into_raw(state) as *const c_void),
        );
        if let Ok(hwnd) = hwnd {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
    }
}

fn create_button(parent: HWND, text: &str, id: usize, x: i32, width: i32, y: i32, font: HFONT) -> HWND {
    unsafe {
        let button = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            win_util::wide(text),
            WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            x,
            y,
            width,
            30,
            parent,
            windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut c_void),
            instance(),
            None,
        );
        if let Ok(button) = button {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                button,
                WM_SETFONT,
                WPARAM(font.0 as usize),
                LPARAM(1),
            );
        }
        button.unwrap_or_default()
    }
}

unsafe fn build_children(hwnd: HWND, state: &mut EditorState) {
    let mut x = 8;
    let labels = [
        ("选择", ID_SELECT, 52),
        ("画笔", ID_PEN, 52),
        ("荧光笔", ID_MARKER, 60),
        ("矩形", ID_RECT, 52),
        ("椭圆", ID_ELLIPSE, 52),
        ("箭头", ID_ARROW, 52),
        ("文字", ID_TEXT, 52),
        ("马赛克", ID_MOSAIC, 60),
        ("裁剪", ID_CROP, 52),
    ];
    for (text, id, width) in labels {
        create_button(hwnd, text, id, x, width, 8, state.font);
        x += width + 4;
    }
    x += 8;
    create_button(hwnd, "撤销", ID_UNDO, x, 52, 8, state.font);
    x += 56;
    create_button(hwnd, "重做", ID_REDO, x, 52, 8, state.font);
    x += 64;
    create_button(hwnd, "颜色", ID_COLOR, x, 52, 8, state.font);
    x += 56;
    create_button(hwnd, "线宽", ID_WIDTH, x, 52, 8, state.font);
    x += 64;
    create_button(hwnd, "保存", ID_SAVE, x, 52, 8, state.font);
    x += 56;
    create_button(hwnd, "✓复制", ID_COPY, x, 60, 8, state.font);
    x += 64;
    create_button(hwnd, "贴图", ID_PIN, x, 52, 8, state.font);
    x += 64;
    create_button(hwnd, "识别", ID_OCR, x, 52, 8, state.font);
    x += 56;
    create_button(hwnd, "翻译", ID_TRANSLATE, x, 52, 8, state.font);
    x += 56;
    create_button(hwnd, "译图", ID_TRANSLATE_IMAGE, x, 52, 8, state.font);
    x += 56;
    create_button(hwnd, "关闭", ID_CLOSE, x, 52, 8, state.font);

    let status = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
        w!("STATIC"),
        win_util::wide("拖动标注 · Ctrl+Z 撤销 · Ctrl+C 复制"),
        WS_CHILD | WS_VISIBLE,
        8,
        760,
        1200,
        24,
        hwnd,
        None,
        instance(),
        None,
    );
    if let Ok(status) = status {
        windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            status,
            WM_SETFONT,
            WPARAM(state.font.0 as usize),
            LPARAM(1),
        );
        state.status = status;
    }

    let canvas = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
        CANVAS_CLASS,
        w!(""),
        WS_CHILD | WS_VISIBLE,
        0,
        46,
        1280,
        710,
        hwnd,
        None,
        instance(),
        None,
    );
    if let Ok(canvas) = canvas {
        state.canvas = canvas;
        SetWindowLongPtrW(canvas, GWLP_USERDATA, state as *mut EditorState as isize);
    }
    let _ = InvalidateRect(hwnd, None, true);
}

unsafe fn toolbar_height() -> i32 { 46 }

unsafe fn layout(hwnd: HWND, state: &mut EditorState) {
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    if !state.canvas.is_invalid() {
        windows::Win32::UI::WindowsAndMessaging::MoveWindow(
            state.canvas,
            0,
            toolbar_height(),
            client.right,
            (client.bottom - toolbar_height() - 30).max(50),
            true,
        );
    }
    if !state.status.is_invalid() {
        windows::Win32::UI::WindowsAndMessaging::MoveWindow(
            state.status,
            8,
            (client.bottom - 26).max(0),
            (client.right - 16).max(50),
            22,
            true,
        );
    }
}

unsafe extern "system" fn editor_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam.0 as *const CREATESTRUCTW;
        if !create.is_null() {
            let st = (*create).lpCreateParams as *mut EditorState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, st as isize);
        }
    }
    let Some(state) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_CREATE => {
            build_children(hwnd, state);
            layout(hwnd, state);
            LRESULT(0)
        }
        WM_SIZE => {
            layout(hwnd, state);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let brush = CreateSolidBrush(COLORREF(0x00262B33));
            let _ = FillRect(hdc, &client, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            match id {
                ID_SELECT => state.tool = Tool::Select,
                ID_PEN => state.tool = Tool::Pen,
                ID_MARKER => state.tool = Tool::Marker,
                ID_RECT => state.tool = Tool::Rect,
                ID_ELLIPSE => state.tool = Tool::Ellipse,
                ID_ARROW => state.tool = Tool::Arrow,
                ID_TEXT => state.tool = Tool::Text,
                ID_MOSAIC => state.tool = Tool::Mosaic,
                ID_CROP => state.tool = Tool::Crop,
                ID_UNDO => undo(state),
                ID_REDO => redo(state),
                ID_COLOR => choose_color(hwnd, state),
                ID_WIDTH => choose_width(hwnd, state),
                ID_SAVE => save_image(hwnd, state),
                ID_COPY => copy_image(hwnd, state),
                ID_PIN => pin_image(hwnd, state),
                ID_OCR => run_ocr(hwnd, state),
                ID_TRANSLATE => run_translate(hwnd, state),
                ID_TRANSLATE_IMAGE => run_translate_image(hwnd, state),
                ID_CLOSE => { let _ = DestroyWindow(hwnd); }
                _ => {}
            }
            let _ = SetWindowTextW(state.status, win_util::wide(&status_text(state)));
            LRESULT(0)
        }
        APP_OCR => {
            let pointer = lparam.0 as *mut String;
            if !pointer.is_null() {
                let text = *Box::from_raw(pointer);
                state.last_ocr = text.clone();
                crate::text_window::open(text);
            }
            LRESULT(0)
        }
        APP_TRANSLATED_IMAGE => {
            let pointer = lparam.0 as *mut Result<ImageBuf, String>;
            if !pointer.is_null() {
                let result = *Box::from_raw(pointer);
                match result {
                    Ok(image) => open(image),
                    Err(error) => {
                        let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                            hwnd,
                            win_util::wide(&format!("图片翻译失败：{error}")),
                            w!("SnapFlow"),
                            windows::Win32::UI::WindowsAndMessaging::MB_OK | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x5A {
                undo(state);
            } else if wparam.0 == 0x59 {
                redo(state);
            } else if wparam.0 == 0x43 {
                copy_image(hwnd, state);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            if !ptr.is_null() {
                let mut st = Box::from_raw(ptr);
                if !st.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(st.font.0));
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn status_text(state: &EditorState) -> String {
    match state.tool {
        Tool::Select => "选择/移动".into(),
        Tool::Pen => "画笔".into(),
        Tool::Marker => "荧光笔".into(),
        Tool::Rect => "矩形".into(),
        Tool::Ellipse => "椭圆".into(),
        Tool::Arrow => "箭头".into(),
        Tool::Text => "文字：点击图片输入".into(),
        Tool::Mosaic => "马赛克".into(),
        Tool::Crop => "裁剪".into(),
    }
}

unsafe fn choose_color(hwnd: HWND, state: &mut EditorState) {
    let menu = CreatePopupMenu().unwrap_or_default();
    let colors = [
        ("红", 0x00FF3B30),
        ("橙", 0x00FF9500),
        ("黄", 0x00FFCC00),
        ("绿", 0x0034C759),
        ("青", 0x0000C7BE),
        ("蓝", 0x00007AFF),
        ("紫", 0x00AF52DE),
        ("白", 0x00FFFFFF),
        ("黑", 0x001F2329),
    ];
    for (name, color) in colors {
        let _ = AppendMenuW(menu, MF_STRING, color as usize, win_util::wide(name));
    }
    let mut point = POINT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point);
    let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, 0, hwnd, None);
    let _ = DestroyMenu(menu);
    if command.0 > 0 {
        state.color = command.0 as u32;
    }
}

unsafe fn choose_width(hwnd: HWND, state: &mut EditorState) {
    let menu = CreatePopupMenu().unwrap_or_default();
    for width in [1, 2, 4, 6, 8, 12, 16] {
        let _ = AppendMenuW(menu, MF_STRING, width as usize, win_util::wide(&format!("{width} px")));
    }
    let mut point = POINT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point);
    let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, 0, hwnd, None);
    let _ = DestroyMenu(menu);
    if command.0 > 0 {
        state.width = command.0;
    }
}

unsafe fn undo(state: &mut EditorState) {
    if let Some(previous) = state.undo.pop() {
        state.redo.push(state.annotations.clone());
        state.annotations = previous;
        let _ = InvalidateRect(state.canvas, None, true);
    }
}

unsafe fn redo(state: &mut EditorState) {
    if let Some(next) = state.redo.pop() {
        state.undo.push(state.annotations.clone());
        state.annotations = next;
        let _ = InvalidateRect(state.canvas, None, true);
    }
}

fn push_undo(state: &mut EditorState) {
    state.undo.push(state.annotations.clone());
    if state.undo.len() > 30 {
        state.undo.remove(0);
    }
    state.redo.clear();
}

fn render_image(state: &EditorState) -> ImageBuf {
    let mut output = state.base.clone();
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, output.width as i32, output.height as i32);
        let old = SelectObject(mem, HGDIOBJ(bitmap.0));
        let mut info = windows::Win32::Graphics::Gdi::BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = output.width as i32;
        info.bmiHeader.biHeight = -(output.height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = windows::Win32::Graphics::Gdi::BI_RGB.0;
        let _ = StretchDIBits(
            mem, 0, 0, output.width as i32, output.height as i32,
            0, 0, output.width as i32, output.height as i32,
            Some(output.pixels.as_ptr() as *const c_void), &info, DIB_RGB_COLORS, SRCCOPY,
        );
        paint_annotations(mem, &state.base, &state.annotations, 0, 0, 1.0, state.font);
        let stride = output.width as usize * 4;
        let mut buffer = vec![0u8; stride * output.height as usize];
        let _ = windows::Win32::Graphics::Gdi::GetDIBits(
            mem, bitmap, 0, output.height,
            Some(buffer.as_mut_ptr() as *mut c_void), &mut info, DIB_RGB_COLORS,
        );
        for chunk in buffer.chunks_exact_mut(4) {
            chunk[3] = 255;
        }
        output.pixels = buffer;
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
    output
}

unsafe fn paint_annotations(hdc: HDC, base: &ImageBuf, items: &[Annotation], ox: i32, oy: i32, scale: f32, font: HFONT) {
    for item in items {
        match item.tool {
            Tool::Pen | Tool::Marker => {
                let width = if item.tool == Tool::Marker { (item.width as f32 * 2.4) as i32 } else { item.width };
                let pen = CreatePen(PS_SOLID, width.max(1), COLORREF(item.color));
                let old = SelectObject(hdc, HGDIOBJ(pen.0));
                let mut first = true;
                for (x, y) in &item.points {
                    let sx = ox + (*x * scale) as i32;
                    let sy = oy + (*y * scale) as i32;
                    if first {
                        let _ = MoveToEx(hdc, sx, sy, None);
                        first = false;
                    } else {
                        let _ = LineTo(hdc, sx, sy);
                    }
                }
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
            Tool::Rect => {
                if item.points.len() >= 2 {
                    let pen = CreatePen(PS_SOLID, item.width.max(1), COLORREF(item.color));
                    let old = SelectObject(hdc, HGDIOBJ(pen.0));
                    let brush = windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH);
                    let old_brush = SelectObject(hdc, brush);
                    let (x1, y1) = item.points[0];
                    let (x2, y2) = item.points[1];
                    let _ = windows::Win32::Graphics::Gdi::Rectangle(
                        hdc,
                        ox + (x1 * scale) as i32,
                        oy + (y1 * scale) as i32,
                        ox + (x2 * scale) as i32,
                        oy + (y2 * scale) as i32,
                    );
                    SelectObject(hdc, old_brush);
                    SelectObject(hdc, old);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
            }
            Tool::Ellipse => {
                if item.points.len() >= 2 {
                    let pen = CreatePen(PS_SOLID, item.width.max(1), COLORREF(item.color));
                    let old = SelectObject(hdc, HGDIOBJ(pen.0));
                    let brush = windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH);
                    let old_brush = SelectObject(hdc, brush);
                    let (x1, y1) = item.points[0];
                    let (x2, y2) = item.points[1];
                    let _ = Ellipse(
                        hdc,
                        ox + (x1 * scale) as i32,
                        oy + (y1 * scale) as i32,
                        ox + (x2 * scale) as i32,
                        oy + (y2 * scale) as i32,
                    );
                    SelectObject(hdc, old_brush);
                    SelectObject(hdc, old);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
            }
            Tool::Arrow => {
                if item.points.len() >= 2 {
                    let pen = CreatePen(PS_SOLID, item.width.max(1), COLORREF(item.color));
                    let old = SelectObject(hdc, HGDIOBJ(pen.0));
                    let (x1, y1) = item.points[0];
                    let (x2, y2) = item.points[1];
                    let sx1 = ox + (x1 * scale) as i32;
                    let sy1 = oy + (y1 * scale) as i32;
                    let sx2 = ox + (x2 * scale) as i32;
                    let sy2 = oy + (y2 * scale) as i32;
                    let _ = MoveToEx(hdc, sx1, sy1, None);
                    let _ = LineTo(hdc, sx2, sy2);
                    let angle = ((sy2 - sy1) as f32).atan2((sx2 - sx1) as f32);
                    let length = 16.0 * scale.max(0.5);
                    let p1 = (sx2 as f32 - length * (angle - 0.5).cos(), sy2 as f32 - length * (angle - 0.5).sin());
                    let p2 = (sx2 as f32 - length * (angle + 0.5).cos(), sy2 as f32 - length * (angle + 0.5).sin());
                    let brush = CreateSolidBrush(COLORREF(item.color));
                    let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
                    let points = [
                        windows::Win32::Foundation::POINT { x: sx2, y: sy2 },
                        windows::Win32::Foundation::POINT { x: p1.0 as i32, y: p1.1 as i32 },
                        windows::Win32::Foundation::POINT { x: p2.0 as i32, y: p2.1 as i32 },
                    ];
                    let _ = windows::Win32::Graphics::Gdi::Polygon(hdc, &points);
                    SelectObject(hdc, old_brush);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                    SelectObject(hdc, old);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
            }
            Tool::Text => {
                if let Some((x, y)) = item.points.first().copied() {
                    let old = SelectObject(hdc, HGDIOBJ(font.0));
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(item.color));
                    let mut wide: Vec<u16> = item.text.encode_utf16().collect();
                    let _ = TextOutW(hdc, ox + (x * scale) as i32, oy + (y * scale) as i32, &wide);
                    SelectObject(hdc, old);
                }
            }
            Tool::Mosaic => {
                if item.points.len() >= 2 {
                    let (x1, y1) = item.points[0];
                    let (x2, y2) = item.points[1];
                    let left = x1.min(x2) as i32;
                    let top = y1.min(y2) as i32;
                    let right = x1.max(x2) as i32;
                    let bottom = y1.max(y2) as i32;
                    let block = 10.0_f32.max(scale * 6.0);
                    let mut by = top;
                    while by < bottom {
                        let mut bx = left;
                        while bx < right {
                            let mut r = 0u32;
                            let mut g = 0u32;
                            let mut b = 0u32;
                            let mut count = 0u32;
                            let sy_end = ((by as f32 + block) as i32).min(bottom);
                            let sx_end = ((bx as f32 + block) as i32).min(right);
                            let mut sy = by;
                            while sy < sy_end {
                                let mut sx = bx;
                                while sx < sx_end {
                                    if sx >= 0 && sy >= 0 && (sx as u32) < base.width && (sy as u32) < base.height {
                                        let pixel = base.pixel(sx as u32, sy as u32);
                                        b += pixel[0] as u32;
                                        g += pixel[1] as u32;
                                        r += pixel[2] as u32;
                                        count += 1;
                                    }
                                    sx += 1;
                                }
                                sy += 1;
                            }
                            if count > 0 {
                                let color = COLORREF(((b / count) | ((g / count) << 8) | ((r / count) << 16)) as u32);
                                let brush = CreateSolidBrush(color);
                                let rect = RECT {
                                    left: ox + (bx as f32 * scale) as i32,
                                    top: oy + (by as f32 * scale) as i32,
                                    right: ox + (((bx as f32 + block) * scale) as i32),
                                    bottom: oy + (((by as f32 + block) * scale) as i32),
                                };
                                let _ = FillRect(hdc, &rect, brush);
                                let _ = DeleteObject(HGDIOBJ(brush.0));
                            }
                            bx = (bx as f32 + block) as i32;
                        }
                        by = (by as f32 + block) as i32;
                    }
                }
            }
            _ => {}
        }
    }
}

unsafe fn fit(canvas: HWND, image: &ImageBuf) -> (f32, i32, i32) {
    let mut client = RECT::default();
    let _ = GetClientRect(canvas, &mut client);
    let cw = (client.right - 24).max(1);
    let ch = (client.bottom - 24).max(1);
    let scale = (cw as f32 / image.width as f32).min(ch as f32 / image.height as f32).min(1.0);
    let ox = (client.right - (image.width as f32 * scale) as i32) / 2;
    let oy = (client.bottom - (image.height as f32 * scale) as i32) / 2;
    (scale, ox, oy)
}

unsafe extern "system" fn canvas_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(state) = canvas_state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let (scale, ox, oy) = fit(hwnd, &state.base);
    state.fit_scale = scale;
    state.fit_origin = (ox, oy);
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let bg = CreateSolidBrush(COLORREF(0x00262B33));
            let _ = FillRect(hdc, &client, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));
            let mut info = windows::Win32::Graphics::Gdi::BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = state.base.width as i32;
            info.bmiHeader.biHeight = -(state.base.height as i32);
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = windows::Win32::Graphics::Gdi::BI_RGB.0;
            let w = (state.base.width as f32 * scale) as i32;
            let h = (state.base.height as f32 * scale) as i32;
            let _ = windows::Win32::Graphics::Gdi::SetStretchBltMode(hdc, COLORONCOLOR);
            let _ = StretchDIBits(
                hdc, ox, oy, w, h,
                0, 0, state.base.width as i32, state.base.height as i32,
                Some(state.base.pixels.as_ptr() as *const c_void), &info, DIB_RGB_COLORS, SRCCOPY,
            );
            paint_annotations(hdc, &state.base, &state.annotations, ox, oy, scale, state.font);
            if let Some(active) = &state.active {
                paint_annotations(hdc, &state.base, std::slice::from_ref(active), ox, oy, scale, state.font);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let ix = (x - ox) as f32 / scale;
            let iy = (y - oy) as f32 / scale;
            state.drag_current = (ix, iy);
            if let Some(active) = &mut state.active {
                match active.tool {
                    Tool::Pen | Tool::Marker => active.points.push((ix, iy)),
                    _ => {
                        if active.points.len() >= 2 {
                            active.points[1] = (ix, iy);
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let ix = (x - ox) as f32 / scale;
            let iy = (y - oy) as f32 / scale;
            state.drag_start = Some((ix, iy));
            state.drag_current = (ix, iy);
            if state.tool == Tool::Text {
                begin_text(hwnd, state, ix, iy);
            } else if state.tool != Tool::Select && state.tool != Tool::Crop {
                state.active = Some(Annotation {
                    tool: state.tool,
                    points: vec![(ix, iy), (ix, iy)],
                    color: state.color,
                    width: state.width,
                    text: String::new(),
                });
            }
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            if let Some(mut active) = state.active.take() {
                if active.points.len() >= 2 {
                    push_undo(state);
                    state.annotations.push(active);
                }
            }
            if state.tool == Tool::Crop {
                if let Some((sx, sy)) = state.drag_start {
                    let (ex, ey) = state.drag_current;
                    let rect = Rect::new(
                        sx.min(ex) as i32,
                        sy.min(ey) as i32,
                        sx.max(ex) as i32,
                        sy.max(ey) as i32,
                    );
                    if rect.width() > 8 && rect.height() > 8 {
                        state.base = state.base.crop(rect);
                        for item in &mut state.annotations {
                            for point in &mut item.points {
                                point.0 -= rect.left as f32;
                                point.1 -= rect.top as f32;
                            }
                        }
                    }
                }
            }
            let _ = InvalidateRect(hwnd, None, true);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            state.active = None;
            state.drag_start = None;
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn begin_text(canvas: HWND, state: &mut EditorState, x: f32, y: f32) {
    if !state.text_edit.is_invalid() {
        let _ = DestroyWindow(state.text_edit);
    }
    let (scale, ox, oy) = fit(canvas, &state.base);
    let sx = ox + (x * scale) as i32;
    let sy = oy + (y * scale) as i32;
    let edit = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
        w!("EDIT"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_BORDER | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        sx,
        sy,
        260,
        30,
        canvas,
        windows::Win32::UI::WindowsAndMessaging::HMENU(ID_EDIT_TEXT as *mut c_void),
        instance(),
        None,
    );
    if let Ok(edit) = edit {
        state.text_edit = edit;
        state.text_origin = (x, y);
        TEXT_EDIT_OWNER = canvas.0 as isize;
        TEXT_EDIT_ORIGIN = (x, y);
        let _ = SetFocus(edit);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(edit, w!(""));
        TEXT_EDIT_OLD_PROC = SetWindowLongPtrW(
            edit,
            windows::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
            edit_proc as isize,
        );
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_KEYDOWN {
        if wparam.0 == 0x0D {
            let mut buffer = [0u16; 512];
            let length = GetWindowTextW(hwnd, &mut buffer);
            let text = String::from_utf16_lossy(&buffer[..length.max(0) as usize]);
            let owner = HWND(TEXT_EDIT_OWNER as *mut c_void);
            let mut origin = TEXT_EDIT_ORIGIN;
            if let Some(state) = state(owner) {
                if !state.text_edit.is_invalid() {
                    state.text_edit = HWND::default();
                }
                if !text.trim().is_empty() {
                    push_undo(state);
                    state.annotations.push(Annotation {
                        tool: Tool::Text,
                        points: vec![origin],
                        color: state.color,
                        width: 24,
                        text,
                    });
                }
                let _ = InvalidateRect(owner, None, true);
            }
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        if wparam.0 == 0x1B {
            let owner = HWND(TEXT_EDIT_OWNER as *mut c_void);
            if let Some(state) = state(owner) {
                state.text_edit = HWND::default();
            }
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
    }
    let old = std::mem::transmute::<isize, windows::Win32::UI::WindowsAndMessaging::WNDPROC>(TEXT_EDIT_OLD_PROC);
    if let Some(old) = old {
        return old(hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn save_image(hwnd: HWND, state: &mut EditorState) {
    let image = render_image(state);
    let dir = crate::config::data_dir().join("captures");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or(0);
    let path: PathBuf = dir.join(format!("Snap_{stamp}.png"));
    if image.save_png(&path).is_ok() {
        let _ = SetWindowTextW(state.status, win_util::wide(&format!("已保存：{}", path.display())));
    } else {
        let _ = MessageBoxW(hwnd, w!("保存失败"), w!("SnapFlow"), MB_OK | MB_ICONINFORMATION);
    }
}

unsafe fn copy_image(hwnd: HWND, state: &mut EditorState) {
    let image = render_image(state);
    let ok = win_util::copy_image_to_clipboard(&image);
    if ok {
        save_image(hwnd, state);
        let _ = DestroyWindow(hwnd);
    } else {
        let _ = MessageBoxW(hwnd, w!("复制到剪贴板失败"), w!("SnapFlow"), MB_OK | MB_ICONINFORMATION);
    }
}

unsafe fn pin_image(hwnd: HWND, state: &mut EditorState) {
    let image = render_image(state);
    crate::pin::show(image);
    let _ = SetWindowTextW(state.status, win_util::wide("已贴到屏幕"));
}

unsafe fn run_ocr(hwnd: HWND, state: &mut EditorState) {
    let image = render_image(state);
    let target = hwnd.0 as isize;
    let _ = SetWindowTextW(state.status, win_util::wide("正在识别文字…"));
    std::thread::spawn(move || {
        let result = crate::ocr::recognize(&image);
        let text = match result {
            Ok(text) => text,
            Err(error) => format!("识别失败：{error}"),
        };
        let pointer = Box::into_raw(Box::new(text));
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                HWND(target as *mut c_void),
                APP_OCR,
                WPARAM(0),
                LPARAM(pointer as isize),
            );
        }
    });
}

unsafe fn run_translate_image(hwnd: HWND, state: &mut EditorState) {
    let image = render_image(state);
    let target = hwnd.0 as isize;
    let _ = SetWindowTextW(state.status, win_util::wide("正在识别并翻译图片…"));
    std::thread::spawn(move || {
        let result = crate::image_translate::translate_image(&image);
        let pointer = Box::into_raw(Box::new(result));
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                HWND(target as *mut c_void),
                APP_TRANSLATED_IMAGE,
                WPARAM(0),
                LPARAM(pointer as isize),
            );
        }
    });
}

unsafe fn run_translate(hwnd: HWND, state: &mut EditorState) {
    if state.last_ocr.trim().is_empty() {
        run_ocr(hwnd, state);
        return;
    }
    crate::text_window::open(state.last_ocr.clone());
}
