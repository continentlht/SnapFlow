//! Windows.Media.Ocr 文字识别（阻塞式，调用方应放在后台线程）。
//!
//! 实现要点：
//! - ImageBuf（BGRA、top-down）一次性编码为 PNG，经 InMemoryRandomAccessStream
//!   交给 BitmapDecoder，再调用 OcrEngine 识别，不额外保留解码后的整幅位图。
//! - 函数内部初始化 MTA：本 crate 没有启用 Win32_System_WinRT feature，无法静态链接
//!   RoInitialize，因此先从 combase.dll 动态解析；失败时退回 CoInitializeEx。
//! - 不新增依赖，只使用已启用的 windows feature 与 png / serde_json。

use std::sync::{Arc, Mutex};

use windows::core::{s, w, HSTRING, Interface};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapDecoder, SoftwareBitmap};
use windows::Media::Ocr::{OcrEngine, OcrResult};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

use crate::types::ImageBuf;

const RO_INIT_MULTITHREADED: i32 = 1;
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
/// OcrEngine 支持的最大边长（与 Windows 内置实现一致）。
const MAX_IMAGE_DIMENSION: u32 = 10_000;
const PREFERRED_LANGUAGES: [&str; 2] = ["zh-Hans-CN", "en-US"];

const MISSING_PACK_MESSAGE: &str = "未找到可用的 Windows OCR 语言包。请打开 Windows 设置 → 时间和语言 → 语言和区域，添加“中文（简体）”或“英语（美国）”并安装语言包，然后重启 SnapFlow。";

/// 当前线程的 COM/WinRT 单元守卫，离开作用域时反初始化。
struct Apartment {
    ro_uninitialize: Option<unsafe extern "system" fn()>,
    com_initialized: bool,
}

impl Apartment {
    fn enter() -> Result<Self, String> {
        unsafe {
            // 优先使用 RoInitialize(RO_INIT_MULTITHREADED)：与 WinRT 语义完全一致。
            if let Ok(combase) = GetModuleHandleW(w!("combase.dll")) {
                let initialize = GetProcAddress(combase, s!("RoInitialize"));
                let uninitialize = GetProcAddress(combase, s!("RoUninitialize"));
                if let (Some(initialize), Some(uninitialize)) = (initialize, uninitialize) {
                    let initialize: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(initialize);
                    let uninitialize: unsafe extern "system" fn() = std::mem::transmute(uninitialize);
                    let result = initialize(RO_INIT_MULTITHREADED);
                    if result >= 0 {
                        return Ok(Self { ro_uninitialize: Some(uninitialize), com_initialized: false });
                    }
                    if result == RPC_E_CHANGED_MODE {
                        // 线程已被调用方初始化为别的单元；不重复初始化，也不反初始化。
                        return Ok(Self { ro_uninitialize: None, com_initialized: false });
                    }
                }
            }
            // 兜底：WinRT 激活同样接受 CoInitializeEx(MTA)。
            let result = CoInitializeEx(None, COINIT_MULTITHREADED);
            if result.0 >= 0 {
                Ok(Self { ro_uninitialize: None, com_initialized: true })
            } else if result.0 == RPC_E_CHANGED_MODE {
                Ok(Self { ro_uninitialize: None, com_initialized: false })
            } else {
                Err(format!("无法初始化 COM 多线程单元（HRESULT 0x{:08X}）。", result.0 as u32))
            }
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            if let Some(uninitialize) = self.ro_uninitialize {
                uninitialize();
            }
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

/// 供 png 编码器写入的内存接收器；写入完成后用 take() 取出完整 PNG 字节。
#[derive(Clone)]
struct ByteSink(Arc<Mutex<Vec<u8>>>);

impl ByteSink {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Vec::new())))
    }

    fn take(&self) -> Vec<u8> {
        match self.0.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }
}

impl std::io::Write for ByteSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        match self.0.lock() {
            Ok(mut guard) => guard.extend_from_slice(data),
            Err(poisoned) => poisoned.into_inner().extend_from_slice(data),
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 把 BGRA 的 ImageBuf 编码成 RGBA PNG；半透明像素按白底合成，便于 OCR。
fn encode_png(image: &ImageBuf) -> Result<Vec<u8>, String> {
    let mut rgba = Vec::with_capacity(image.pixels.len());
    for pixel in image.pixels.chunks_exact(4) {
        let (blue, green, red, alpha) = (pixel[0], pixel[1], pixel[2], pixel[3]);
        if alpha == 255 {
            rgba.extend_from_slice(&[red, green, blue, 255]);
        } else {
            let alpha = alpha as u32;
            let mix = |channel: u8| -> u8 {
                ((channel as u32 * alpha + 255 * (255 - alpha)) / 255) as u8
            };
            rgba.extend_from_slice(&[mix(red), mix(green), mix(blue), 255]);
        }
    }
    let sink = ByteSink::new();
    let mut encoder = png::Encoder::new(sink.clone(), image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| format!("无法把图片编码为 PNG：{error}"))?;
    writer
        .write_image_data(&rgba)
        .map_err(|error| format!("无法把图片编码为 PNG：{error}"))?;
    writer
        .finish()
        .map_err(|error| format!("无法把图片编码为 PNG：{error}"))?;
    Ok(sink.take())
}

/// 超过 OCR 引擎上限时按比例缩小，避免大图被拒绝。
fn fit_dimension(image: &ImageBuf) -> Option<ImageBuf> {
    if image.width <= MAX_IMAGE_DIMENSION && image.height <= MAX_IMAGE_DIMENSION {
        return None;
    }
    let scale = MAX_IMAGE_DIMENSION as f32 / image.width.max(image.height) as f32;
    let width = ((image.width as f32 * scale) as u32).max(1);
    let height = ((image.height as f32 * scale) as u32).max(1);
    Some(image.scaled(width, height))
}

/// 把 PNG 字节写入随机访问流，并把流位置复位到 0。
fn push_png(stream: &InMemoryRandomAccessStream, png: &[u8]) -> Result<(), String> {
    let writer = DataWriter::CreateDataWriter(stream)
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?;
    writer
        .WriteBytes(png)
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?;
    let store: windows::Foundation::IAsyncOperation<u32> = writer
        .StoreAsync()
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?
        .cast()
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?;
    store
        .get()
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?;
    let flush: windows::Foundation::IAsyncOperation<bool> = writer
        .FlushAsync()
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?
        .cast()
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?;
    flush
        .get()
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?;
    // 保留 DetachStream 返回值，避免 writer 释放时关闭流。
    let _detached = writer
        .DetachStream()
        .map_err(|error| format!("无法写入 OCR 图像流：{error}"))?;
    Ok(())
}

fn available_languages() -> Result<Vec<String>, String> {
    let languages = OcrEngine::AvailableRecognizerLanguages()
        .map_err(|error| format!("无法读取 Windows OCR 语言列表：{error}"))?;
    let count = languages
        .Size()
        .map_err(|error| format!("无法读取 Windows OCR 语言列表：{error}"))?;
    let mut tags = Vec::with_capacity(count as usize);
    for index in 0..count {
        if let Ok(language) = languages.GetAt(index) {
            if let Ok(tag) = language.LanguageTag() {
                let tag = tag.to_string();
                if !tag.is_empty() {
                    tags.push(tag);
                }
            }
        }
    }
    Ok(tags)
}

fn pick_language(tags: &[String]) -> Option<String> {
    for preferred in PREFERRED_LANGUAGES {
        if tags.iter().any(|tag| tag.eq_ignore_ascii_case(preferred)) {
            return Some(preferred.to_string());
        }
    }
    tags.first().cloned()
}

fn create_engine(tag: &str) -> Result<OcrEngine, String> {
    let language = Language::CreateLanguage(&HSTRING::from(tag))
        .map_err(|error| format!("无法创建语言对象“{tag}”：{error}"))?;
    OcrEngine::TryCreateFromLanguage(&language).map_err(|error| {
        format!("无法创建“{tag}”的 Windows OCR 识别引擎，请确认已安装该语言包（{error}）。")
    })
}

fn collect_text(result: &OcrResult) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Ok(view) = result.Lines() {
        if let Ok(count) = view.Size() {
            for index in 0..count {
                if let Ok(line) = view.GetAt(index) {
                    if let Ok(text) = line.Text() {
                        lines.push(text.to_string());
                    }
                }
            }
        }
    }
    if lines.is_empty() {
        result.Text().map(|text| text.to_string()).unwrap_or_default()
    } else {
        lines.join("\n")
    }
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x2E80..=0x2EFF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
    )
}

fn is_cjk_punctuation(character: char) -> bool {
    matches!(
        character,
        '，' | '。' | '！' | '？' | '；' | '：' | '、' | '）' | '》' | '」' | '』' | '】' | '…' | '—' | '～'
    )
}

/// OCR 清洗：中文之间的空格去掉，英文单词之间保留；按行合并。
pub fn clean_ocr_text(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for raw_line in text.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        let line = clean_line(raw_line);
        if line.is_empty() {
            continue;
        }
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(&line);
    }
    result
}

fn clean_line(raw: &str) -> String {
    let characters: Vec<char> = raw.chars().collect();
    let mut output = String::with_capacity(raw.len());
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character == ' ' || character == '\t' || character == '\u{3000}' {
            let mut next_index = index;
            while next_index < characters.len()
                && (characters[next_index] == ' ' || characters[next_index] == '\t' || characters[next_index] == '\u{3000}')
            {
                next_index += 1;
            }
            let previous = output.chars().last();
            let next = characters.get(next_index).copied();
            let drop_space = match next {
                None => true,
                Some(next) if is_cjk_punctuation(next) => true,
                Some(next) if is_cjk(next) && previous.map(is_cjk).unwrap_or(false) => true,
                _ => false,
            };
            if !drop_space && !output.ends_with(' ') {
                output.push(' ');
            }
            index = next_index;
        } else {
            output.push(character);
            index += 1;
        }
    }
    output.trim().to_string()
}

/// 阻塞式 OCR：返回清洗后的多行文本。调用方应放在后台线程执行。
/// 一行 OCR 结果：文本与像素坐标（相对于输入图片）。
#[derive(Clone, Debug)]
pub struct OcrLineInfo {
    pub text: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub fn recognize(image: &ImageBuf) -> Result<String, String> {
    let result = recognize_result(image)?;
    Ok(clean_ocr_text(&collect_text(&result)))
}

pub fn recognize_lines(image: &ImageBuf) -> Result<Vec<OcrLineInfo>, String> {
    let result = recognize_result(image)?;
    let lines_view = result
        .Lines()
        .map_err(|error| format!("无法读取 OCR 行：{error}"))?;
    let count = lines_view
        .Size()
        .map_err(|error| format!("无法读取 OCR 行数：{error}"))?;
    let mut output = Vec::new();
    for index in 0..count {
        let line = match lines_view.GetAt(index) {
            Ok(line) => line,
            Err(_) => continue,
        };
        let text = line.Text().map(|text| text.to_string()).unwrap_or_default();
        let text = clean_ocr_text(&text);
        if text.is_empty() {
            continue;
        }
        let words = match line.Words() {
            Ok(words) => words,
            Err(_) => continue,
        };
        let word_count = words.Size().unwrap_or(0);
        let mut left = i32::MAX;
        let mut top = i32::MAX;
        let mut right = i32::MIN;
        let mut bottom = i32::MIN;
        for word_index in 0..word_count {
            if let Ok(word) = words.GetAt(word_index) {
                if let Ok(rect) = word.BoundingRect() {
                    let x1 = rect.X as i32;
                    let y1 = rect.Y as i32;
                    let x2 = x1 + rect.Width as i32;
                    let y2 = y1 + rect.Height as i32;
                    left = left.min(x1);
                    top = top.min(y1);
                    right = right.max(x2);
                    bottom = bottom.max(y2);
                }
            }
        }
        if left < right && top < bottom {
            output.push(OcrLineInfo { text, left, top, right, bottom });
        }
    }
    output.sort_by_key(|line| (line.top, line.left));
    Ok(output)
}

fn recognize_result(image: &ImageBuf) -> Result<OcrResult, String> {
    if image.is_empty() {
        return Err("没有可识别的图片。".into());
    }
    let _apartment = Apartment::enter()?;
    let scaled = fit_dimension(image);
    let source = scaled.as_ref().unwrap_or(image);
    let png = encode_png(source)?;

    let stream = InMemoryRandomAccessStream::new()
        .map_err(|error| format!("无法创建 OCR 图像流（new）：{error}"))?;
    push_png(&stream, &png)?;
    stream
        .Seek(0)
        .map_err(|error| format!("无法创建 OCR 图像流（seek）：{error}"))?;

    let decoder = BitmapDecoder::CreateAsync(&stream)
        .and_then(|operation| operation.get())
        .map_err(|error| format!("无法解码 OCR 图像：{error}"))?;
    let bitmap: SoftwareBitmap = decoder
        .GetSoftwareBitmapAsync()
        .and_then(|operation| operation.get())
        .map_err(|error| format!("无法解码 OCR 图像：{error}"))?;

    let tags = available_languages()?;
    if tags.is_empty() {
        return Err(MISSING_PACK_MESSAGE.into());
    }
    let tag = pick_language(&tags).ok_or_else(|| MISSING_PACK_MESSAGE.to_string())?;
    let engine = create_engine(&tag)?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .and_then(|operation| operation.get())
        .map_err(|error| format!("文字识别失败：{error}"))?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ImageBuf;

    #[test]
    fn removes_spaces_between_chinese_characters() {
        assert_eq!(clean_ocr_text("你 好 世 界"), "你好世界");
        assert_eq!(clean_ocr_text("中 文 与 English 混排"), "中文与 English 混排");
    }

    #[test]
    fn keeps_spaces_between_english_words() {
        assert_eq!(clean_ocr_text("hello   world"), "hello world");
        assert_eq!(clean_ocr_text("SnapFlow  is  a  tool"), "SnapFlow is a tool");
    }

    #[test]
    fn drops_spaces_before_chinese_punctuation() {
        assert_eq!(clean_ocr_text("你好 ，世界 ！"), "你好，世界！");
    }

    #[test]
    fn merges_lines_and_skips_blank_lines() {
        assert_eq!(clean_ocr_text("第一行\r\n\r\n第二行"), "第一行\n第二行");
        assert_eq!(clean_ocr_text("line one\n\n\nline two"), "line one\nline two");
    }

    #[test]
    fn picks_preferred_language() {
        let tags = vec!["ja-JP".to_string(), "en-US".to_string(), "zh-Hans-CN".to_string()];
        assert_eq!(pick_language(&tags).as_deref(), Some("zh-Hans-CN"));
        let tags = vec!["ja-JP".to_string(), "en-GB".to_string()];
        assert_eq!(pick_language(&tags).as_deref(), Some("ja-JP"));
        assert_eq!(pick_language(&[]), None);
    }

    #[test]
    fn encodes_bgra_to_rgba_png() {
        let image = ImageBuf::new(8, 4, [10, 20, 30, 255]);
        let png = encode_png(&image).expect("png 编码失败");
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        let decoder = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = decoder.read_info().expect("png 头无法解析");
        let mut buffer = vec![0u8; reader.output_buffer_size().expect("buffer size")];
        let info = reader.next_frame(&mut buffer).expect("png 帧无法解析");
        assert_eq!(info.width, 8);
        assert_eq!(info.height, 4);
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(&buffer[..4], &[30, 20, 10, 255]);
    }

    /// 真实桌面截图 OCR 冒烟测试：设置 SNAPFLOW_REAL_TEST=1 才会执行，且只打印结果。
    #[test]
    fn desktop_capture_smoke() {
        if std::env::var("SNAPFLOW_REAL_TEST").is_err() {
            println!("跳过：设置 SNAPFLOW_REAL_TEST=1 可做真实桌面 OCR 冒烟测试");
            return;
        }
        let Some((image, rect)) = crate::win_util::capture_virtual() else {
            println!("桌面捕获失败");
            return;
        };
        println!("捕获桌面 {}x{}", rect.width(), rect.height());
        match recognize(&image) {
            Ok(text) => println!("OCR 成功，{} 字符：\n{}", text.chars().count(), text),
            Err(error) => println!("OCR 失败：{error}"),
        }
    }
}
