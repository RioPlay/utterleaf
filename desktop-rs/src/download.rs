//! Native Windows WinHTTP downloader for explicit, user-authorized Parakeet ONNX model packs.
//! Zero external crates: uses OS-native `winhttp.dll` (TLS 1.3, system roots, system proxy).
//! Never runs implicitly — only invoked when the user explicitly clicks Download or runs `--download-model`.

#![allow(non_camel_case_types, non_snake_case)]

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config;
use crate::ort::{self, ONNX_REQUIRED_FILES};
use crate::win32;

type HINTERNET = *mut c_void;

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;
const MAX_MODEL_FILE_BYTES: u64 = 1_500_000_000; // 1.5 GB hard per-file safety cap
const HTTP_TIMEOUT_MS: i32 = 30_000;

pub const ONNX_REVISION: &str = "onnx-asr-v0.13";

#[link(name = "winhttp")]
unsafe extern "system" {
    fn WinHttpSetTimeouts(
        h_internet: HINTERNET,
        n_resolve_timeout: i32,
        n_connect_timeout: i32,
        n_send_timeout: i32,
        n_receive_timeout: i32,
    ) -> win32::BOOL;
    fn WinHttpOpen(
        psz_agent: *const u16,
        dw_access_type: u32,
        psz_proxy: *const u16,
        psz_proxy_bypass: *const u16,
        dw_flags: u32,
    ) -> HINTERNET;
    fn WinHttpConnect(
        h_session: HINTERNET,
        pswz_server_name: *const u16,
        n_server_port: u16,
        dw_reserved: u32,
    ) -> HINTERNET;
    fn WinHttpOpenRequest(
        h_connect: HINTERNET,
        pwsz_verb: *const u16,
        pwsz_object_name: *const u16,
        pwsz_version: *const u16,
        pwsz_referrer: *const u16,
        ppwsz_accept_types: *const *const u16,
        dw_flags: u32,
    ) -> HINTERNET;
    fn WinHttpSendRequest(
        h_request: HINTERNET,
        lpsz_headers: *const u16,
        dw_headers_length: u32,
        lp_optional: *const c_void,
        dw_optional_length: u32,
        dw_total_length: u32,
        dw_context: usize,
    ) -> win32::BOOL;
    fn WinHttpReceiveResponse(h_request: HINTERNET, lp_reserved: *mut c_void) -> win32::BOOL;
    fn WinHttpQueryHeaders(
        h_request: HINTERNET,
        dw_info_level: u32,
        pwsz_name: *const u16,
        lp_buffer: *mut c_void,
        lpdw_buffer_length: *mut u32,
        lpdw_index: *mut u32,
    ) -> win32::BOOL;
    fn WinHttpReadData(
        h_request: HINTERNET,
        lp_buffer: *mut c_void,
        dw_number_of_bytes_to_read: u32,
        lpdw_number_of_bytes_read: *mut u32,
    ) -> win32::BOOL;
    fn WinHttpCloseHandle(h_internet: HINTERNET) -> win32::BOOL;
}

#[derive(Clone, Debug)]
pub struct DownloadProgress {
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

pub fn repo_for_model(model: &str) -> Result<&'static str, String> {
    match model.trim() {
        "parakeet-v2" => Ok("istupakov/parakeet-tdt-0.6b-v2-onnx"),
        "parakeet-v3" => Ok("istupakov/parakeet-tdt-0.6b-v3-onnx"),
        other => Err(format!("Unsupported ONNX model pack: '{other}'.")),
    }
}

/// Download missing/incompatible required files for `parakeet-v2` or `parakeet-v3` from Hugging Face
/// at the pinned `onnx-asr-v0.13` revision, reporting live byte progress and supporting cancellation.
pub fn download_model_pack(
    model: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<(), String> {
    let repo = repo_for_model(model)?;
    let status = ort::inspect_model(model);
    if status.installed {
        return Ok(());
    }
    let dest_dir = config::onnx_model_dir(model);
    fs::create_dir_all(&dest_dir).map_err(|e| format!("Could not create model folder: {e}"))?;

    let files_to_fetch: Vec<&'static str> = if !status.compatible {
        ONNX_REQUIRED_FILES.to_vec()
    } else {
        status.missing
    };

    let total_files = files_to_fetch.len();
    for (idx, &filename) in files_to_fetch.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Download cancelled.".to_string());
        }
        let path_url = format!("/{repo}/resolve/{ONNX_REVISION}/{filename}");
        let dest = dest_dir.join(filename);
        let part = dest_dir.join(format!("{filename}.part"));
        let res = download_https_file("huggingface.co", &path_url, &part, cancel, |done, total| {
            on_progress(DownloadProgress {
                file_name: filename.to_string(),
                file_index: idx + 1,
                total_files,
                bytes_done: done,
                bytes_total: total,
            });
        });
        match res {
            Ok(()) => {
                let src_w = win32::to_wide(&part.to_string_lossy());
                let dst_w = win32::to_wide(&dest.to_string_lossy());
                let moved = unsafe {
                    win32::MoveFileExW(
                        src_w.as_ptr(),
                        dst_w.as_ptr(),
                        win32::MOVEFILE_REPLACE_EXISTING | win32::MOVEFILE_WRITE_THROUGH,
                    )
                };
                if moved == 0 {
                    let err = std::io::Error::last_os_error();
                    let _ = fs::remove_file(&part);
                    return Err(format!("Could not finalize {filename}: {err}"));
                }
            }
            Err(e) => {
                let _ = fs::remove_file(&part);
                return Err(e);
            }
        }
    }

    let final_check = ort::inspect_model(model);
    if !final_check.installed {
        return Err("Downloaded model files failed verification.".to_string());
    }
    Ok(())
}

fn download_https_file(
    host: &str,
    object_path: &str,
    dest_part: &Path,
    cancel: &AtomicBool,
    mut on_bytes: impl FnMut(u64, u64),
) -> Result<(), String> {
    unsafe {
        let agent = win32::to_wide("Utterleaf-Rust/0.5");
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err(format!("WinHttpOpen failed (error {}).", win32::GetLastError()));
        }
        // Bound DNS, connect, send, and receive timeouts so stalled servers never hang forever.
        let _ = WinHttpSetTimeouts(session, 15_000, 15_000, HTTP_TIMEOUT_MS, HTTP_TIMEOUT_MS);

        let res = (|| -> Result<(), String> {
            let whost = win32::to_wide(host);
            let connect = WinHttpConnect(session, whost.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
            if connect.is_null() {
                return Err(format!("Could not connect to {host} (error {}).", win32::GetLastError()));
            }
            let r2 = (|| -> Result<(), String> {
                let verb = win32::to_wide("GET");
                let wpath = win32::to_wide(object_path);
                let req = WinHttpOpenRequest(
                    connect,
                    verb.as_ptr(),
                    wpath.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                );
                if req.is_null() {
                    return Err(format!("Could not open HTTP request (error {}).", win32::GetLastError()));
                }
                let r3 = (|| -> Result<(), String> {
                    if WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0 {
                        return Err(format!("Network request failed (error {}).", win32::GetLastError()));
                    }
                    if WinHttpReceiveResponse(req, std::ptr::null_mut()) == 0 {
                        return Err(format!("No response from server (error {}).", win32::GetLastError()));
                    }
                    let mut status_code: u32 = 0;
                    let mut len = std::mem::size_of::<u32>() as u32;
                    if WinHttpQueryHeaders(
                        req,
                        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                        std::ptr::null(),
                        &mut status_code as *mut u32 as *mut c_void,
                        &mut len,
                        std::ptr::null_mut(),
                    ) == 0
                        || !(200..300).contains(&status_code)
                    {
                        return Err(format!("Download failed with HTTP status {status_code}."));
                    }
                    // Parse Content-Length as string (supports >4GB cleanly)
                    let mut cl_buf = [0u16; 64];
                    let mut cl_bytes = (cl_buf.len() * 2) as u32;
                    let total_bytes = if WinHttpQueryHeaders(
                        req,
                        WINHTTP_QUERY_CONTENT_LENGTH,
                        std::ptr::null(),
                        cl_buf.as_mut_ptr() as *mut c_void,
                        &mut cl_bytes,
                        std::ptr::null_mut(),
                    ) != 0
                    {
                        win32::from_wide(&cl_buf).trim().parse::<u64>().unwrap_or(0)
                    } else {
                        0
                    };

                    if total_bytes > MAX_MODEL_FILE_BYTES {
                        return Err(format!(
                            "Refusing download larger than {} ({}).",
                            format_bytes(MAX_MODEL_FILE_BYTES),
                            format_bytes(total_bytes)
                        ));
                    }

                    let mut file = File::create(dest_part)
                        .map_err(|e| format!("Could not create temp file: {e}"))?;
                    let mut buf = vec![0u8; 64 * 1024];
                    let mut downloaded = 0u64;
                    let mut last_report = 0u64;
                    on_bytes(0, total_bytes);

                    loop {
                        if cancel.load(Ordering::Acquire) {
                            return Err("Download cancelled.".to_string());
                        }
                        let mut read = 0u32;
                        if WinHttpReadData(
                            req,
                            buf.as_mut_ptr() as *mut c_void,
                            buf.len() as u32,
                            &mut read,
                        ) == 0
                        {
                            return Err(format!("Network read interrupted (error {}).", win32::GetLastError()));
                        }
                        if read == 0 {
                            break;
                        }
                        downloaded = downloaded
                            .checked_add(read as u64)
                            .ok_or_else(|| "Download byte counter overflow.".to_string())?;
                        if downloaded > MAX_MODEL_FILE_BYTES {
                            return Err("Download exceeded maximum safe model file size.".to_string());
                        }
                        file.write_all(&buf[..read as usize])
                            .map_err(|e| format!("Disk write error: {e}"))?;
                        if downloaded - last_report >= 256 * 1024 || downloaded == total_bytes {
                            on_bytes(downloaded, total_bytes);
                            last_report = downloaded;
                        }
                    }
                    file.flush().map_err(|e| format!("Disk flush error: {e}"))?;
                    on_bytes(downloaded, total_bytes);
                    Ok(())
                })();
                WinHttpCloseHandle(req);
                r3
            })();
            WinHttpCloseHandle(connect);
            r2
        })();
        WinHttpCloseHandle(session);
        res
    }
}

/// Measure total logical size of an installed ONNX model folder (known required files only).
pub fn model_size_bytes(model: &str) -> u64 {
    let dir = config::onnx_model_dir(model);
    ONNX_REQUIRED_FILES
        .iter()
        .filter_map(|f| fs::metadata(dir.join(f)).ok().map(|m| m.len()))
        .sum()
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    const GB: f64 = 1_000_000_000.0;
    const MB: f64 = 1_000_000.0;
    const KB: f64 = 1_000.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_lookup_and_byte_formatting() {
        assert_eq!(repo_for_model("parakeet-v2").unwrap(), "istupakov/parakeet-tdt-0.6b-v2-onnx");
        assert_eq!(repo_for_model("parakeet-v3").unwrap(), "istupakov/parakeet-tdt-0.6b-v3-onnx");
        assert!(repo_for_model("unknown").is_err());
        assert_eq!(format_bytes(661_200_000), "661.2 MB");
        assert_eq!(format_bytes(1_250_000_000), "1.25 GB");
    }
}
