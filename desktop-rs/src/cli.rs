//! Console diagnostic & scripting CLI entrypoint (`utterleaf-rs-cli.exe`).

fn main() {
    utterleaf_core::win32::enable_dpi_awareness();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = utterleaf_core::app::run_entry(&args, true);
    if code != 0 {
        std::process::exit(code);
    }
}
