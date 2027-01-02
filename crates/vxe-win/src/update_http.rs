//! 更新功能使用的 WinHTTP 客户端。
//!
//! - 优先 `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`（跟随系统代理），失败退回默认代理；
//! - 超时 8–15 秒；最多 5 次重定向，手动校验 HTTPS + 固定主机白名单；
//! - 只读 GET，User-Agent 由调用方传入（`VXE/<版本>`），不发送设备信息；
//! - 下载支持大小上限、实时进度回调与协作式取消。

use std::ffi::c_void;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use vxe_core::update::{resolve_redirect, parse_allowed_https_url, HttpsUrl, UpdateError};

const RESOLVE_TIMEOUT_MS: i32 = 8_000;
const CONNECT_TIMEOUT_MS: i32 = 8_000;
const SEND_TIMEOUT_MS: i32 = 8_000;
const RECEIVE_TIMEOUT_MS: i32 = 12_000;
const DEFAULT_MAX_REDIRECTS: u8 = 5;

/// 一次内存 GET 请求的参数。
pub struct HttpRequest<'a> {
    pub user_agent: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub max_bytes: u64,
    pub max_redirects: u8,
}

impl<'a> HttpRequest<'a> {
    pub fn new(user_agent: &'a str, headers: &'a [(&'a str, &'a str)], max_bytes: u64) -> Self {
        Self {
            user_agent,
            headers,
            max_bytes,
            max_redirects: DEFAULT_MAX_REDIRECTS,
        }
    }
}

/// 下载请求参数。
pub struct DownloadRequest<'a> {
    pub user_agent: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub expected_size: u64,
    pub max_bytes: u64,
    pub max_redirects: u8,
}

impl<'a> DownloadRequest<'a> {
    pub fn new(
        user_agent: &'a str,
        headers: &'a [(&'a str, &'a str)],
        expected_size: u64,
        max_bytes: u64,
    ) -> Self {
        Self {
            user_agent,
            headers,
            expected_size,
            max_bytes,
            max_redirects: DEFAULT_MAX_REDIRECTS,
        }
    }
}

/// 内存 GET 响应。
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub final_url: String,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

struct WinHandle(*mut c_void);

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: handle was created by WinHTTP and is closed exactly once here.
            unsafe {
                let _ = windows::Win32::Networking::WinHttp::WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn describe_code(code: u32) -> String {
    match code {
        12002 => "请求超时，请检查网络或代理".to_owned(),
        12005 => "链接格式无效".to_owned(),
        12007 => "无法解析服务器名称".to_owned(),
        12029 => "无法连接服务器".to_owned(),
        12030 | 12031 => "网络连接已中断".to_owned(),
        12150 => "响应缺少所需信息".to_owned(),
        12157 | 12175 => "HTTPS 安全连接失败".to_owned(),
        12037 => "证书校验失败".to_owned(),
        12044 => "客户端证书不存在".to_owned(),
        _ => format!("网络错误（代码 {code}）"),
    }
}

fn network_error(action: &str, error: &windows::core::Error) -> UpdateError {
    let raw = error.code().0 as u32;
    let code = if raw & 0xFFFF_0000 == 0x8007_0000 {
        raw & 0xFFFF
    } else {
        raw
    };
    UpdateError::Network(format!("{action}：{}", describe_code(code)))
}

fn last_error(action: &str) -> UpdateError {
    // SAFETY: GetLastError is thread-local and has no preconditions.
    let code = unsafe { windows::Win32::Foundation::GetLastError().0 as u32 };
    UpdateError::Network(format!("{action}：{}", describe_code(code)))
}

fn open_session(agent: &str) -> Result<WinHandle, UpdateError> {
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WinHttpOpen,
        WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    let agent = wide(agent);
    // SAFETY: `agent` is a NUL-terminated wide string valid for the call.
    let mut raw = unsafe {
        WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if raw.is_null() {
        // 老系统不支持 AUTO_PROXY 时退回默认代理设置。
        raw = unsafe {
            WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
    }
    if raw.is_null() {
        return Err(last_error("初始化网络会话"));
    }
    let session = WinHandle(raw);
    // SAFETY: session is live; timeouts apply to all requests on it.
    unsafe {
        let _ = WinHttpSetTimeouts(
            session.0,
            RESOLVE_TIMEOUT_MS,
            CONNECT_TIMEOUT_MS,
            SEND_TIMEOUT_MS,
            RECEIVE_TIMEOUT_MS,
        );
    }
    // 禁止 WinHTTP 自动跟随重定向，改由本模块手动校验目标白名单。
    let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
    // SAFETY: `policy` is a 4-byte u32 option value; session is live.
    if let Err(error) = unsafe {
        WinHttpSetOption(
            Some(session.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy),
        )
    } {
        return Err(network_error("设置重定向策略", &error));
    }
    Ok(session)
}

fn query_status(request: *mut c_void) -> Result<u16, UpdateError> {
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpQueryHeaders,
    };
    use windows::core::PCWSTR;

    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: request is live; `status`/`len` are valid out parameters.
    unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            ptr::null_mut(),
        )
    }
    .map_err(|error| network_error("读取 HTTP 状态码", &error))?;
    Ok(u16::try_from(status).unwrap_or(0))
}

fn query_u32_header(request: *mut c_void, query: u32) -> Option<u32> {
    use windows::Win32::Networking::WinHttp::{WINHTTP_QUERY_FLAG_NUMBER, WinHttpQueryHeaders};
    use windows::core::PCWSTR;

    let mut value: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: request is live; buffer is a 4-byte u32.
    let result = unsafe {
        WinHttpQueryHeaders(
            request,
            query | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut value as *mut u32 as *mut c_void),
            &mut len,
            ptr::null_mut(),
        )
    };
    result.ok().map(|_| value)
}

fn query_wide_header(request: *mut c_void, query: u32) -> Result<Option<String>, UpdateError> {
    use windows::Win32::Networking::WinHttp::WinHttpQueryHeaders;
    use windows::core::PCWSTR;

    let mut size: u32 = 0;
    // SAFETY: first call with null buffer asks for required byte length.
    let first = unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            PCWSTR::null(),
            None,
            &mut size,
            ptr::null_mut(),
        )
    };
    if first.is_err() || size == 0 {
        return Ok(None);
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
    let mut len = (buffer.len() * 2) as u32;
    // SAFETY: buffer has room for `len` bytes as requested by the first call.
    unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            PCWSTR::null(),
            Some(buffer.as_mut_ptr() as *mut c_void),
            &mut len,
            ptr::null_mut(),
        )
    }
    .map_err(|error| network_error("读取响应头", &error))?;
    let chars = ((len as usize) / 2).min(buffer.len());
    let slice = &buffer[..chars];
    let end = slice.iter().position(|&ch| ch == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..end]).trim().to_owned();
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn build_headers(headers: &[(&str, &str)]) -> Result<Vec<u16>, UpdateError> {
    let mut text = String::new();
    for (name, value) in headers {
        if name.is_empty()
            || value.contains('\r')
            || value.contains('\n')
            || name.contains(':')
        {
            return Err(UpdateError::Network("请求头不合法".to_owned()));
        }
        text.push_str(name);
        text.push_str(": ");
        text.push_str(value);
        text.push_str("\r\n");
    }
    if text.is_empty() {
        Ok(Vec::new())
    } else {
        Ok(text.encode_utf16().collect())
    }
}

fn perform<T>(
    url: &str,
    agent: &str,
    headers: &[(&str, &str)],
    max_redirects: u8,
    cancel: Option<&AtomicBool>,
    mut on_ok: impl FnMut(&WinHandle, u16, Option<u64>) -> Result<T, UpdateError>,
) -> Result<(u16, String, Option<T>), UpdateError> {
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_FLAG_SECURE, WinHttpConnect, WinHttpOpenRequest, WinHttpReceiveResponse,
        WinHttpSendRequest,
    };
    use windows::core::PCWSTR;

    let session = open_session(agent)?;
    let header_wide = build_headers(headers)?;
    let verb = wide("GET");
    let mut current: HttpsUrl = parse_allowed_https_url(url)?;
    let mut redirects: u8 = 0;
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(UpdateError::Cancelled);
        }
        let host = wide(&current.host);
        let path = wide(&current.path);
        // SAFETY: session is live; host is a NUL-terminated wide string.
        let connect = WinHandle(unsafe {
            WinHttpConnect(session.0, PCWSTR(host.as_ptr()), current.port, 0)
        });
        if connect.0.is_null() {
            return Err(last_error("连接服务器"));
        }
        // SAFETY: connect is live; strings are NUL-terminated; only HTTPS is allowed.
        let request = WinHandle(unsafe {
            WinHttpOpenRequest(
                connect.0,
                PCWSTR(verb.as_ptr()),
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        });
        if request.0.is_null() {
            return Err(last_error("创建请求"));
        }
        let headers_arg = if header_wide.is_empty() {
            None
        } else {
            Some(header_wide.as_slice())
        };
        // SAFETY: request is live; header slice stays alive for the call.
        if let Err(error) =
            unsafe { WinHttpSendRequest(request.0, headers_arg, None, 0, 0, 0) }
        {
            return Err(network_error("发送请求", &error));
        }
        // SAFETY: request is live; reserved parameter must be null.
        if let Err(error) = unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) } {
            return Err(network_error("接收响应", &error));
        }
        let status = query_status(request.0)?;
        if is_redirect(status) {
            if redirects >= max_redirects {
                return Err(UpdateError::Network(format!(
                    "重定向次数超过上限（{max_redirects} 次）"
                )));
            }
            use windows::Win32::Networking::WinHttp::WINHTTP_QUERY_LOCATION;
            let Some(location) = query_wide_header(request.0, WINHTTP_QUERY_LOCATION)? else {
                return Err(UpdateError::Network("重定向响应缺少 Location".to_owned()));
            };
            current = resolve_redirect(&current, &location)?;
            redirects = redirects.saturating_add(1);
            continue;
        }
        let final_url = format!("{}{}", current.origin(), current.path);
        if !(200..=299).contains(&status) {
            return Ok((status, final_url, None));
        }
        let content_length =
            query_u32_header(request.0, windows::Win32::Networking::WinHttp::WINHTTP_QUERY_CONTENT_LENGTH)
                .map(u64::from);
        let value = on_ok(&request, status, content_length)?;
        return Ok((status, final_url, Some(value)));
    }
}

fn read_available(request: &WinHandle, buffer: &mut [u8]) -> Result<usize, UpdateError> {
    use windows::Win32::Networking::WinHttp::{WinHttpQueryDataAvailable, WinHttpReadData};

    let mut available: u32 = 0;
    // SAFETY: request is live; `available` is a valid out parameter.
    unsafe { WinHttpQueryDataAvailable(request.0, &mut available) }
        .map_err(|error| network_error("读取响应数据", &error))?;
    if available == 0 {
        return Ok(0);
    }
    let want = available.min(buffer.len() as u32);
    let mut read: u32 = 0;
    // SAFETY: buffer has at least `want` bytes; `read` is a valid out parameter.
    unsafe {
        WinHttpReadData(
            request.0,
            buffer.as_mut_ptr() as *mut c_void,
            want,
            &mut read,
        )
    }
    .map_err(|error| network_error("读取响应数据", &error))?;
    Ok(read as usize)
}

/// GET 一个小体积 JSON/文本资源；非 2xx 返回对应状态码且 body 为空。
pub fn get_bytes(url: &str, request: &HttpRequest) -> Result<HttpResponse, UpdateError> {
    let (status, final_url, body) = perform(
        url,
        request.user_agent,
        request.headers,
        request.max_redirects,
        None,
        |handle, _status, content_length| {
            if let Some(length) = content_length
                && length > request.max_bytes
            {
                return Err(UpdateError::TooLarge(length));
            }
            let mut body = Vec::new();
            let mut buffer = [0u8; 16 * 1024];
            loop {
                let read = read_available(handle, &mut buffer)?;
                if read == 0 {
                    break;
                }
                let next = body.len() as u64 + read as u64;
                if next > request.max_bytes {
                    return Err(UpdateError::TooLarge(next));
                }
                body.extend_from_slice(&buffer[..read]);
            }
            Ok(body)
        },
    )?;
    Ok(HttpResponse {
        status,
        body: body.unwrap_or_default(),
        final_url,
    })
}

/// 流式下载到文件，返回实际字节数；取消/网络错误由调用方清理半截文件。
pub fn download_to_file(
    url: &str,
    dest: &Path,
    request: &DownloadRequest,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64, f64),
) -> Result<u64, UpdateError> {
    let (status, _final_url, total) = perform(
        url,
        request.user_agent,
        request.headers,
        request.max_redirects,
        Some(cancel),
        |handle, _status, content_length| {
            if request.expected_size > request.max_bytes {
                return Err(UpdateError::TooLarge(request.expected_size));
            }
            if let Some(length) = content_length
                && length > request.max_bytes
            {
                return Err(UpdateError::TooLarge(length));
            }
            let total_hint = if request.expected_size > 0 {
                request.expected_size
            } else {
                content_length.unwrap_or(0)
            };
            let file = File::create(dest)
                .map_err(|error| UpdateError::Io(format!("创建临时文件失败：{error}")))?;
            let mut writer = BufWriter::new(file);
            let start = Instant::now();
            let mut downloaded: u64 = 0;
            let mut buffer = [0u8; 64 * 1024];
            progress(0, total_hint, 0.0);
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(UpdateError::Cancelled);
                }
                let read = read_available(handle, &mut buffer)?;
                if read == 0 {
                    break;
                }
                downloaded += read as u64;
                if downloaded > request.max_bytes {
                    return Err(UpdateError::TooLarge(downloaded));
                }
                writer
                    .write_all(&buffer[..read])
                    .map_err(|error| UpdateError::Io(format!("写入临时文件失败：{error}")))?;
                let elapsed = start.elapsed().as_secs_f64().max(0.001);
                progress(downloaded, total_hint, downloaded as f64 / elapsed);
            }
            writer
                .flush()
                .map_err(|error| UpdateError::Io(format!("刷新临时文件失败：{error}")))?;
            Ok(downloaded)
        },
    )?;
    match total {
        Some(downloaded) => Ok(downloaded),
        None => Err(UpdateError::HttpStatus(status)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_builder_rejects_injection() {
        assert!(build_headers(&[("Accept", "application/json")]).is_ok());
        assert!(build_headers(&[("X-Test", "a\r\nBad: 1")]).is_err());
        assert!(build_headers(&[("X:Bad", "1")]).is_err());
    }

    #[test]
    #[ignore = "requires network access to api.github.com"]
    fn network_smoke_fetches_latest_release_api() {
        let headers = [
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ];
        let request = HttpRequest::new("VXE/test", &headers, 512 * 1024);
        let response = get_bytes(
            "https://api.github.com/repos/xuexinxs/VXE/releases/latest",
            &request,
        )
        .unwrap();
        assert_eq!(response.status, 200, "body: {:?}", String::from_utf8_lossy(&response.body));
        let text = String::from_utf8_lossy(&response.body);
        assert!(text.contains("tag_name"), "{text}");
    }

    #[test]
    fn redirect_statuses_are_classified() {
        for status in [301, 302, 303, 307, 308] {
            assert!(is_redirect(status));
        }
        for status in [200, 204, 304, 400, 404, 500] {
            assert!(!is_redirect(status));
        }
    }
}
