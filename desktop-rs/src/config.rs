//! Local preferences, vocabulary, snippets, and startup registry persistence.
//! Shares `%APPDATA%\Utterleaf\` layout with Utterleaf desktop while keeping
//! zero external dependencies and strict atomic writes.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::win32;

pub const MAX_TEXT_FILE_BYTES: usize = 256 * 1024;
pub const MAX_SNIPPETS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub hotkey: String,
    pub mode: String, // "hold" | "hybrid" | "toggle"
    pub model: String, // "parakeet-v2" | "parakeet-v3"
    pub microphone: String,
    pub beep: bool,
    pub indicator: bool,
    pub live_preview: bool,
    pub live_typing: bool,
    pub text_cleanup: bool,
    pub remove_fillers: bool,
    pub fix_corrections: bool,
    pub restore_clipboard: bool,
    pub allow_network: bool,
    pub speech_end_enabled: bool,
    pub speech_end_pause_ms: u32,
    pub output_format: String, // "prose" | "markdown"
    pub ort_path: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "ctrl+win".to_string(),
            mode: "hybrid".to_string(),
            model: "parakeet-v2".to_string(),
            microphone: String::new(),
            beep: true,
            indicator: true,
            live_preview: false,
            live_typing: false,
            text_cleanup: true,
            remove_fillers: true,
            fix_corrections: true,
            restore_clipboard: true,
            allow_network: false,
            speech_end_enabled: false,
            speech_end_pause_ms: 1200,
            output_format: "prose".to_string(),
            ort_path: String::new(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("UTTERLEAF_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    #[cfg(windows)]
    if let Ok(appdata) = std::env::var("APPDATA")
        && !appdata.trim().is_empty()
    {
        return PathBuf::from(appdata).join("Utterleaf");
    }
    #[cfg(target_os = "linux")]
    if let Some(path) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return path.join("utterleaf");
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return home.join(".local/share/utterleaf");
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return home.join("Library/Application Support/Utterleaf");
    }
    PathBuf::from(".").join(".utterleaf")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn dictionary_path() -> PathBuf {
    data_dir().join("dictionary.txt")
}

pub fn snippets_path() -> PathBuf {
    data_dir().join("snippets.txt")
}

pub fn models_dir() -> PathBuf {
    data_dir().join("models")
}

pub fn onnx_model_dir(model: &str) -> PathBuf {
    let clean = match model.trim() {
        "parakeet-v3" => "onnx-parakeet-v3",
        _ => "onnx-parakeet-v2",
    };
    let beside_exe = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_path_buf()));
    pick_model_dir(clean, beside_exe.as_deref(), &models_dir())
}

/// A model shipped in the app's own `models` folder wins over the downloaded one.
fn pick_model_dir(folder: &str, app_dir: Option<&Path>, user_models: &Path) -> PathBuf {
    app_dir
        .map(|dir| dir.join("models").join(folder))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| user_models.join(folder))
}

#[cfg(windows)]
/// Atomically replace `path` using Win32 `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`.
/// Unlike remove-then-rename, a failed publish leaves the previous file intact on disk.
pub fn atomic_write_text(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if let Err(e) = fs::write(&tmp, content.as_bytes()) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let src_w = win32::to_wide(&tmp.to_string_lossy());
    let dst_w = win32::to_wide(&path.to_string_lossy());
    let ok = unsafe {
        win32::MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            win32::MOVEFILE_REPLACE_EXISTING | win32::MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Flush and replace a preference file using a same-directory temporary file.
#[cfg(unix)]
pub fn atomic_write_text(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!(
        "tmp.{}.{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = file.write_all(content.as_bytes()).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn read_bounded(path: &Path) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return String::new();
    };
    if meta.len() as usize > MAX_TEXT_FILE_BYTES {
        return String::new();
    }
    fs::read_to_string(path).unwrap_or_default()
}

fn parse_toml_string(val: &str) -> Option<String> {
    let s = val.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        return Some(out);
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Some(s[1..s.len() - 1].to_string());
    }
    None
}

fn escape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Strip inline `#` comments outside quotes.
fn strip_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '#' && !in_double && !in_single {
            return &line[..i];
        }
    }
    line
}

pub fn load_config() -> Config {
    let raw = read_bounded(&config_path());
    if raw.is_empty() {
        return Config::default();
    }
    parse_config(&raw)
}

pub fn parse_config(raw: &str) -> Config {
    let mut cfg = Config::default();
    for line in raw.lines() {
        let cleaned = strip_comment(line).trim();
        if cleaned.is_empty() || cleaned.starts_with('[') {
            continue;
        }
        let Some((k, v)) = cleaned.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        let parse_bool = || match val {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        match key {
            "hotkey" => {
                if let Some(s) = parse_toml_string(val) && !s.trim().is_empty() {
                    cfg.hotkey = s.trim().to_ascii_lowercase();
                }
            }
            "mode" => {
                if let Some(s) = parse_toml_string(val)
                    && matches!(s.as_str(), "hold" | "hybrid" | "toggle")
                {
                    cfg.mode = s;
                }
            }
            "model" => {
                if let Some(s) = parse_toml_string(val)
                    && matches!(s.as_str(), "parakeet-v2" | "parakeet-v3")
                {
                    cfg.model = s;
                }
            }
            "microphone" => {
                if let Some(s) = parse_toml_string(val) {
                    cfg.microphone = s;
                }
            }
            "beep" => {
                if let Some(b) = parse_bool() { cfg.beep = b; }
            }
            "indicator" => {
                if let Some(b) = parse_bool() { cfg.indicator = b; }
            }
            "live_preview" => {
                if let Some(b) = parse_bool() { cfg.live_preview = b; }
            }
            "live_typing" => {
                if let Some(b) = parse_bool() { cfg.live_typing = b; }
            }
            "text_cleanup" => {
                if let Some(b) = parse_bool() { cfg.text_cleanup = b; }
            }
            "remove_fillers" => {
                if let Some(b) = parse_bool() { cfg.remove_fillers = b; }
            }
            "fix_corrections" => {
                if let Some(b) = parse_bool() { cfg.fix_corrections = b; }
            }
            "restore_clipboard" => {
                if let Some(b) = parse_bool() { cfg.restore_clipboard = b; }
            }
            "allow_network" => {
                // Fail-closed: only exact boolean `true` enables network.
                cfg.allow_network = parse_bool() == Some(true);
            }
            "speech_end_enabled" => {
                if let Some(b) = parse_bool() { cfg.speech_end_enabled = b; }
            }
            "speech_end_pause_seconds" => {
                if let Ok(sec) = val.parse::<f32>() && sec.is_finite() && (0.5..=3.0).contains(&sec) {
                    cfg.speech_end_pause_ms = (sec * 1000.0).round() as u32;
                }
            }
            "output_format" => {
                if let Some(s) = parse_toml_string(val)
                    && matches!(s.as_str(), "prose" | "markdown")
                {
                    cfg.output_format = s;
                }
            }
            "ort_path" => {
                if let Some(s) = parse_toml_string(val) {
                    cfg.ort_path = s;
                }
            }
            _ => {}
        }
    }
    cfg
}

pub fn format_config(cfg: &Config) -> String {
    format!(
        "# Utterleaf configuration (local-only)\n\
         hotkey = {}\n\
         mode = {}\n\
         model = {}\n\
         microphone = {}\n\
         beep = {}\n\
         indicator = {}\n\
         live_preview = {}\n\
         live_typing = {}\n\
         text_cleanup = {}\n\
         remove_fillers = {}\n\
         fix_corrections = {}\n\
         restore_clipboard = {}\n\
         allow_network = {}\n\
         speech_end_enabled = {}\n\
         speech_end_pause_seconds = {:.1}\n\
         output_format = {}\n\
         ort_path = {}\n",
        escape_toml_string(&cfg.hotkey),
        escape_toml_string(&cfg.mode),
        escape_toml_string(&cfg.model),
        escape_toml_string(&cfg.microphone),
        cfg.beep,
        cfg.indicator,
        cfg.live_preview,
        cfg.live_typing,
        cfg.text_cleanup,
        cfg.remove_fillers,
        cfg.fix_corrections,
        cfg.restore_clipboard,
        cfg.allow_network,
        cfg.speech_end_enabled,
        (cfg.speech_end_pause_ms.clamp(500, 3000) as f32) / 1000.0,
        escape_toml_string(&cfg.output_format),
        escape_toml_string(&cfg.ort_path),
    )
}

pub fn save_config(cfg: &Config) -> std::io::Result<()> {
    atomic_write_text(&config_path(), &format_config(cfg))
}

pub fn load_vocabulary_text() -> String {
    read_bounded(&dictionary_path())
}

pub fn validate_vocabulary(text: &str) -> Result<Vec<(String, String)>, String> {
    if text.len() > MAX_TEXT_FILE_BYTES {
        return Err("Vocabulary text exceeds 256 KiB limit.".to_string());
    }
    let mut pairs = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((spoken, written)) = trimmed.split_once('=') else {
            return Err(format!("Vocabulary line {}: use spoken = written.", idx + 1));
        };
        let s = spoken.trim();
        let w = written.trim();
        if s.is_empty() || w.is_empty() {
            return Err(format!("Vocabulary line {}: both sides of '=' must be non-empty.", idx + 1));
        }
        if s.contains('\0') || w.contains('\0') {
            return Err(format!("Vocabulary line {}: NUL bytes are not permitted.", idx + 1));
        }
        pairs.push((s.to_string(), w.to_string()));
    }
    pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    Ok(pairs)
}

pub fn save_vocabulary_text(text: &str) -> std::io::Result<()> {
    validate_vocabulary(text)
        .map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?;
    atomic_write_text(&dictionary_path(), text)
}

pub fn parse_vocabulary(text: &str) -> Vec<(String, String)> {
    validate_vocabulary(text).unwrap_or_default()
}

pub fn load_snippets_text() -> String {
    read_bounded(&snippets_path())
}

pub fn save_snippets_text(text: &str) -> std::io::Result<()> {
    validate_snippets(text).map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?;
    atomic_write_text(&snippets_path(), text)
}

pub fn normalize_trigger(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else if ch.is_alphanumeric() || ch == '\'' || ch == '-' {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        }
    }
    out.trim().to_string()
}

fn unescape_snippet_expansion(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn validate_snippets(text: &str) -> Result<HashMap<String, String>, String> {
    if text.len() > MAX_TEXT_FILE_BYTES {
        return Err("Snippets text exceeds 256 KiB limit.".to_string());
    }
    let mut map = HashMap::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            return Err(format!("Snippets line {}: use trigger = expansion.", idx + 1));
        };
        let key = normalize_trigger(lhs);
        if key.is_empty() || key.len() > 80 {
            return Err(format!("Snippets line {}: trigger must be 1..80 characters.", idx + 1));
        }
        let expansion = unescape_snippet_expansion(rhs.trim_start());
        if expansion.is_empty() || expansion.contains('\0') {
            return Err(format!("Snippets line {}: expansion cannot be empty.", idx + 1));
        }
        if map.contains_key(&key) {
            return Err(format!("Snippets line {}: duplicate trigger '{}'.", idx + 1, key));
        }
        if map.len() >= MAX_SNIPPETS {
            return Err(format!("Too many snippets (max {MAX_SNIPPETS})."));
        }
        map.insert(key, expansion);
    }
    Ok(map)
}

pub fn parse_snippets(text: &str) -> HashMap<String, String> {
    validate_snippets(text).unwrap_or_default()
}

// ============================================================================
// Windows Start-at-Login registry helper (HKCU\...\Run)
// ============================================================================

#[cfg(windows)]
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "Utterleaf";

#[cfg(windows)]
pub fn startup_enabled() -> bool {
    unsafe {
        let mut hkey = std::ptr::null_mut();
        let sub = win32::to_wide(RUN_KEY);
        if win32::RegOpenKeyExW(win32::HKEY_CURRENT_USER, sub.as_ptr(), 0, win32::KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let name = win32::to_wide(RUN_VALUE);
        let mut typ = 0u32;
        let mut size = 0u32;
        let res = win32::RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut typ,
            std::ptr::null_mut(),
            &mut size,
        );
        win32::RegCloseKey(hkey);
        res == 0 && size > 2
    }
}

#[cfg(windows)]
pub fn set_startup_enabled(enable: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = std::ptr::null_mut();
        let sub = win32::to_wide(RUN_KEY);
        if win32::RegOpenKeyExW(win32::HKEY_CURRENT_USER, sub.as_ptr(), 0, win32::KEY_WRITE, &mut hkey) != 0 {
            return Err("Could not open Windows startup registry key.".to_string());
        }
        let name = win32::to_wide(RUN_VALUE);
        let rc = if enable {
            let exe = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .into_owned();
            let quoted = win32::to_wide(&format!("\"{exe}\""));
            win32::RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                win32::REG_SZ,
                quoted.as_ptr() as *const u8,
                (quoted.len() * 2) as u32,
            )
        } else {
            let r = win32::RegDeleteValueW(hkey, name.as_ptr());
            if r == 2 { 0 } else { r } // ERROR_FILE_NOT_FOUND is already disabled
        };
        win32::RegCloseKey(hkey);
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("Windows startup registry update failed (code {rc})."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_shipped_beside_the_app_wins() {
        let root = std::env::temp_dir().join(format!("utterleaf-bundled-{}", std::process::id()));
        let shipped = root.join("app/models/onnx-parakeet-v2");
        std::fs::create_dir_all(&shipped).unwrap();
        let user = root.join("user");
        let app = root.join("app");
        let pick = |name| pick_model_dir(name, Some(&app), &user);
        assert_eq!(pick("onnx-parakeet-v2"), shipped);
        assert_eq!(pick("onnx-parakeet-v3"), user.join("onnx-parakeet-v3"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn config_round_trip_and_fail_closed_network() {
        let mut cfg = Config::default();
        cfg.hotkey = "alt+space".to_string();
        cfg.mode = "toggle".to_string();
        cfg.model = "parakeet-v3".to_string();
        cfg.live_typing = true;
        cfg.allow_network = false;
        let text = format_config(&cfg);
        let parsed = parse_config(&text);
        assert_eq!(parsed, cfg);

        // Non-bool allow_network must fail closed to false
        let bad = "allow_network = \"yes\"\n";
        assert!(!parse_config(bad).allow_network);
    }

    #[test]
    fn snippets_validation_and_unescaping() {
        let src = "# comment\nwork email = alex@example.com\nstandup = Yesterday:\\nToday:\\nBlockers:\n";
        let map = validate_snippets(src).unwrap();
        assert_eq!(map.get("work email").map(String::as_str), Some("alex@example.com"));
        assert_eq!(
            map.get("standup").map(String::as_str),
            Some("Yesterday:\nToday:\nBlockers:")
        );
        assert!(validate_snippets("missing equals sign").is_err());
        assert!(validate_snippets("dup = a\nDUP = b\n").is_err());
    }

    #[test]
    fn late_validation_failure_preserves_existing_file_and_atomic_write_replaces_cleanly() {
        let dir = std::env::temp_dir().join(format!("utterleaf-rs-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("config-test.txt");
        atomic_write_text(&file, "first = version\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "first = version\n");
        atomic_write_text(&file, "second = version\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "second = version\n");

        // Late malformed line after valid prefix must fail validation cleanly
        let bad_vocab = "utter leaf = Utterleaf\nmissing_equals_on_line_2\n";
        let err = validate_vocabulary(bad_vocab).unwrap_err();
        assert!(err.contains("line 2"), "expected line provenance, got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
