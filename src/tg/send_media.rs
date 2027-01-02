//! Files the Account sends (#212), independent of grammers/TL.
//!
//! A file to send is a [`NewMedia`]: bytes the user uploaded through an
//! Upload link ([`crate::uploads`]), checked against the `kind` asked for
//! ([`check_file`]), with a caption formatted like a message's text
//! ([`MAX_CAPTION_CHARS`]) and placed like a message
//! ([`super::compose::place`]). It is a send: `upload.saveFilePart` for the
//! bytes (method class Files), then `messages.sendMedia` (Writes, Send cap).
//! [`MediaPreview`] is what `send_media` with `dry_run` shows instead (#191):
//! nothing uploaded, nothing sent.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    TgError,
    chats::{ChatId, ChatRef},
    markdown::FormattedText,
    send::random_id,
};

/// Telegram's limit on a caption for an Account without Premium.
pub const MAX_CAPTION_CHARS: usize = 1024;
/// The largest file this server sends: the Upload link's limit.
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
/// `upload.saveFilePart`'s part size: 512 KiB divides 1 MiB, as Telegram asks.
pub const PART_BYTES: usize = 512 * 1024;
/// Longest reply snippet a preview shows, in characters.
pub const MAX_SNIPPET_CHARS: usize = 100;

/// How Telegram shows the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SendKind {
    /// Shown as a picture: JPEG, PNG or WebP.
    Photo,
    /// Any file, shown with its name and size.
    Document,
    /// A voice message: OGG with Opus audio.
    Voice,
}

impl SendKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Document => "document",
            Self::Voice => "voice",
        }
    }
}

/// An uploaded file, in memory only. The name is the user's: content, never
/// logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBytes {
    pub name: String,
    /// What the bytes are, as [`sniff`] reads them (or what the upload said).
    pub mime_type: String,
    pub bytes: Arc<Vec<u8>>,
}

impl FileBytes {
    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    /// The SHA-256 of the bytes: what the duplicate guard compares.
    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.bytes.as_slice()).into()
    }
}

/// A file to send, as `messages.sendMedia` takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMedia {
    pub chat: ChatRef,
    pub kind: SendKind,
    pub file: FileBytes,
    /// Empty: no caption.
    pub caption: FormattedText,
    pub reply_to: Option<i32>,
    pub topic: Option<i32>,
    /// A voice message's length, read from the OGG ([`check_file`]).
    pub duration_s: Option<u32>,
    /// Telegram's `random_id`: the same id is never sent twice.
    pub random_id: i64,
}

impl NewMedia {
    /// A checked file with a fresh `random_id`: the bytes fit `kind`, the
    /// caption fits Telegram's limit.
    pub fn new(
        chat: ChatRef,
        kind: SendKind,
        file: FileBytes,
        caption: FormattedText,
        reply_to: Option<i32>,
        topic: Option<i32>,
    ) -> Result<Self, TgError> {
        let duration_s = check_file(kind, &file)?;
        let length = caption.text.chars().count();
        if length > MAX_CAPTION_CHARS {
            return Err(invalid(format!(
                "the caption is {length} characters once formatted; Telegram takes at most \
                 {MAX_CAPTION_CHARS}"
            )));
        }
        Ok(Self {
            chat,
            kind,
            file,
            caption,
            reply_to,
            topic,
            duration_s,
            random_id: random_id(),
        })
    }

    /// What the duplicate guard compares: the file's bytes, how it is sent
    /// and its caption. The same file and caption twice within the window is
    /// not sent again.
    pub fn guarded_text(&self) -> FormattedText {
        let digest = self.file.digest();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        FormattedText {
            text: format!(
                "media\u{0}{}\u{0}{hex}\u{0}{}",
                self.kind.name(),
                self.caption.text
            ),
            entities: self.caption.entities.clone(),
        }
    }
}

/// Where a file would go, as Telegram would place it (`dry_run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPreview {
    pub chat: ChatId,
    /// The Chat's title or the person's name, when Telegram told it.
    pub title: Option<String>,
    /// Only in a forum: the Topic it would go to (General is 1).
    pub topic: Option<i32>,
    pub reply_to: Option<i32>,
    /// The start of the message it replies to ([`MAX_SNIPPET_CHARS`]).
    pub reply_snippet: Option<String>,
}

/// What the bytes are, by their first bytes: the formats [`SendKind`] cares
/// about, else `None`.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"OggS") {
        Some("audio/ogg")
    } else if bytes.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else {
        None
    }
}

/// Whether `file` can go as `kind`: not empty, within [`MAX_FILE_BYTES`],
/// a photo a JPEG, PNG or WebP, a voice message OGG with Opus audio. A voice
/// message's length in whole seconds.
pub fn check_file(kind: SendKind, file: &FileBytes) -> Result<Option<u32>, TgError> {
    let size = file.size();
    if size == 0 {
        return Err(invalid("the uploaded file is empty"));
    }
    if size > MAX_FILE_BYTES {
        return Err(invalid(format!(
            "the file is {size} bytes; this server sends at most {MAX_FILE_BYTES}"
        )));
    }
    match kind {
        SendKind::Document => Ok(None),
        SendKind::Photo => match sniff(&file.bytes) {
            Some("image/jpeg" | "image/png" | "image/webp") => Ok(None),
            _ => Err(invalid(
                "a photo must be a JPEG, PNG or WebP image; send other files as `document`",
            )),
        },
        SendKind::Voice => opus_duration(&file.bytes).map(Some).ok_or_else(|| {
            invalid(
                "a voice message must be OGG with Opus audio (as Telegram records them); send \
                 other audio as `document`",
            )
        }),
    }
}

/// An OGG Opus file's length in whole seconds (at least 1), from its last
/// page's granule position less the pre-skip; `None` if it is no OGG Opus.
fn opus_duration(bytes: &[u8]) -> Option<u32> {
    if !bytes.starts_with(b"OggS") || bytes.len() < 28 {
        return None;
    }
    // The first page carries the OpusHead packet.
    let segments = usize::from(bytes[26]);
    let head = 27 + segments;
    let packet = bytes.get(head..head + 19)?;
    if &packet[..8] != b"OpusHead" {
        return None;
    }
    let pre_skip = u64::from(u16::from_le_bytes([packet[10], packet[11]]));
    // The last page: the last "OggS" with room for its header.
    let last = bytes
        .windows(4)
        .rposition(|w| w == b"OggS")
        .filter(|&at| at + 14 <= bytes.len())?;
    let granule = u64::from_le_bytes(bytes[last + 6..last + 14].try_into().ok()?);
    let samples = granule.saturating_sub(pre_skip);
    let seconds = samples.div_ceil(48_000).max(1);
    u32::try_from(seconds).ok()
}

/// The start of a replied-to message's text, for a preview.
pub fn snippet(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut cut: String = text.chars().take(MAX_SNIPPET_CHARS).collect();
    if text.chars().count() > MAX_SNIPPET_CHARS {
        cut.push('…');
    }
    Some(cut)
}

fn invalid(message: impl Into<String>) -> TgError {
    TgError::InvalidInput(message.into())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A one-page-head OGG Opus stream of `seconds`, as far as
    /// [`opus_duration`] reads it.
    pub(crate) fn ogg_opus(seconds: u64) -> Vec<u8> {
        let page = |granule: u64, body: &[u8]| {
            let mut page = b"OggS".to_vec();
            page.extend([0, 2]);
            page.extend(granule.to_le_bytes());
            page.extend([0; 12]);
            page.push(1);
            page.push(u8::try_from(body.len()).unwrap());
            page.extend(body);
            page
        };
        let mut head = b"OpusHead".to_vec();
        head.extend([1, 1]);
        head.extend(312u16.to_le_bytes());
        head.extend([0; 7]);
        let mut ogg = page(0, &head);
        ogg.extend(page(seconds * 48_000 + 312, &[0; 10]));
        ogg
    }

    pub(crate) fn png() -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend([0; 32]);
        png
    }

    fn file(bytes: Vec<u8>) -> FileBytes {
        FileBytes {
            name: "f".into(),
            mime_type: "application/octet-stream".into(),
            bytes: Arc::new(bytes),
        }
    }

    #[test]
    fn the_bytes_say_what_they_are() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff(&png()), Some("image/png"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(&ogg_opus(3)), Some("audio/ogg"));
        assert_eq!(sniff(b"%PDF-1.7"), Some("application/pdf"));
        assert_eq!(sniff(b"hello"), None);
    }

    #[test]
    fn a_file_fits_its_kind_or_says_how_to_send_it() {
        assert_eq!(check_file(SendKind::Photo, &file(png())).unwrap(), None);
        assert_eq!(
            check_file(SendKind::Voice, &file(ogg_opus(7))).unwrap(),
            Some(7)
        );
        assert_eq!(
            check_file(SendKind::Document, &file(b"notes".to_vec())).unwrap(),
            None
        );
        let error = |kind, bytes| check_file(kind, &file(bytes)).unwrap_err().to_string();
        assert!(
            error(SendKind::Photo, b"notes".to_vec()).contains("send other files as `document`")
        );
        assert!(error(SendKind::Voice, png()).contains("OGG with Opus"));
        assert!(error(SendKind::Document, Vec::new()).contains("empty"));
        assert!(error(SendKind::Document, vec![0; MAX_FILE_BYTES + 1]).contains("at most"));
        // OGG, but not Opus.
        let mut vorbis = ogg_opus(2);
        vorbis[28..36].copy_from_slice(b"\x01vorbis\0");
        assert!(error(SendKind::Voice, vorbis).contains("OGG with Opus"));
    }

    #[test]
    fn a_caption_has_telegrams_limit_and_the_guard_tells_files_apart() {
        let chat: ChatRef = "chat:5".parse().unwrap();
        let caption = |text: &str| FormattedText {
            text: text.into(),
            entities: Vec::new(),
        };
        let media = |bytes: Vec<u8>, kind, text: &str| {
            NewMedia::new(chat, kind, file(bytes), caption(text), None, None)
        };
        assert!(
            media(b"a".to_vec(), SendKind::Document, &"x".repeat(1025))
                .unwrap_err()
                .to_string()
                .contains("at most 1024")
        );
        let one = media(b"a".to_vec(), SendKind::Document, "hi").unwrap();
        assert_eq!(
            one.guarded_text(),
            media(b"a".to_vec(), SendKind::Document, "hi")
                .unwrap()
                .guarded_text()
        );
        assert_ne!(one.random_id, 0);
        for other in [
            media(b"b".to_vec(), SendKind::Document, "hi").unwrap(),
            media(b"a".to_vec(), SendKind::Document, "ho").unwrap(),
        ] {
            assert_ne!(one.guarded_text(), other.guarded_text());
        }
    }

    #[test]
    fn real_voice_files_read_their_length() {
        let tone = include_bytes!("../../tests/fixtures/tone-2s.ogg").to_vec();
        assert_eq!(check_file(SendKind::Voice, &file(tone)).unwrap(), Some(2));
        let speech = include_bytes!("../../acceptance/fixtures/voice-ask-not.ogg").to_vec();
        assert_eq!(
            check_file(SendKind::Voice, &file(speech)).unwrap(),
            Some(11)
        );
        let icon = include_bytes!("../../assets/icon/icon-128.png").to_vec();
        assert_eq!(check_file(SendKind::Photo, &file(icon)).unwrap(), None);
    }

    #[test]
    fn a_snippet_is_short() {
        assert_eq!(snippet("  "), None);
        assert_eq!(snippet("hello").as_deref(), Some("hello"));
        let long = snippet(&"é".repeat(150)).unwrap();
        assert_eq!(long.chars().count(), MAX_SNIPPET_CHARS + 1);
        assert!(long.ends_with('…'));
    }
}
