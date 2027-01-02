//! Console diagnostic & scripting CLI entrypoint (`utterleaf-rs-cli.exe`).

#[cfg(windows)]
fn main() {
    utterleaf_core::win32::enable_dpi_awareness();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = utterleaf_core::app::run_entry(&args, true);
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(unix)]
fn main() {
    use std::path::Path;

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let code = match args.as_slice() {
        [flag] if flag == "--version" => {
            println!("Utterleaf Native Rust v{}", env!("CARGO_PKG_VERSION"));
            0
        }
        [flag] if flag == "--doctor" => match utterleaf_core::ort::runtime_version() {
            Ok(version) => {
                println!("ONNX Runtime {version}");
                0
            }
            Err(error) => {
                eprintln!("{error}");
                1
            }
        },
        [flag, wav] if flag == "--transcribe-wav" => {
            utterleaf_core::file_transcription::run_transcribe_wav(Path::new(wav), None)
        }
        [flag, wav, model] if flag == "--transcribe-wav" && matches!(model.to_str(), Some("parakeet-v2" | "parakeet-v3")) => {
            utterleaf_core::file_transcription::run_transcribe_wav(Path::new(wav), model.to_str())
        }
        #[cfg(target_os = "linux")]
        [flag, model]
            if flag == "--download-model"
                && matches!(model.to_str(), Some("parakeet-v2" | "parakeet-v3")) =>
        {
            match utterleaf_core::linux::model::install(model.to_str().unwrap_or_default()) {
                Ok(()) => {
                    println!("Model verified and installed");
                    0
                }
                Err(error) => {
                    eprintln!("{error}");
                    1
                }
            }
        }
        _ => {
            eprintln!("Usage: utterleaf-rs-cli --version | --doctor | --transcribe-wav <file> [parakeet-v2|parakeet-v3]");
            #[cfg(target_os = "linux")]
            eprintln!("       utterleaf-rs-cli --download-model parakeet-v2|parakeet-v3");
            2
        }
    };
    std::process::exit(code);
}
