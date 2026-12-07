//! A plain-text document's text, for get_media mode `document` (#58): what
//! clients without a shell read a file through.
//!
//! [`fetch`] finds the message's file with [`Telegram::media_file`] (as
//! `download` does) and reads all of it with [`Download::next_part`]: one
//! `upload.getFile` per part, through the Account's limiter (method class
//! Files). Never grammers' `iter_download`. A plain-text file (`text/*` or
//! JSON by MIME type or, without a telling one, by extension) comes back as
//! its text, decoded lossily as UTF-8. Everything else, a PDF included, and
//! anything over [`MAX_DOCUMENT_BYTES`], is the caller's error, pointing to
//! `download`: an embedded PDF doesn't reach the model in Claude's apps (#58),
//! and reading one needs text extracted on the server (#160).
//!
//! The text is content written by other people: [`fetch`] is only reached
//! through [`super::sanitise::Sanitised::document`], which sanitises it (and
//! the file name and MIME type) like message text before any tool sees it.

use std::{fmt, sync::Arc};

use super::{
    Telegram, TgError,
    chats::ChatRef,
    download::{Download, MediaFile},
    messages::{Media, MediaKind},
};

/// The largest file mode `document` reads: 1 MiB, ten times the text it
/// returns at most.
pub const MAX_DOCUMENT_BYTES: u64 = 1024 * 1024;

/// Extensions read as text when the MIME type says nothing (missing, or
/// `application/octet-stream`).
const TEXT_EXTENSIONS: [&str; 6] = ["txt", "text", "csv", "md", "markdown", "json"];

/// A message's plain-text document and its text. `Debug` shows sizes only.
#[derive(Clone, PartialEq, Eq)]
pub struct Document {
    /// What get_messages says of it; `file_name` and `mime_type` are the
    /// sender's (sanitised by the time a tool sees them).
    pub media: Media,
    /// The file's size in bytes.
    pub size: u64,
    /// The file's MIME type when it is `text/*` or `application/json`, else
    /// `text/plain`.
    pub mime_type: String,
    /// The file's text, decoded lossily as UTF-8.
    pub text: String,
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("size", &self.size)
            .field("text_len", &self.text.len())
            .finish_non_exhaustive()
    }
}

/// What a document of `media` is to this mode, without fetching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Pdf,
    Other,
}

/// Text by `text/*` or JSON MIME type, or by extension when the MIME type
/// says nothing; a PDF the same way, to say so in its error.
fn kind(media: &Media) -> Kind {
    let mime = media
        .mime_type
        .as_deref()
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty());
    let extension = media
        .file_name
        .as_deref()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.trim().to_ascii_lowercase());
    match mime.as_deref() {
        Some("application/pdf") => return Kind::Pdf,
        Some(m) if m.starts_with("text/") || m == "application/json" => return Kind::Text,
        None | Some("application/octet-stream") => {}
        Some(_) => return Kind::Other,
    }
    match extension.as_deref() {
        Some("pdf") => Kind::Pdf,
        Some(ext) if TEXT_EXTENSIONS.contains(&ext) => Kind::Text,
        _ => Kind::Other,
    }
}

/// The MIME type a text document is reported with.
fn text_mime_type(media: &Media) -> String {
    media
        .mime_type
        .as_deref()
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| {
            (m.starts_with("text/") || m == "application/json")
                && m.len() <= 64
                && m.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b"/!#$&^_.+-".contains(&b)
                })
        })
        .unwrap_or_else(|| "text/plain".into())
}

/// The text of message `message_id`'s document in `chat`, fetched whole
/// through `telegram` (the raw Live client or the fake: only
/// [`super::sanitise::Sanitised::document`] calls this, and sanitises the
/// result).
pub async fn fetch(
    telegram: Arc<dyn Telegram>,
    chat: ChatRef,
    message_id: i32,
) -> Result<Document, TgError> {
    let file = telegram.media_file(chat, message_id).await?;
    check(message_id, &file)?;
    let mut download = Download::new(telegram, chat, message_id, &file);
    let mut bytes = Vec::with_capacity(file.size as usize);
    while let Some(part) = download.next_part().await? {
        bytes.extend(part);
    }
    Ok(Document {
        mime_type: text_mime_type(&file.media),
        text: String::from_utf8_lossy(&bytes).into_owned(),
        media: file.media,
        size: file.size,
    })
}

/// Whether `file` is a document this mode reads; the error says what to do
/// instead. Ours only, never the sender's names: errors are logged.
fn check(message_id: i32, file: &MediaFile) -> Result<(), TgError> {
    let media_kind = file.media.kind;
    if media_kind != MediaKind::Document {
        return Err(TgError::InvalidInput(format!(
            "message {message_id}'s media is a {}, not a document: mode document reads \
             plain-text files only; use mode download (or view / transcribe where they apply)",
            media_kind.name()
        )));
    }
    match kind(&file.media) {
        Kind::Text => {}
        Kind::Pdf => {
            return Err(TgError::InvalidInput(format!(
                "message {message_id}'s document is a PDF: mode document reads plain-text files \
                 only (text/*, JSON, CSV, Markdown); use mode download"
            )));
        }
        Kind::Other => {
            return Err(TgError::InvalidInput(format!(
                "message {message_id}'s document is not a plain-text file (text/*, JSON, CSV, \
                 Markdown): mode document can't read it; use mode download"
            )));
        }
    }
    if file.size > MAX_DOCUMENT_BYTES {
        return Err(TgError::InvalidInput(format!(
            "message {message_id}'s document is {} bytes; mode document reads files up to 1 MiB \
             ({MAX_DOCUMENT_BYTES} bytes); use mode download",
            file.size
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(mime: Option<&str>, name: Option<&str>) -> Media {
        Media {
            mime_type: mime.map(Into::into),
            file_name: name.map(Into::into),
            ..Media::from(MediaKind::Document)
        }
    }

    #[test]
    fn plain_text_and_pdfs_are_told_by_mime_type_or_extension() {
        let cases = [
            (Some("application/pdf"), None, Kind::Pdf),
            (Some("Application/PDF"), Some("x.txt"), Kind::Pdf),
            (None, Some("tickets.PDF"), Kind::Pdf),
            (Some("application/octet-stream"), Some("a.pdf"), Kind::Pdf),
            (Some("text/plain"), None, Kind::Text),
            (Some("text/csv"), Some("a.csv"), Kind::Text),
            (Some("text/markdown"), None, Kind::Text),
            (Some("application/json"), None, Kind::Text),
            (None, Some("notes.md"), Kind::Text),
            (Some("application/octet-stream"), Some("a.json"), Kind::Text),
            // A MIME type that says what it is wins over the extension.
            (Some("application/zip"), Some("a.txt"), Kind::Other),
            (Some("image/png"), Some("a.pdf"), Kind::Other),
            (None, Some("archive.zip"), Kind::Other),
            (None, None, Kind::Other),
        ];
        for (mime, name, expected) in cases {
            assert_eq!(kind(&doc(mime, name)), expected, "{mime:?} {name:?}");
        }
    }

    #[test]
    fn a_text_document_has_its_files_text_mime_type_or_text_plain() {
        assert_eq!(text_mime_type(&doc(Some("text/csv"), None)), "text/csv");
        assert_eq!(
            text_mime_type(&doc(Some("application/json"), None)),
            "application/json"
        );
        for mime in [None, Some("application/octet-stream"), Some("text/a b")] {
            assert_eq!(text_mime_type(&doc(mime, Some("a.md"))), "text/plain");
        }
    }
}
