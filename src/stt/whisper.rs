//! The [`Recogniser`] of the `-stt` image: whisper.cpp (through
//! `whisper-rs`) with a ggml model file the operator chose (#59, ADR-0006).
//!
//! The model is loaded once at startup and shared; each transcription gets
//! a fresh whisper state, so nothing heard stays in memory after it. The
//! language is detected per message, so a multilingual model (not a `.en`
//! one) hears any language it knows. whisper.cpp's and ggml's own logging
//! is switched off ([`whisper_rs::install_logging_hooks`] with no backend):
//! it must never print what it heard.

use std::path::Path;

use anyhow::{Context, bail};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use super::{AudioFormat, Recogniser, SAMPLE_RATE, SttError, audio};

/// At most this many CPU threads for one transcription: more barely helps
/// whisper.cpp on a small server and starves everything else.
const MAX_THREADS: usize = 4;

pub struct Whisper {
    context: WhisperContext,
    threads: i32,
}

impl Whisper {
    /// The model at `path`. A missing, unreadable or malformed file is an
    /// error saying which.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        cpu_supported()?;
        whisper_rs::install_logging_hooks();
        let meta = std::fs::metadata(path).with_context(|| {
            format!(
                "TG_MCP_STT_MODEL={}: the speech-to-text model can't be read",
                path.display()
            )
        })?;
        if !meta.is_file() {
            bail!(
                "TG_MCP_STT_MODEL={}: not a file; point it at a ggml model such as ggml-base.bin",
                path.display()
            );
        }
        std::fs::File::open(path).with_context(|| {
            format!(
                "TG_MCP_STT_MODEL={}: the speech-to-text model can't be read",
                path.display()
            )
        })?;
        let Some(utf8) = path.to_str() else {
            bail!("TG_MCP_STT_MODEL: the path must be UTF-8");
        };
        let context = WhisperContext::new_with_params(utf8, WhisperContextParameters::default())
            .map_err(|e| {
                anyhow::anyhow!(
                    "TG_MCP_STT_MODEL={}: not a whisper.cpp ggml model ({e})",
                    path.display()
                )
            })?;
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(MAX_THREADS);
        Ok(Self {
            context,
            threads: i32::try_from(threads).unwrap_or(1),
        })
    }

    /// The CPU threads one transcription uses.
    pub fn threads(&self) -> i32 {
        self.threads
    }

    /// Whether the model hears more than English.
    pub fn multilingual(&self) -> bool {
        self.context.is_multilingual()
    }
}

/// The -stt image builds ggml for x86-64-v3 on amd64 (Dockerfile): on an
/// older CPU it would die with SIGILL on the first transcription, so say so
/// at startup instead. arm64 builds for its baseline: nothing to check.
fn cpu_supported() -> anyhow::Result<()> {
    #[cfg(target_arch = "x86_64")]
    {
        let missing: Vec<&str> = [
            ("AVX", std::arch::is_x86_feature_detected!("avx")),
            ("AVX2", std::arch::is_x86_feature_detected!("avx2")),
            ("FMA", std::arch::is_x86_feature_detected!("fma")),
            ("F16C", std::arch::is_x86_feature_detected!("f16c")),
            ("BMI2", std::arch::is_x86_feature_detected!("bmi2")),
        ]
        .into_iter()
        .filter_map(|(name, has)| (!has).then_some(name))
        .collect();
        if !missing.is_empty() {
            bail!(
                "TG_MCP_STT_MODEL is set, but this CPU lacks {}: the -stt image's \
                 speech-to-text needs an x86-64-v3 CPU (AVX2; Intel Haswell or AMD Zen, \
                 2013 or later). Unset TG_MCP_STT_MODEL to run without it.",
                missing.join(", ")
            );
        }
    }
    Ok(())
}

impl Recogniser for Whisper {
    fn recognise(&self, format: AudioFormat, file: &[u8]) -> Result<String, SttError> {
        let samples = audio::decode(format, file)?;
        // Under a tenth of a second: nothing to hear.
        if samples.len() < SAMPLE_RATE as usize / 10 {
            return Ok(String::new());
        }
        let failed = |e: whisper_rs::WhisperError| SttError::Failed(e.to_string());
        let mut state = self.context.create_state().map_err(failed)?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(self.threads);
        // Detected per message (no CString leaked per call, unlike a name).
        params.set_language(None);
        params.set_translate(false);
        params.set_no_timestamps(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        state.full(params, &samples).map_err(failed)?;
        let mut text = String::new();
        for segment in state.as_iter() {
            text.push_str(&segment.to_str_lossy().map_err(failed)?);
        }
        Ok(text.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_wrong_model_fails_saying_which() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("ggml-base.bin");
        let err = Whisper::load(&missing).err().unwrap().to_string();
        assert!(
            err.contains("TG_MCP_STT_MODEL") && err.contains("ggml-base.bin"),
            "{err}"
        );
        let err = Whisper::load(dir.path()).err().unwrap().to_string();
        assert!(err.contains("not a file"), "{err}");
        let junk = dir.path().join("junk.bin");
        std::fs::write(&junk, b"not a model").unwrap();
        let err = Whisper::load(&junk).err().unwrap().to_string();
        assert!(err.contains("not a whisper.cpp ggml model"), "{err}");
    }

    /// With a real model: `TG_MCP_STT_TEST_MODEL=/path/to/ggml-tiny.bin
    /// cargo test --features stt -- --ignored hears`. Two seconds of a tone
    /// hold no words; this proves the whole path runs, and how long it takes.
    #[test]
    #[ignore = "needs a model: TG_MCP_STT_TEST_MODEL"]
    fn hears_a_voice_message_and_a_video_message_with_a_real_model() {
        let model = std::env::var("TG_MCP_STT_TEST_MODEL").expect("TG_MCP_STT_TEST_MODEL");
        let whisper = Whisper::load(Path::new(&model)).unwrap();
        for (format, path) in [
            (AudioFormat::OggOpus, "TG_MCP_STT_TEST_VOICE"),
            (AudioFormat::Mp4, "TG_MCP_STT_TEST_ROUND"),
        ] {
            let Ok(file) = std::env::var(path) else {
                continue;
            };
            let audio = std::fs::read(file).unwrap();
            let started = std::time::Instant::now();
            let text = whisper.recognise(format, &audio).unwrap();
            eprintln!("{format:?}: {:?} in {:?}", text, started.elapsed());
            assert!(!text.is_empty());
        }
    }
}
