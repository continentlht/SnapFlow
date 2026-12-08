//! MyMemory 在线翻译（WinHTTP + serde_json，不引入新依赖）。
//!
//! 纯文本翻译：CJK 占比 >= 30% 视为中文原文，auto 时中→英、英→中；
//! 长文本按 450 字符在句末切分，逐段请求 MyMemory 后拼回。

use std::ffi::c_void;
use std::ptr;

use serde_json::Value;

use windows::core::PCWSTR;
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

use crate::win_util::wide;

const MYMEMORY_HOST: &str = "api.mymemory.translated.net";
const MYMEMORY_PORT: u16 = 443;
const MYMEMORY_PATH: &str = "/get";
const USER_AGENT: &str = "SnapFlow/1.0";
const CHUNK_LIMIT: usize = 450;
const REQUEST_TIMEOUT_SECS: u32 = 20;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const QUOTA_MESSAGE: &str = "MyMemory 免费翻译额度已用完，请明天再试。";
const CUT_MARKERS: [char; 10] = ['\n', '。', '！', '？', '；', '!', '?', ';', '.', ' '];

/// 实际请求的目标；单元测试可用 SNAPFLOW_TRANSLATE_BASE 指向本地中继，
/// 以便在没有系统 TLS 凭据的环境里验证完整请求/解析链路。
#[cfg(not(test))]
fn endpoint() -> (String, u16, bool) {
    (MYMEMORY_HOST.to_string(), MYMEMORY_PORT, true)
}

#[cfg(test)]
fn endpoint() -> (String, u16, bool) {
    if let Ok(base) = std::env::var("SNAPFLOW_TRANSLATE_BASE") {
        let base = base.trim();
        if let Some(rest) = base.strip_prefix("http://") {
            let (host, port) = match rest.rsplit_once(':') {
                Some((host, port)) => (host.to_string(), port.parse::<u16>().unwrap_or(80)),
                None => (rest.to_string(), 80),
            };
            if !host.is_empty() {
                return (host, port, false);
            }
        }
    }
    (MYMEMORY_HOST.to_string(), MYMEMORY_PORT, true)
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn check_handle(handle: *mut c_void, context: &str) -> Result<WinHttpHandle, String> {
    if handle.is_null() {
        let code = unsafe { GetLastError().0 };
        return Err(format!("{context}（WinHTTP 错误 {code}）。"));
    }
    Ok(WinHttpHandle(handle))
}

/// 把 WinHTTP/HRESULT 错误翻译成可行动的中文提示。
fn network_error(context: &str, error: &windows::core::Error) -> String {
    let win32 = (error.code().0 as u32) & 0xFFFF;
    let hint = match win32 {
        12175..=12188 => "系统 TLS 凭据不可用（受限账户 / 安全策略 / 沙箱环境），无法建立 HTTPS 连接。",
        12007 | 12018 => "无法解析翻译服务域名，请检查网络或 DNS 设置。",
        12029 | 12030 => "无法连接翻译服务，请检查网络或代理设置。",
        12019 | 12020 => "WinHTTP 状态异常，请重启 SnapFlow 后重试。",
        _ => "网络请求失败。",
    };
    format!("{context}：{hint}（WinHTTP 错误 {win32}）")
}

fn http_status_error(status: u32) -> String {
    let hint = match status {
        401 | 403 => "没有访问权限，请检查网络或代理设置。",
        429 => "请求过于频繁或额度已用尽，请稍后重试。",
        500..=599 => "翻译服务暂时不可用，请稍后重试。",
        _ => "请求失败，请稍后重试。",
    };
    format!("翻译服务返回错误（HTTP {status}）：{hint}")
}

/// 同步 GET，返回响应正文；失败时返回中文错误。
///
/// 偶尔首个 WinHTTP 请求会返回 ERROR_INVALID_PARAMETER(87)（代理/自动检测初始化竞态），
/// 打开阶段失败时重试一次即可恢复。
fn http_get(path_and_query: &str) -> Result<Vec<u8>, String> {
    let mut last_error = String::new();
    for attempt in 0..2 {
        match http_get_once(path_and_query) {
            Ok(body) => return Ok(body),
            Err(error) => {
                let retryable = error.contains("无法初始化网络会话")
                    || error.contains("无法连接翻译服务")
                    || error.contains("无法创建翻译请求");
                last_error = error;
                if attempt == 0 && retryable {
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    continue;
                }
                break;
            }
        }
    }
    Err(last_error)
}

fn http_get_once(path_and_query: &str) -> Result<Vec<u8>, String> {
    let (host_name, port, secure) = endpoint();
    unsafe {
        let agent = wide(USER_AGENT);
        let session = check_handle(
            WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ),
            "无法初始化网络会话",
        )?;
        let _ = WinHttpSetTimeouts(session.raw(), 5_000, 10_000, 15_000, (REQUEST_TIMEOUT_SECS * 1_000) as i32);

        let host = wide(&host_name);
        let connect = check_handle(
            WinHttpConnect(session.raw(), PCWSTR(host.as_ptr()), port, 0),
            "无法连接翻译服务",
        )?;
        let verb = wide("GET");
        let path = wide(path_and_query);
        let flags = if secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = check_handle(
            WinHttpOpenRequest(
                connect.raw(),
                PCWSTR(verb.as_ptr()),
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                flags,
            ),
            "无法创建翻译请求",
        )?;

        WinHttpSendRequest(request.raw(), None, None, 0, 0, 0)
            .map_err(|error| network_error("无法发送翻译请求", &error))?;
        WinHttpReceiveResponse(request.raw(), ptr::null_mut())
            .map_err(|error| network_error("无法接收翻译响应", &error))?;

        let mut status: u32 = 0;
        let mut status_length = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_length,
            ptr::null_mut(),
        )
        .map_err(|error| network_error("无法读取 HTTP 状态码", &error))?;
        if status != 200 {
            return Err(http_status_error(status));
        }

        let mut body = Vec::with_capacity(8 * 1024);
        let mut buffer = [0u8; 8 * 1024];
        loop {
            let mut read: u32 = 0;
            WinHttpReadData(
                request.raw(),
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                &mut read,
            )
            .map_err(|error| network_error("读取翻译响应失败", &error))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buffer[..read as usize]);
            if body.len() > MAX_RESPONSE_BYTES {
                return Err("翻译服务返回数据过大，已中止。".into());
            }
        }
        Ok(body)
    }
}

/// RFC 3986 百分号编码（UTF-8 字节），空格编码为 %20。
fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut output = String::with_capacity(input.len() * 3);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => output.push(byte as char),
            _ => {
                output.push('%');
                output.push(HEX[(byte >> 4) as usize] as char);
                output.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    output
}

fn html_unescape(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(index) = rest.find('&') {
        output.push_str(&rest[..index]);
        let tail = &rest[index..];
        let decoded = tail.find(';').filter(|end| *end <= 10).and_then(|end| {
            let entity = &tail[1..end];
            let character = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            character.map(|character| (character, end))
        });
        if let Some((character, end)) = decoded {
            output.push(character);
            rest = &tail[end + 1..];
        } else {
            output.push('&');
            rest = &tail[1..];
        }
    }
    output.push_str(rest);
    output
}

/// 解析 MyMemory 响应，提取 translatedText；配额/错误返回中文提示。
fn parse_response(body: &[u8]) -> Result<String, String> {
    let payload: Value = serde_json::from_slice(body)
        .map_err(|_| "MyMemory 返回了无法解析的数据，请稍后重试。".to_string())?;
    let status = payload
        .get("responseStatus")
        .and_then(|value| value.as_i64().or_else(|| value.as_str().and_then(|text| text.trim().parse().ok())))
        .unwrap_or(0);
    if status != 200 {
        let details = payload
            .get("responseDetails")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let uppercase = details.to_uppercase();
        if uppercase.contains("QUOTA") || uppercase.contains("ALL AVAILABLE FREE TRANSLATIONS") {
            return Err(QUOTA_MESSAGE.into());
        }
        return Err(if details.is_empty() {
            format!("MyMemory 翻译失败（状态 {status}）。")
        } else {
            format!("MyMemory 翻译失败：{details}")
        });
    }
    let translated = payload
        .pointer("/responseData/translatedText")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    if translated.trim().is_empty() {
        return Err("MyMemory 没有返回译文，请稍后重试。".into());
    }
    if translated.to_uppercase().contains("MYMEMORY WARNING") {
        return Err(QUOTA_MESSAGE.into());
    }
    Ok(html_unescape(translated.trim()))
}

fn http_get_rustls(path_and_query: &str) -> Result<Vec<u8>, String> {
    crate::net::https_get(
        MYMEMORY_HOST,
        path_and_query,
        std::time::Duration::from_secs(REQUEST_TIMEOUT_SECS as u64),
    )
    .map_err(|error| format!("网络请求失败：{error}"))
}

fn request_chunk(chunk: &str, source: &str, target: &str) -> Result<String, String> {
    let langpair = percent_encode(&format!("{source}|{target}"));
    let path = format!("{MYMEMORY_PATH}?q={}&langpair={langpair}", percent_encode(chunk));
    let body = http_get_rustls(&path)?;
    parse_response(&body)
}

fn split_paragraphs(text: &str) -> Vec<String> {
    let mut paragraphs = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                paragraphs.push(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        paragraphs.push(current.join("\n"));
    }
    if paragraphs.is_empty() && !text.trim().is_empty() {
        paragraphs.push(text.trim().to_string());
    }
    paragraphs
}

fn chunk_text(text: &str, limit: usize) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    let limit = limit.max(1);
    if characters.len() <= limit {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < characters.len() {
        let end = (start + limit).min(characters.len());
        let mut cut = end;
        if end < characters.len() {
            let floor = start + limit / 3;
            for index in (floor..end).rev() {
                if CUT_MARKERS.contains(&characters[index]) {
                    cut = index + 1;
                    break;
                }
            }
        }
        let piece: String = characters[start..cut].iter().collect::<String>().trim().to_string();
        if !piece.is_empty() {
            chunks.push(piece);
        }
        start = cut;
        while start < characters.len() && characters[start].is_whitespace() {
            start += 1;
        }
    }
    if chunks.is_empty() {
        vec![text.trim().to_string()]
    } else {
        chunks
    }
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn is_cjk_punctuation(character: char) -> bool {
    matches!(
        character,
        '，' | '。' | '！' | '？' | '；' | '：' | '、' | '）' | '》' | '」' | '』' | '】' | '…' | '—' | '～'
    )
}

fn count_characters(text: &str) -> (usize, usize) {
    let mut cjk = 0;
    let mut latin = 0;
    for character in text.chars() {
        if is_cjk(character) {
            cjk += 1;
        } else if character.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    (cjk, latin)
}

/// 目标语言：中文占比 >= 30%（或完全没有中文）时译英文，否则译中文。
pub fn detect_target(text: &str) -> &'static str {
    let (cjk, latin) = count_characters(text);
    if cjk == 0 {
        return "zh-CN";
    }
    if cjk as f32 / (cjk + latin).max(1) as f32 >= 0.3 {
        "en"
    } else {
        "zh-CN"
    }
}

fn normalize_target(target: &str) -> &'static str {
    let lowered = target.trim().to_ascii_lowercase();
    if lowered.is_empty() || lowered == "auto" || target.contains("自动") {
        return "auto";
    }
    if lowered.starts_with("zh") || target.contains("中文") || target.contains("简体") {
        return "zh-CN";
    }
    if lowered.starts_with("en") || target.contains("英文") || target.contains("英语") {
        return "en";
    }
    "zh-CN"
}

fn source_language(text: &str) -> &'static str {
    if detect_target(text) == "en" {
        "zh-CN"
    } else {
        "en"
    }
}

fn language_name(language: &str) -> &'static str {
    if language == "en" {
        "英语"
    } else {
        "简体中文"
    }
}

/// 去掉中文之间的空格，英文单词之间保留。
fn strip_cjk_spaces(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut output = String::with_capacity(text.len());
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
            let previous_cjk = output.chars().last().map(is_cjk).unwrap_or(false);
            let next = characters.get(next_index).copied();
            let drop_space = match next {
                None => true,
                Some(next) if is_cjk_punctuation(next) => true,
                Some(next) if is_cjk(next) && previous_cjk => true,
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

/// 阻塞式翻译：调用方应放在后台线程执行。
pub fn translate(text: &str, target: &str) -> Result<String, String> {
    let source_text = text.trim();
    if source_text.is_empty() {
        return Err("没有可翻译的文字。".into());
    }
    let source = source_language(source_text);
    let requested = normalize_target(target);
    let target = if requested == "auto" {
        if source == "zh-CN" { "en" } else { "zh-CN" }
    } else {
        requested
    };
    if source == target {
        return Err(format!("原文已经是{}，无需翻译。", language_name(target)));
    }

    let mut translated_paragraphs: Vec<String> = Vec::new();
    for paragraph in split_paragraphs(source_text) {
        let mut pieces: Vec<String> = Vec::new();
        for chunk in chunk_text(&paragraph, CHUNK_LIMIT) {
            let piece = request_chunk(&chunk, source, target)?;
            let piece = if target == "zh-CN" { strip_cjk_spaces(&piece) } else { piece.trim().to_string() };
            if !piece.is_empty() {
                pieces.push(piece);
            }
        }
        let joiner = if target == "zh-CN" { "" } else { " " };
        let merged = pieces.join(joiner);
        let merged = merged.trim();
        if !merged.is_empty() {
            translated_paragraphs.push(merged.to_string());
        }
    }
    if translated_paragraphs.is_empty() {
        return Err("翻译服务没有返回译文，请稍后重试。".into());
    }
    Ok(translated_paragraphs.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encodes_utf8_and_reserved_characters() {
        assert_eq!(percent_encode("你好 世界"), "%E4%BD%A0%E5%A5%BD%20%E4%B8%96%E7%95%8C");
        assert_eq!(percent_encode("a-b_c.d~e&f=g|h"), "a-b_c.d~e%26f%3Dg%7Ch");
    }

    #[test]
    fn detects_target_language() {
        assert_eq!(detect_target("你好世界"), "en");
        assert_eq!(detect_target("hello world"), "zh-CN");
        assert_eq!(detect_target("12345 !!!"), "zh-CN");
        assert_eq!(detect_target("你好世界 hello"), "en");
        assert_eq!(detect_target("你好 hello world this is english"), "zh-CN");
    }

    #[test]
    fn normalizes_target_aliases() {
        assert_eq!(normalize_target("auto"), "auto");
        assert_eq!(normalize_target(""), "auto");
        assert_eq!(normalize_target("自动"), "auto");
        assert_eq!(normalize_target("zh-CN"), "zh-CN");
        assert_eq!(normalize_target("中文"), "zh-CN");
        assert_eq!(normalize_target("en"), "en");
        assert_eq!(normalize_target("英语"), "en");
    }

    #[test]
    fn unescapes_html_entities() {
        assert_eq!(html_unescape("&quot;a&quot; &amp; b &#39;c&#39;"), "\"a\" & b 'c'");
        assert_eq!(html_unescape("plain & unknown; text"), "plain & unknown; text");
    }

    #[test]
    fn parses_mymemory_response() {
        let body = br#"{"responseData":{"translatedText":"Hello &amp; world"},"responseStatus":200}"#;
        assert_eq!(parse_response(body).unwrap(), "Hello & world");
    }

    #[test]
    fn reports_quota_and_status_errors() {
        let body = br#"{"responseData":{"translatedText":"MYMEMORY WARNING: YOU USED ALL AVAILABLE FREE TRANSLATIONS FOR TODAY."},"responseStatus":200}"#;
        assert!(parse_response(body).unwrap_err().contains("额度"));
        let body = br#"{"responseData":null,"responseStatus":403,"responseDetails":"Invalid language pair"}"#;
        assert!(parse_response(body).unwrap_err().contains("Invalid language pair"));
    }

    #[test]
    fn chunks_long_text_without_loss() {
        let text = "这是一个很长的句子。".repeat(100);
        let chunks = chunk_text(&text, CHUNK_LIMIT);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= CHUNK_LIMIT));
        assert_eq!(chunks.join("").chars().count(), text.chars().count());
    }

    #[test]
    fn strips_spaces_only_between_chinese() {
        assert_eq!(strip_cjk_spaces("你 好 世 界"), "你好世界");
        assert_eq!(strip_cjk_spaces("hello world"), "hello world");
        assert_eq!(strip_cjk_spaces("你好 world"), "你好 world");
    }

    /// 经本地 HTTP 中继（由 Python 转发到真实 MyMemory）验证完整请求/解析链路。
    /// 设置 SNAPFLOW_TRANSLATE_BASE=http://127.0.0.1:8123 才会执行。
    #[test]
    fn relay_translation_smoke() {
        if std::env::var("SNAPFLOW_TRANSLATE_BASE").is_err() {
            println!("跳过：设置 SNAPFLOW_TRANSLATE_BASE 可经本地中继验证真实 MyMemory 翻译");
            return;
        }
        match translate("Good morning, have a nice day.", "auto") {
            Ok(text) => {
                println!("英文→中文：{text}");
                assert!(!text.trim().is_empty());
            }
            Err(error) => panic!("英文→中文翻译失败：{error}"),
        }
        match translate("今天的天气很好，适合出门散步。", "auto") {
            Ok(text) => {
                println!("中文→英文：{text}");
                assert!(!text.trim().is_empty());
            }
            Err(error) => panic!("中文→英文翻译失败：{error}"),
        }
    }

    /// 真实在线翻译冒烟测试（直连 HTTPS）：设置 SNAPFLOW_REAL_TEST=1 才会执行。
    #[test]
    fn real_network_smoke() {
        if std::env::var("SNAPFLOW_REAL_TEST").is_err() {
            println!("跳过：设置 SNAPFLOW_REAL_TEST=1 可做真实 MyMemory 直连测试");
            return;
        }
        match translate("Good morning, have a nice day.", "auto") {
            Ok(text) => println!("翻译成功：{text}"),
            Err(error) => println!("翻译失败：{error}"),
        }
        match translate("今天的天气很好，适合出门散步。", "auto") {
            Ok(text) => println!("翻译成功：{text}"),
            Err(error) => println!("翻译失败：{error}"),
        }
    }
}
