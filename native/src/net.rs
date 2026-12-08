use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// Minimal HTTPS GET (HTTP/1.1, no gzip). Returns the response body on 200.
pub fn https_get(host: &str, path: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| format!("无效的服务器名称：{host}"))?;
    let connection = ClientConnection::new(Arc::new(config), server_name)
        .map_err(|error| format!("TLS 初始化失败：{error}"))?;

    let address = (host, 443u16)
        .to_socket_addrs()
        .map_err(|error| format!("域名解析失败：{error}"))?
        .next()
        .ok_or_else(|| "域名解析失败：没有地址".to_string())?;
    let socket = TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| format!("连接失败：{error}"))?;
    let _ = socket.set_read_timeout(Some(timeout));
    let _ = socket.set_write_timeout(Some(timeout));
    let mut stream = StreamOwned::new(connection, socket);

    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: SnapFlow/1.0\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("发送请求失败：{error}"))?;
    stream
        .flush()
        .map_err(|error| format!("发送请求失败：{error}"))?;

    let mut raw = Vec::with_capacity(16 * 1024);
    let mut buffer = [0u8; 8192];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&buffer[..read]);
                if raw.len() > 4 * 1024 * 1024 {
                    return Err("响应过大，已中止。".into());
                }
            }
            Err(error) => return Err(format!("读取响应失败：{error}")),
        }
    }

    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "响应格式错误：缺少响应头".to_string())?;
    let header_text = String::from_utf8_lossy(&raw[..split]);
    let mut lines = header_text.lines();
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| "响应格式错误：缺少状态码".to_string())?;
    if status != 200 {
        return Err(format!("翻译服务返回 HTTP {status}"));
    }
    let mut chunked = false;
    for line in lines {
        let lowered = line.to_ascii_lowercase();
        if lowered.starts_with("transfer-encoding:") && lowered.contains("chunked") {
            chunked = true;
        }
    }
    let body = &raw[split + 4..];
    if chunked {
        decode_chunked(body)
    } else {
        Ok(body.to_vec())
    }
}

fn decode_chunked(body: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::with_capacity(body.len());
    let mut offset = 0usize;
    loop {
        let line_end = body[offset..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| "分块响应格式错误".to_string())?
            + offset;
        let size_text = String::from_utf8_lossy(&body[offset..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("0").trim(), 16)
            .map_err(|_| "分块响应格式错误：长度无效".to_string())?;
        offset = line_end + 2;
        if size == 0 {
            break;
        }
        if offset + size > body.len() {
            return Err("分块响应格式错误：数据不完整".into());
        }
        output.extend_from_slice(&body[offset..offset + size]);
        offset += size;
        if body.get(offset..offset + 2) == Some(b"\r\n") {
            offset += 2;
        }
    }
    Ok(output)
}
