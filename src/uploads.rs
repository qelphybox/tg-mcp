//! Upload links (#212): a one-time page where the user puts a file for
//! `send_media`, made by `upload_file`.
//!
//! Like Media links and Connect links they live in memory only, keyed by the
//! SHA-256 of their secret, and are gone on restart. A link takes one file,
//! at most [`MAX_UPLOAD_BYTES`]; the file stays in memory, bound to the Grant
//! and to an `upload_id` the agent names it by, until `send_media` sends it
//! or [`UPLOAD_LINK_TTL`] passes. It is never written to disk or the
//! database, and nothing of it (name, type, bytes) is logged: sizes only.
//! Revoking the Grant drops its links and files at once.
//!
//! `GET /upload/{link}` is a plain HTML form (no JavaScript); `POST` takes it
//! as `multipart/form-data` with the file in the field `file`, from the form
//! or from `curl -F file=@path <url>`. Unknown, expired and used-up links
//! are a bare 404. Rate-limited per client IP like the other anonymous pages.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime},
};

use axum::{
    Router,
    extract::{DefaultBodyLimit, Multipart, Path, State},
    http::{StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::{
    auth::{
        AuthState,
        pages::{esc, page},
        rate_limit::{self, Endpoint},
    },
    sessions::GrantId,
    tg::send_media::{FileBytes, MAX_FILE_BYTES, sniff},
};

/// How long an Upload link works, and its file stays, after it was made.
pub const UPLOAD_LINK_TTL: Duration = Duration::from_secs(15 * 60);
/// The largest file an Upload link takes.
pub const MAX_UPLOAD_BYTES: usize = MAX_FILE_BYTES;
/// Upload links (with their files) one Grant may hold at once.
pub const MAX_OPEN_UPLOADS_PER_GRANT: usize = 3;
/// All uploaded and arriving files, server-wide: what the memory allows.
pub const MAX_PENDING_BYTES: usize = 256 * 1024 * 1024;
/// Longest file name kept, in characters.
const MAX_NAME_CHARS: usize = 100;

/// An Upload link as `upload_file` hands it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadLink {
    /// What `send_media` names the file by. Not a credential: only this
    /// Grant can use it.
    pub upload_id: String,
    /// The page. A credential: whoever has it can put a file there.
    pub url: String,
    /// When the link and its file are gone (UTC, RFC 3339).
    pub expires_at: String,
}

/// No room for another Upload link for this Grant.
#[derive(Debug, thiserror::Error)]
#[error(
    "{MAX_OPEN_UPLOADS_PER_GRANT} upload links are open for this connection already; each ends \
     15 minutes after it was made, or when send_media sends its file"
)]
pub struct TooManyUploads;

struct Entry {
    grant_id: GrantId,
    upload_id: String,
    expires: Instant,
    file: Option<FileBytes>,
    /// A file is arriving through it now.
    receiving: bool,
}

/// What a page for a live link shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadView {
    pub grant_id: GrantId,
    pub expires_at: String,
    /// The file's name and size, once uploaded.
    pub uploaded: Option<(String, usize)>,
}

/// Why a file can't arrive through a link now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReceiving {
    /// Unknown or expired.
    Gone,
    /// It has its file already.
    Used,
    /// Another file is arriving through it.
    Busy,
    /// The server holds as many files as its memory allows.
    Full,
}

/// What `send_media` finds for an `upload_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upload {
    Ready(FileBytes),
    /// The link is open, but nothing was uploaded through it yet.
    Waiting {
        expires_at: String,
    },
    /// Unknown to this Grant, expired, or sent already.
    Gone,
}

pub struct Uploads {
    base_url: String,
    entries: Mutex<HashMap<[u8; 32], Entry>>,
}

impl Uploads {
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            entries: Mutex::default(),
        }
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<[u8; 32], Entry>> {
        self.entries.lock().expect("upload links lock")
    }

    /// A new Upload link for the Grant.
    pub fn issue(&self, grant_id: &GrantId) -> Result<UploadLink, TooManyUploads> {
        let now = Instant::now();
        let mut entries = self.entries();
        entries.retain(|_, e| e.expires > now);
        if entries.values().filter(|e| &e.grant_id == grant_id).count()
            >= MAX_OPEN_UPLOADS_PER_GRANT
        {
            return Err(TooManyUploads);
        }
        let link = random(32);
        let upload_id = format!("up_{}", random(12));
        entries.insert(
            hash(&link),
            Entry {
                grant_id: grant_id.clone(),
                upload_id: upload_id.clone(),
                expires: now + UPLOAD_LINK_TTL,
                file: None,
                receiving: false,
            },
        );
        tracing::info!(grant_id = %grant_id, "upload link issued");
        Ok(UploadLink {
            upload_id,
            url: format!("{}/upload/{link}", self.base_url),
            expires_at: crate::links::expires_at(SystemTime::now() + UPLOAD_LINK_TTL),
        })
    }

    /// What a live link's page shows; `None` if unknown or expired.
    pub fn view(&self, link: &str) -> Option<UploadView> {
        let now = Instant::now();
        let entries = self.entries();
        let entry = entries.get(&hash(link)).filter(|e| e.expires > now)?;
        Some(UploadView {
            grant_id: entry.grant_id.clone(),
            expires_at: expires_at(entry.expires, now),
            uploaded: entry.file.as_ref().map(|f| (f.name.clone(), f.size())),
        })
    }

    /// Start receiving a file through `link`: room for one more file of
    /// [`MAX_UPLOAD_BYTES`] is held until [`Self::received`] or
    /// [`Self::abandoned`].
    pub fn receive(&self, link: &str) -> Result<GrantId, NotReceiving> {
        let now = Instant::now();
        let mut entries = self.entries();
        entries.retain(|_, e| e.expires > now);
        let pending: usize = entries
            .values()
            .map(|e| {
                e.file.as_ref().map_or(
                    if e.receiving { MAX_UPLOAD_BYTES } else { 0 },
                    FileBytes::size,
                )
            })
            .sum();
        let entry = entries.get_mut(&hash(link)).ok_or(NotReceiving::Gone)?;
        if entry.file.is_some() {
            return Err(NotReceiving::Used);
        }
        if entry.receiving {
            return Err(NotReceiving::Busy);
        }
        if pending + MAX_UPLOAD_BYTES > MAX_PENDING_BYTES {
            return Err(NotReceiving::Full);
        }
        entry.receiving = true;
        Ok(entry.grant_id.clone())
    }

    /// The file arrived: keep it for `send_media`. `false` if the link
    /// expired (or was revoked) meanwhile.
    pub fn received(&self, link: &str, file: FileBytes) -> bool {
        let mut entries = self.entries();
        let Some(entry) = entries
            .get_mut(&hash(link))
            .filter(|e| e.expires > Instant::now())
        else {
            return false;
        };
        tracing::info!(grant_id = %entry.grant_id, size_bytes = file.size(), "file uploaded");
        entry.receiving = false;
        entry.file = Some(file);
        true
    }

    /// Nothing usable arrived: the link takes a file again.
    pub fn abandoned(&self, link: &str) {
        if let Some(entry) = self.entries().get_mut(&hash(link)) {
            entry.receiving = false;
        }
    }

    /// The Grant's file `upload_id`.
    pub fn file(&self, grant_id: &GrantId, upload_id: &str) -> Upload {
        let now = Instant::now();
        let entries = self.entries();
        match entries
            .values()
            .find(|e| &e.grant_id == grant_id && e.upload_id == upload_id && e.expires > now)
        {
            Some(Entry {
                file: Some(file), ..
            }) => Upload::Ready(file.clone()),
            Some(entry) => Upload::Waiting {
                expires_at: expires_at(entry.expires, now),
            },
            None => Upload::Gone,
        }
    }

    /// The file was sent: its link and bytes are gone.
    pub fn sent(&self, grant_id: &GrantId, upload_id: &str) {
        self.entries()
            .retain(|_, e| !(&e.grant_id == grant_id && e.upload_id == upload_id));
    }

    /// Drop every link and file of a Grant. Returns how many.
    pub fn revoke_grant(&self, grant_id: &GrantId) -> usize {
        let mut entries = self.entries();
        let before = entries.len();
        entries.retain(|_, e| &e.grant_id != grant_id);
        before - entries.len()
    }

    /// Drop expired links and their files. Returns how many.
    pub fn sweep(&self) -> usize {
        let now = Instant::now();
        let mut entries = self.entries();
        let before = entries.len();
        entries.retain(|_, e| e.expires > now);
        before - entries.len()
    }

    pub fn len(&self) -> usize {
        self.entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn random(bytes: usize) -> String {
    let mut secret = vec![0u8; bytes];
    getrandom::fill(&mut secret).expect("OS randomness");
    URL_SAFE_NO_PAD.encode(secret)
}

fn hash(link: &str) -> [u8; 32] {
    Sha256::digest(link.as_bytes()).into()
}

fn expires_at(expires: Instant, now: Instant) -> String {
    crate::links::expires_at(SystemTime::now() + expires.saturating_duration_since(now))
}

/// A safe file name: no path, no control characters, at most
/// [`MAX_NAME_CHARS`]; `file` when nothing is left.
pub fn safe_name(name: Option<&str>) -> String {
    let base = name
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() || clean == "." || clean == ".." {
        "file".into()
    } else {
        clean.to_string()
    }
}

/// `GET` and `POST /upload/{link}`, rate-limited per client IP.
pub fn router(auth: Arc<AuthState>) -> Router {
    Router::new()
        .route(
            "/upload/{link}",
            get(show)
                .post(upload)
                .route_layer(middleware::from_fn_with_state(
                    (auth.clone(), Endpoint::Upload),
                    rate_limit::limit,
                )),
        )
        // The file and the multipart framing around it.
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES + 64 * 1024))
        .with_state(auth)
}

async fn show(State(auth): State<Arc<AuthState>>, Path(link): Path<String>) -> Response {
    let Some(view) = auth.links.uploads.view(&link) else {
        return bare(StatusCode::NOT_FOUND);
    };
    if let Some(status) = live(&auth, &view.grant_id).await {
        return bare(status);
    }
    match &view.uploaded {
        Some((name, size)) => done(StatusCode::OK, name, *size),
        None => form(StatusCode::OK, &link, &view.expires_at, None),
    }
}

async fn upload(
    State(auth): State<Arc<AuthState>>,
    Path(link): Path<String>,
    multipart: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Response {
    let Some(view) = auth.links.uploads.view(&link) else {
        return bare(StatusCode::NOT_FOUND);
    };
    if let Some(status) = live(&auth, &view.grant_id).await {
        return bare(status);
    }
    let retry = |status, message: &str| form(status, &link, &view.expires_at, Some(message));
    let uploads = &auth.links.uploads;
    let grant_id = match uploads.receive(&link) {
        Ok(grant_id) => grant_id,
        Err(NotReceiving::Gone) => return bare(StatusCode::NOT_FOUND),
        Err(NotReceiving::Used) => {
            let (name, size) = view.uploaded.unwrap_or_default();
            return done(StatusCode::CONFLICT, &name, size);
        }
        Err(NotReceiving::Busy) => {
            return retry(
                StatusCode::CONFLICT,
                "A file is arriving through this link right now, in another tab. Wait for it, then reload this page.",
            );
        }
        Err(NotReceiving::Full) => {
            return retry(
                StatusCode::SERVICE_UNAVAILABLE,
                "The server holds as many files as it can right now. Nothing was kept; try again in a few minutes.",
            );
        }
    };
    // A client gone mid-upload drops this future: the guard frees the link.
    let mut receiving = Receiving {
        uploads,
        link: &link,
        kept: false,
    };
    match read_file(multipart).await {
        Ok(file) => {
            let (name, size) = (file.name.clone(), file.size());
            receiving.kept = true;
            if uploads.received(&link, file) {
                done(StatusCode::OK, &name, size)
            } else {
                bare(StatusCode::NOT_FOUND)
            }
        }
        Err((status, message)) => {
            tracing::info!(grant_id = %grant_id, status = status.as_u16(), "upload refused");
            retry(status, message)
        }
    }
}

/// A file arriving through a link: unless it was kept, the link takes a
/// file again once this is dropped, however the request ended.
struct Receiving<'a> {
    uploads: &'a Uploads,
    link: &'a str,
    kept: bool,
}

impl Drop for Receiving<'_> {
    fn drop(&mut self) {
        if !self.kept {
            self.uploads.abandoned(self.link);
        }
    }
}

/// The file of the field `file`, within [`MAX_UPLOAD_BYTES`].
async fn read_file(
    multipart: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Result<FileBytes, (StatusCode, &'static str)> {
    const BAD: (StatusCode, &str) = (
        StatusCode::BAD_REQUEST,
        "No file arrived. Pick a file and press Upload (or send it as the form field `file`).",
    );
    const TOO_BIG: (StatusCode, &str) = (
        StatusCode::PAYLOAD_TOO_LARGE,
        "This file is larger than 10 MB, the most this server sends. Nothing was kept.",
    );
    let mut multipart = multipart.map_err(|_| BAD)?;
    loop {
        let Some(mut field) = multipart.next_field().await.map_err(|e| {
            if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                TOO_BIG
            } else {
                BAD
            }
        })?
        else {
            return Err(BAD);
        };
        if field.name() != Some("file") {
            continue;
        }
        let name = safe_name(field.file_name());
        let declared = field.content_type().map(str::to_string);
        let mut bytes = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(|e| {
            if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                TOO_BIG
            } else {
                BAD
            }
        })? {
            if bytes.len() + chunk.len() > MAX_UPLOAD_BYTES {
                return Err(TOO_BIG);
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "The file is empty. Nothing was kept; pick another one.",
            ));
        }
        let mime_type = sniff(&bytes)
            .map(str::to_string)
            .or(declared.filter(|m| m.len() <= 100 && m.contains('/') && m.is_ascii()))
            .unwrap_or_else(|| "application/octet-stream".into());
        return Ok(FileBytes {
            name,
            mime_type,
            bytes: Arc::new(bytes),
        });
    }
}

/// The Grant still exists; a gone one ends its links. `Some`: answer that
/// status, bare, and nothing else.
async fn live(auth: &AuthState, grant_id: &GrantId) -> Option<StatusCode> {
    match auth.vault.grant_exists(grant_id).await {
        Ok(true) => None,
        Ok(false) => {
            auth.links.revoke_grant(grant_id);
            Some(StatusCode::NOT_FOUND)
        }
        Err(err) => {
            tracing::error!(error = %err, "checking an upload link's grant failed");
            Some(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

fn form(status: StatusCode, link: &str, expires_at: &str, error: Option<&str>) -> Response {
    let error = error
        .map(|e| format!(r#"<div class="error" role="alert">{}</div>"#, esc(e)))
        .unwrap_or_default();
    page(
        status,
        "Upload a file",
        &format!(
            r#"<h1>Upload a file</h1>
<p>Pick the file the agent asked for. The agent then sends it, as you, where you asked it to.</p>
{error}<form method="post" action="/upload/{link}" enctype="multipart/form-data">
  <label for="file">File, at most 10 MB</label>
  <input id="file" name="file" type="file" required>
  <p class="muted">It is kept in the server's memory only, for this connection, until it is sent or this link ends at {expires}; never on disk, never logged. This link takes one file.</p>
  <div class="row">
    <button type="submit" class="primary">Upload</button>
  </div>
</form>"#,
            link = esc(link),
            expires = esc(expires_at),
        ),
    )
}

fn done(status: StatusCode, name: &str, size: usize) -> Response {
    page(
        status,
        "File uploaded",
        &format!(
            "<h1>File uploaded</h1><p>{} ({size} bytes) is ready. Go back to your chat with the \
             agent: it can show you what it would send, then send it.</p>\
             <p class=\"muted\">This link takes no other file.</p>",
            esc(name)
        ),
    )
}

/// A status with no detail, never cached.
fn bare(status: StatusCode) -> Response {
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(id: &str) -> GrantId {
        GrantId::from(id.to_string())
    }

    fn secret(link: &UploadLink) -> &str {
        link.url.rsplit('/').next().unwrap()
    }

    fn file(bytes: usize) -> FileBytes {
        FileBytes {
            name: "a.txt".into(),
            mime_type: "text/plain".into(),
            bytes: Arc::new(vec![7; bytes]),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_takes_one_file_for_its_grant_for_fifteen_minutes() {
        let uploads = Uploads::new("https://tg.example.com/");
        let link = uploads.issue(&grant("g")).unwrap();
        assert!(link.url.starts_with("https://tg.example.com/upload/"));
        assert!(link.upload_id.starts_with("up_"));
        assert!(!link.url.contains(&link.upload_id));
        assert!(matches!(
            uploads.file(&grant("g"), &link.upload_id),
            Upload::Waiting { .. }
        ));

        assert_eq!(uploads.receive(secret(&link)), Ok(grant("g")));
        assert_eq!(uploads.receive(secret(&link)), Err(NotReceiving::Busy));
        uploads.abandoned(secret(&link));
        uploads.receive(secret(&link)).unwrap();
        assert!(uploads.received(secret(&link), file(5)));
        assert_eq!(uploads.receive(secret(&link)), Err(NotReceiving::Used));
        assert_eq!(
            uploads.view(secret(&link)).unwrap().uploaded,
            Some(("a.txt".into(), 5))
        );
        assert_eq!(
            uploads.file(&grant("g"), &link.upload_id),
            Upload::Ready(file(5))
        );
        assert_eq!(
            uploads.file(&grant("other"), &link.upload_id),
            Upload::Gone,
            "only its own Grant names it"
        );
        uploads.sent(&grant("g"), &link.upload_id);
        assert_eq!(uploads.file(&grant("g"), &link.upload_id), Upload::Gone);
        assert!(uploads.view(secret(&link)).is_none());

        let late = uploads.issue(&grant("g")).unwrap();
        tokio::time::advance(UPLOAD_LINK_TTL).await;
        assert_eq!(uploads.file(&grant("g"), &late.upload_id), Upload::Gone);
        assert_eq!(uploads.receive(secret(&late)), Err(NotReceiving::Gone));
        assert_eq!(uploads.sweep(), 0, "receive dropped it already");
    }

    #[test]
    fn three_links_per_grant_and_revoking_drops_them_with_their_files() {
        let uploads = Uploads::new("http://x");
        let first = uploads.issue(&grant("g")).unwrap();
        uploads.issue(&grant("g")).unwrap();
        uploads.issue(&grant("g")).unwrap();
        assert!(uploads.issue(&grant("g")).is_err());
        uploads.issue(&grant("h")).unwrap();
        uploads.receive(secret(&first)).unwrap();
        uploads.received(secret(&first), file(3));
        assert_eq!(uploads.revoke_grant(&grant("g")), 3);
        assert_eq!(uploads.file(&grant("g"), &first.upload_id), Upload::Gone);
        assert_eq!(uploads.len(), 1);
    }

    #[test]
    fn the_server_holds_no_more_files_than_its_memory_allows() {
        let uploads = Uploads::new("http://x");
        let mut arriving = 0;
        let mut refused = None;
        for i in 0..40 {
            let link = uploads.issue(&grant(&format!("g{i}"))).unwrap();
            match uploads.receive(secret(&link)) {
                Ok(_) => arriving += 1,
                Err(e) => {
                    refused = Some(e);
                    break;
                }
            }
        }
        assert_eq!(arriving, MAX_PENDING_BYTES / MAX_UPLOAD_BYTES);
        assert_eq!(refused, Some(NotReceiving::Full));
    }

    #[test]
    fn a_dropped_upload_frees_its_link() {
        let uploads = Uploads::new("http://x");
        let link = uploads.issue(&grant("g")).unwrap();
        uploads.receive(secret(&link)).unwrap();
        drop(Receiving {
            uploads: &uploads,
            link: secret(&link),
            kept: false,
        });
        assert_eq!(uploads.receive(secret(&link)), Ok(grant("g")));
    }

    #[test]
    fn names_lose_their_path_and_control_characters() {
        assert_eq!(safe_name(Some("C:\\Users\\me\\photo.jpg")), "photo.jpg");
        assert_eq!(safe_name(Some("../../etc/passwd")), "passwd");
        assert_eq!(safe_name(Some("a\u{7}b\n.txt")), "ab.txt");
        assert_eq!(safe_name(Some("..")), "file");
        assert_eq!(safe_name(None), "file");
        assert_eq!(safe_name(Some(&"x".repeat(300))).chars().count(), 100);
    }
}
