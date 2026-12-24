//! Shared offline WAV transcription entry point.

use std::path::Path;
use std::time::Instant;

use crate::{config, ort::ParakeetEngine, polish::{PolishOptions, polish_local}, wav::{self, SAMPLE_RATE}};

pub fn run_transcribe_wav(wav_path: &Path, model_override: Option<&str>) -> i32 {
    let cfg = config::load_config();
    let model = model_override.unwrap_or(&cfg.model);
    let t0 = Instant::now();
    let audio = match wav::load_wav_16k(wav_path) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Audio error: {e}");
            return 1;
        }
    };
    let engine = match ParakeetEngine::load(model, &cfg.ort_path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Engine error: {e}");
            return 1;
        }
    };
    let load_ms = t0.elapsed().as_millis();
    // Run a quick warm pass + timed pass? Single pass reports cold-after-load latency truthfully!
    let t1 = Instant::now();
    match engine.transcribe(&audio) {
        Ok(res) => {
            let dec_ms = t1.elapsed().as_millis();
            let audio_sec = audio.len() as f32 / SAMPLE_RATE as f32;
            let rtf = if dec_ms > 0 { audio_sec / (dec_ms as f32 / 1000.0) } else { 0.0 };
            let vocab = config::parse_vocabulary(&config::load_vocabulary_text());
            let snippets = config::parse_snippets(&config::load_snippets_text());
            let opts = PolishOptions {
                vocab: &vocab,
                snippets: &snippets,
                text_cleanup: cfg.text_cleanup,
                remove_fillers: cfg.remove_fillers,
                fix_corrections: cfg.fix_corrections,
                output_format: &cfg.output_format,
                ..Default::default()
            };
            let polished = polish_local(&res.text, &opts);
            println!(
                "ORT v{} | model={} | load={}ms | audio={:.2}s | decode={}ms ({:.1}x RT)",
                engine.runtime_version(),
                engine.model_name,
                load_ms,
                audio_sec,
                dec_ms,
                rtf
            );
            println!("RAW     : {}", res.text);
            println!("POLISHED: {}", polished.text);
            0
        }
        Err(e) => {
            eprintln!("Transcription error: {e}");
            1
        }
    }
}
