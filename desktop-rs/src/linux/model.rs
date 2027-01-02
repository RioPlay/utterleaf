//! Explicit model installation. Nothing here runs without a menu click or a
//! command-line request. curl supplies TLS; pinned hashes decide acceptance.
use crate::{config, ort::ONNX_REQUIRED_FILES, verified_model};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn installed(model: &str) -> bool {
    let dir = config::onnx_model_dir(model);
    // Cheap presence check. Loading verifies every byte.
    ONNX_REQUIRED_FILES
        .iter()
        .all(|file| dir.join(file).is_file())
}

/// Percent of a download that is on disk, whether or not it is verified yet.
pub fn progress(model: &str) -> u8 {
    let pack = format!("onnx-{model}");
    let dest = config::models_dir().join(&pack);
    let staging = staging().join(&pack);
    let size = |path: &Path| fs::metadata(path).map_or(0, |info| info.len());
    let (mut done, mut total) = (0, 0);
    for file in ONNX_REQUIRED_FILES {
        let whole = verified_model::size(&pack, file).unwrap_or(0);
        done += size(&dest.join(file))
            .max(size(&staging.join(file)))
            .min(whole);
        total += whole;
    }
    // Verification follows the last byte, so never claim to be finished.
    (done * 100 / total.max(1)).min(99) as u8
}

/// Partial downloads of a process that no longer runs.
fn remove_abandoned() {
    let Ok(entries) = fs::read_dir(config::models_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let owner = name.to_str().and_then(|n| n.strip_prefix(".download-"));
        if owner
            .is_some_and(|pid| pid.parse::<u32>().is_ok() && !Path::new("/proc").join(pid).exists())
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Same filesystem as the destination, so accepted files move atomically.
fn staging() -> PathBuf {
    config::models_dir().join(format!(".download-{}", std::process::id()))
}

pub fn install(model: &str) -> Result<(), String> {
    let (repo, pack) = match model {
        "parakeet-v2" => ("parakeet-tdt-0.6b-v2-onnx", "onnx-parakeet-v2"),
        "parakeet-v3" => ("parakeet-tdt-0.6b-v3-onnx", "onnx-parakeet-v3"),
        _ => return Err("Unknown speech model".into()),
    };
    let dest = config::models_dir().join(pack);
    remove_abandoned();
    let staging = staging();
    let result = fetch(repo, &staging.join(pack), &dest);
    let _ = fs::remove_dir_all(&staging);
    result
}

fn fetch(repo: &str, staging: &Path, dest: &Path) -> Result<(), String> {
    let io = |e: std::io::Error| format!("Could not store the speech model: {e}");
    fs::create_dir_all(staging).map_err(io)?;
    fs::create_dir_all(dest).map_err(io)?;
    for file in ONNX_REQUIRED_FILES {
        if verified_model::read(&dest.join(file)).is_ok() {
            continue;
        }
        let part = staging.join(file);
        let url = format!("https://huggingface.co/istupakov/{repo}/resolve/onnx-asr-v0.13/{file}");
        let status = Command::new("curl")
            // -q first: ignore ~/.curlrc, which could disable verification.
            .args(["-q", "--fail", "--silent", "--show-error", "--location"])
            .args([
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-filesize",
                "1500000000",
            ])
            .args([
                "--connect-timeout",
                "30",
                "--speed-limit",
                "1000",
                "--speed-time",
                "60",
            ])
            .arg("--output")
            .arg(&part)
            .arg(url)
            .status()
            .map_err(|_| "Install curl to download speech models")?;
        if !status.success() {
            return Err(format!("Could not download {file}"));
        }
        verified_model::read(&part)?;
        fs::rename(&part, dest.join(file)).map_err(io)?;
    }
    Ok(())
}
