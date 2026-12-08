use std::ffi::c_void;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_LEFT, DT_NOPREFIX,
    DT_TOP, DT_WORDBREAK, FW_NORMAL, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY,
    TRANSPARENT, DIB_RGB_COLORS,
};

use crate::ocr::OcrLineInfo;
use crate::types::ImageBuf;

/// 把图片中的文字识别并翻译，再把译文直接绘制回原位置。
pub fn translate_image(image: &ImageBuf) -> Result<ImageBuf, String> {
    let lines = crate::ocr::recognize_lines(image)?;
    if lines.is_empty() {
        return Err("图片中没有识别到可翻译的文字。".into());
    }
    let all_text = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let target = crate::translate::detect_target(&all_text);
    let mut output = image.clone();
    let mut translated_count = 0;
    for line in lines.iter().take(48) {
        let text = line.text.trim();
        if text.is_empty() {
            continue;
        }
        let translated = match crate::translate::translate(text, target) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let translated = translated.trim();
        if translated.is_empty() {
            continue;
        }
        if draw_translation(&mut output, line, translated) {
            translated_count += 1;
        }
    }
    if translated_count == 0 {
        return Err("文字识别成功，但翻译失败（请检查网络或 MyMemory 额度）。".into());
    }
    Ok(output)
}

fn draw_translation(image: &mut ImageBuf, line: &OcrLineInfo, text: &str) -> bool {
    let left = line.left.max(0);
    let top = line.top.max(0);
    let right = line.right.min(image.width as i32);
    let bottom = line.bottom.min(image.height as i32);
    if right - left < 4 || bottom - top < 4 {
        return false;
    }
    let _width = right - left;
    let height = bottom - top;
    let padding = 2;
    let rect = RECT {
        left: left + padding,
        top: top + padding,
        right: (right - padding).max(left + padding + 1),
        bottom: (bottom - padding).max(top + padding + 1),
    };
    let (background, foreground) = colors_for(image, line);
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, image.width as i32, image.height as i32);
        let old = SelectObject(mem, HGDIOBJ(bitmap.0));
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = image.width as i32;
        info.bmiHeader.biHeight = -(image.height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = windows::Win32::Graphics::Gdi::BI_RGB.0;
        let _ = StretchDIBits(
            mem,
            0,
            0,
            image.width as i32,
            image.height as i32,
            0,
            0,
            image.width as i32,
            image.height as i32,
            Some(image.pixels.as_ptr() as *const c_void),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        let brush = CreateSolidBrush(COLORREF(background));
        let _ = FillRect(mem, &rect, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        SetBkMode(mem, TRANSPARENT);
        SetTextColor(mem, COLORREF(foreground));
        let max_size = ((height as f32) * 0.78).clamp(9.0, 34.0) as i32;
        let mut chosen = max_size;
        let mut chosen_font = None;
        for size in (8..=max_size).rev() {
            let font = CreateFontW(
                -size, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
                DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32,
                DEFAULT_PITCH.0 as u32, w!("Microsoft YaHei UI"),
            );
            if font.is_invalid() {
                continue;
            }
            let old_font = SelectObject(mem, HGDIOBJ(font.0));
            let mut measure = rect;
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let _ = DrawTextW(
                mem,
                &mut wide,
                &mut measure,
                DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX | DT_LEFT | DT_TOP,
            );
            SelectObject(mem, old_font);
            let measured_height = measure.bottom - measure.top;
            let _ = DeleteObject(HGDIOBJ(font.0));
            if measured_height <= height - padding * 2 || size == 8 {
                chosen = size;
                break;
            }
        }
        let font = CreateFontW(
            -chosen, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
            DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32,
            DEFAULT_PITCH.0 as u32, w!("Microsoft YaHei UI"),
        );
        chosen_font = Some(font);
        if let Some(font) = chosen_font {
            let old_font = SelectObject(mem, HGDIOBJ(font.0));
            let mut draw_rect = rect;
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let _ = DrawTextW(
                mem,
                &mut wide,
                &mut draw_rect,
                DT_WORDBREAK | DT_NOPREFIX | DT_LEFT | DT_TOP,
            );
            SelectObject(mem, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
        let stride = image.width as usize * 4;
        let mut buffer = vec![0u8; stride * image.height as usize];
        let _ = windows::Win32::Graphics::Gdi::GetDIBits(
            mem,
            bitmap,
            0,
            image.height,
            Some(buffer.as_mut_ptr() as *mut c_void),
            &mut info,
            DIB_RGB_COLORS,
        );
        for chunk in buffer.chunks_exact_mut(4) {
            chunk[3] = 255;
        }
        image.pixels = buffer;
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
    true
}

fn colors_for(image: &ImageBuf, line: &OcrLineInfo) -> (u32, u32) {
    // 从文字块外围取平均色作为遮盖背景，避免直接盖一块纯白。
    let left = (line.left - 4).max(0);
    let top = (line.top - 4).max(0);
    let right = (line.right + 4).min(image.width as i32 - 1);
    let bottom = (line.bottom + 4).min(image.height as i32 - 1);
    let mut r = 0u32;
    let mut g = 0u32;
    let mut b = 0u32;
    let mut count = 0u32;
    let mut x = left;
    while x <= right {
        for y in [top, bottom] {
            if y >= 0 && y < image.height as i32 {
                let pixel = image.pixel(x as u32, y as u32);
                b += pixel[0] as u32;
                g += pixel[1] as u32;
                r += pixel[2] as u32;
                count += 1;
            }
        }
        x += 2;
    }
    let mut y = top;
    while y <= bottom {
        for x in [left, right] {
            if x >= 0 && x < image.width as i32 {
                let pixel = image.pixel(x as u32, y as u32);
                b += pixel[0] as u32;
                g += pixel[1] as u32;
                r += pixel[2] as u32;
                count += 1;
            }
        }
        y += 2;
    }
    if count == 0 {
        return (0x00FFFFFF, 0x001F2329);
    }
    let r = r / count;
    let g = g / count;
    let b = b / count;
    let luminance = (299 * r + 587 * g + 114 * b) / 1000;
    let background = (b << 16) | (g << 8) | r;
    let foreground = if luminance > 145 { 0x001F2329 } else { 0x00FFFFFF };
    (background, foreground)
}
