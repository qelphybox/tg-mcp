//! The server's own speech-to-text (#59, ADR-0006): get_media `transcribe`
//! for an Account Telegram won't transcribe for, on a self-hosted server
//! that turned it on.
//!
//! [`transcribe`] asks Telegram first, always ([`Telegram::transcribe`]).
//! Only when Telegram can't ([`telegram_cannot`]: no Premium, the week's
//! free transcriptions used up, or longer than a free one takes) and the
//! server has a [`Stt`], the server hears the message itself: the file is
//! fetched with [`Download`] (method class Files, through the Account's
//! limiter), held in memory only, and handed to the [`Recogniser`] on a
//! blocking thread. Nothing is written to disk, and neither the audio nor
//! its text is ever logged: ids, sizes and durations only. No third party
//! hears it.
//!
//! Recognising speech is CPU-bound and slow, so one server runs one at a
//! time, with at most [`QUEUE_MAX`] more waiting; beyond that the caller is
//! told to retry ([`TgError::SttBusy`]). Messages longer than
//! [`MAX_AUDIO_S`] are refused before anything is downloaded.
//!
//! The recogniser itself (whisper.cpp and the audio decoders) is only in a
//! build with the `stt` cargo feature ([`whisper`]); this module is in
//! every build so the rules above are tested without a model.

#[cfg(feature = "stt")]
pub mod audio;
#[cfg(feature = "stt")]
pub mod whisper;

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::{
    limits::MethodClass,
    tg::{
        Telegram, TgError,
        chats::ChatRef,
        download::Download,
        messages::MediaKind,
        sanitise::Untrusted,
        transcribe::{Refusal, TranscribedBy, Transcript, Transcription},
    },
};

/// The longest voice message or video message the server transcribes.
pub const MAX_AUDIO_S: u32 = 5 * 60;

/// Transcriptions that may wait while one runs; one more is busy.
pub const QUEUE_MAX: usize = 3;

/// What a busy answer suggests waiting before calling again.
pub const BUSY_RETRY_S: u32 = 30;

/// How long a transcription waits for its turn before it gives up as busy:
/// longer, and the MCP client would likely have given up on the call.
pub const QUEUE_WAIT: Duration = Duration::from_secs(60);

/// The biggest file fetched for the server to hear: five minutes of a
/// voice message is well under 1 MB, of a video message a few MB.
pub const MAX_AUDIO_BYTES: u64 = 20 * 1024 * 1024;

/// The sample rate a [`Recogniser`]'s audio is decoded to (Whisper's).
pub const SAMPLE_RATE: u32 = 16_000;

/// How a message's file holds its sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    /// A voice message: Opus in Ogg.
    OggOpus,
    /// A video message: MP4, its sound AAC.
    Mp4,
}

impl AudioFormat {
    /// The format of a `kind` the server transcribes.
    pub fn of(kind: MediaKind) -> Option<Self> {
        match kind {
            MediaKind::Voice => Some(Self::OggOpus),
            MediaKind::VideoNote => Some(Self::Mp4),
            _ => None,
        }
    }
}

/// Why a [`Recogniser`] heard nothing. Messages are ours, never content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SttError {
    /// The decoded sound is longer than [`MAX_AUDIO_S`].
    #[error("it is longer than {MAX_AUDIO_S} s")]
    TooLong,
    /// The file isn't what its kind says, or is damaged.
    #[error("its sound can't be decoded ({0})")]
    Undecodable(String),
    /// The model failed.
    #[error("speech recognition failed ({0})")]
    Failed(String),
}

/// What turns a message's file into text. Blocking and CPU-bound: called on
/// a blocking thread, one at a time.
pub trait Recogniser: Send + Sync + 'static {
    /// What is said in `audio`, a whole file of `format` in memory.
    fn recognise(&self, format: AudioFormat, audio: &[u8]) -> Result<String, SttError>;
}

/// The server's speech-to-text: one per server, shared by every Account.
pub struct Stt {
    recogniser: Arc<dyn Recogniser>,
    gate: Gate,
    queue_wait: Duration,
}

impl fmt::Debug for Stt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stt")
            .field("admitted", &self.gate.admitted.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Stt {
    pub fn new(recogniser: Arc<dyn Recogniser>) -> Self {
        Self {
            recogniser,
            gate: Gate::default(),
            queue_wait: QUEUE_WAIT,
        }
    }

    /// Waiting for a turn at most `wait` instead of [`QUEUE_WAIT`].
    pub fn with_queue_wait(mut self, wait: Duration) -> Self {
        self.queue_wait = wait;
        self
    }

    /// Transcriptions running, waiting, or fetching their file to wait.
    pub fn admitted(&self) -> usize {
        self.gate.admitted.load(Ordering::Acquire)
    }

    /// The server's own transcription of message `id` of `chat`: its file
    /// in memory, heard by the recogniser once it is this call's turn.
    pub async fn transcribe(
        &self,
        telegram: Arc<dyn Telegram>,
        chat: ChatRef,
        id: i32,
    ) -> Result<Transcription, TgError> {
        let file = telegram.media_file(chat, id).await?;
        let kind = file.media.kind;
        let Some(format) = AudioFormat::of(kind) else {
            return Err(TgError::InvalidInput(format!(
                "message {id} is a {}: the server transcribes only voice messages and video \
                 messages (video_note)",
                kind.name()
            )));
        };
        if file.media.duration_s.is_some_and(|s| s > MAX_AUDIO_S) {
            return Err(too_long(id));
        }
        if file.size > MAX_AUDIO_BYTES {
            return Err(TgError::InvalidInput(format!(
                "message {id}'s file is {} bytes; the server transcribes files up to \
                 {MAX_AUDIO_BYTES} bytes. Use mode download and transcribe it locally.",
                file.size
            )));
        }
        let ticket = self.gate.enter().ok_or(TgError::SttBusy {
            seconds: BUSY_RETRY_S,
        })?;
        let mut download = Download::new(telegram, chat, id, &file);
        let mut audio = Vec::with_capacity(usize::try_from(file.size).unwrap_or(0));
        while let Some(part) = download.next_part().await? {
            audio.extend_from_slice(&part);
        }
        let turn = tokio::time::timeout(self.queue_wait, self.gate.turn())
            .await
            .map_err(|_| TgError::SttBusy {
                seconds: BUSY_RETRY_S,
            })?;
        let started = Instant::now();
        let recogniser = self.recogniser.clone();
        let bytes = audio.len();
        // The ticket and the turn go with the work: a caller that goes away
        // doesn't let the next one start while the model still runs.
        let heard = tokio::task::spawn_blocking(move || {
            let _hold = (ticket, turn);
            recogniser.recognise(format, &audio)
        })
        .await
        .map_err(|_| TgError::InvalidInput(failed(id, "the recogniser stopped")))?;
        let text = match heard {
            Ok(text) => text,
            Err(SttError::TooLong) => return Err(too_long(id)),
            Err(err) => {
                tracing::warn!(message_id = id, bytes, error = %err, "server transcription failed");
                return Err(TgError::InvalidInput(failed(id, &err.to_string())));
            }
        };
        tracing::info!(
            message_id = id,
            kind = kind.name(),
            bytes,
            audio_s = file.media.duration_s,
            took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "server transcription done"
        );
        let mut heard = Transcription {
            kind,
            transcript: Transcript::Done(text.trim().to_string()),
            trial: None,
            by: TranscribedBy::Server,
        };
        // What someone said: content, cleaned like Telegram's own text.
        heard.sanitise();
        Ok(heard)
    }
}

/// The server's speech-to-text as `TG_MCP_STT_MODEL` (`model`) asks:
/// none when it is unset; the model loaded, or the reason it can't be, in a
/// build with the `stt` feature; none, with a warning, in a build without.
pub fn from_config(model: Option<&std::path::Path>) -> anyhow::Result<Option<Arc<Stt>>> {
    let Some(path) = model else {
        return Ok(None);
    };
    #[cfg(feature = "stt")]
    {
        let started = Instant::now();
        let whisper = whisper::Whisper::load(path)?;
        tracing::info!(
            model = %path.display(),
            multilingual = whisper.multilingual(),
            threads = whisper.threads(),
            took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "server speech-to-text on: get_media transcribe falls back to it when telegram can't"
        );
        Ok(Some(Arc::new(Stt::new(Arc::new(whisper)))))
    }
    #[cfg(not(feature = "stt"))]
    {
        tracing::warn!(
            model = %path.display(),
            "TG_MCP_STT_MODEL is set, but this build has no speech-to-text (use the -stt image): ignored"
        );
        Ok(None)
    }
}

/// get_media `transcribe`: Telegram's transcription of message `id`, or,
/// when Telegram can't and `stt` is on, the server's.
pub async fn transcribe(
    telegram: Arc<dyn Telegram>,
    stt: Option<&Stt>,
    chat: ChatRef,
    id: i32,
    deadline: tokio::time::Instant,
) -> Result<Transcription, TgError> {
    match telegram.transcribe(chat, id, deadline).await {
        Err(err) if telegram_cannot(&err) => match stt {
            Some(stt) => {
                tracing::info!(
                    message_id = id,
                    because = %refusal_name(&err),
                    "telegram can't transcribe; transcribing on the server"
                );
                stt.transcribe(telegram, chat, id).await
            }
            None => Err(err),
        },
        answer => answer,
    }
}

/// Whether `err` says Telegram won't transcribe for this Account (rather
/// than that there is nothing to transcribe, or something else failed):
/// no Premium and no trial, the week's trial used up (a `FLOOD_WAIT` of
/// class Transcribe), or too long for a trial.
///
/// Falling back on that `FLOOD_WAIT` honours it: `messages.transcribeAudio`
/// is not asked again (the limiter keeps refusing it until the wait ends);
/// the server only downloads the file, in method class Files, under that
/// class's own limits. Telegram being unreachable is not "can't": that error
/// is the caller's, as for every other tool.
pub fn telegram_cannot(err: &TgError) -> bool {
    matches!(
        err,
        TgError::TranscriptionRefused {
            refusal: Refusal::PremiumRequired | Refusal::TooLong,
            ..
        } | TgError::FloodWait {
            class: MethodClass::Transcribe,
            ..
        }
    )
}

/// Why Telegram can't, for the log: a name, never Telegram's payload.
fn refusal_name(err: &TgError) -> &'static str {
    match err {
        TgError::TranscriptionRefused {
            refusal: Refusal::PremiumRequired,
            ..
        } => "premium_required",
        TgError::TranscriptionRefused {
            refusal: Refusal::TooLong,
            ..
        } => "too_long_for_trial",
        TgError::FloodWait { .. } => "trial_used_up",
        _ => "other",
    }
}

fn too_long(id: i32) -> TgError {
    TgError::InvalidInput(format!(
        "message {id} is longer than {} minutes: Telegram won't transcribe it for this \
         account, and the server transcribes at most {} minutes. Use mode download and \
         transcribe the file locally.",
        MAX_AUDIO_S / 60,
        MAX_AUDIO_S / 60
    ))
}

fn failed(id: i32, why: &str) -> String {
    format!(
        "Telegram won't transcribe message {id} for this account, and the server couldn't \
         either: {why}. Use mode download and transcribe the file locally."
    )
}

/// One transcription at a time, [`QUEUE_MAX`] more waiting.
struct Gate {
    /// Running, waiting, or downloading to wait.
    admitted: Arc<AtomicUsize>,
    turn: Arc<Semaphore>,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            admitted: Arc::default(),
            turn: Arc::new(Semaphore::new(1)),
        }
    }
}

impl Gate {
    /// A place among the admitted, or `None` when they are full.
    fn enter(&self) -> Option<Ticket> {
        // A compare-and-swap loop: `fetch_update` is deprecated on newer
        // toolchains and its successor isn't on older ones.
        let mut n = self.admitted.load(Ordering::Acquire);
        loop {
            // One running and QUEUE_MAX waiting are in already.
            if n > QUEUE_MAX {
                return None;
            }
            match self
                .admitted
                .compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Some(Ticket(self.admitted.clone())),
                Err(now) => n = now,
            }
        }
    }

    /// This one's turn to run, once the one before is done.
    async fn turn(&self) -> OwnedSemaphorePermit {
        self.turn
            .clone()
            .acquire_owned()
            .await
            .expect("the gate's semaphore is never closed")
    }
}

/// A place among the admitted, given back when dropped.
struct Ticket(Arc<AtomicUsize>);

impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telegram_cant_only_when_it_wont_for_this_account() {
        for (refusal, cannot) in [
            (Refusal::PremiumRequired, true),
            (Refusal::TooLong, true),
            // Nothing to hear, or nothing Telegram made out: the server
            // wouldn't do better.
            (Refusal::VoiceMissing, false),
            (Refusal::Failed, false),
        ] {
            assert_eq!(telegram_cannot(&refusal.error(5)), cannot, "{refusal:?}");
        }
        assert!(telegram_cannot(&TgError::FloodWait {
            seconds: 86_400,
            class: MethodClass::Transcribe,
        }));
        for other in [
            TgError::FloodWait {
                seconds: 10,
                class: MethodClass::Default,
            },
            TgError::FloodWait {
                seconds: 10,
                class: MethodClass::Files,
            },
            TgError::InvalidInput("message 5 is a photo".into()),
            TgError::Upstream("timeout".into()),
            TgError::RateLimited { seconds: 3 },
        ] {
            assert!(!telegram_cannot(&other), "{other:?}");
        }
    }

    #[test]
    fn only_voice_and_video_messages_have_a_format() {
        assert_eq!(
            AudioFormat::of(MediaKind::Voice),
            Some(AudioFormat::OggOpus)
        );
        assert_eq!(
            AudioFormat::of(MediaKind::VideoNote),
            Some(AudioFormat::Mp4)
        );
        for kind in [
            MediaKind::Audio,
            MediaKind::Video,
            MediaKind::Photo,
            MediaKind::Document,
        ] {
            assert_eq!(AudioFormat::of(kind), None, "{kind:?}");
        }
    }

    #[test]
    fn the_gate_admits_one_running_and_three_waiting() {
        let gate = Gate::default();
        let tickets: Vec<_> = (0..1 + QUEUE_MAX).map(|_| gate.enter()).collect();
        assert!(tickets.iter().all(Option::is_some));
        assert!(gate.enter().is_none(), "the fifth is busy");
        drop(tickets.into_iter().next());
        assert!(gate.enter().is_some(), "a place freed is taken again");
    }

    #[tokio::test]
    async fn turns_come_one_at_a_time() {
        let gate = Gate::default();
        let first = gate.turn().await;
        let second = tokio::time::timeout(std::time::Duration::from_millis(50), gate.turn()).await;
        assert!(second.is_err(), "the second waits while the first runs");
        drop(first);
        let _second = gate.turn().await;
    }

    #[test]
    fn errors_point_to_download_and_say_nothing_heard() {
        let long = too_long(5).to_string();
        assert!(
            long.contains("5 minutes") && long.contains("mode download"),
            "{long}"
        );
        let failed = failed(5, "its sound can't be decoded (not Ogg)");
        assert!(failed.contains("mode download"), "{failed}");
    }
}
