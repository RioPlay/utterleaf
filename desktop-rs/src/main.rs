//! Windowless desktop GUI entrypoint (`utterleaf-rs.exe` — no console window flash!).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    utterleaf_core::win32::enable_dpi_awareness();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = utterleaf_core::app::run_entry(&args, false);
    if code != 0 {
        std::process::exit(code);
    }
}
