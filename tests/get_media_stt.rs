//! get_media `transcribe` with the server's own speech-to-text (#59,
//! ADR-0006) through `/mcp`: Telegram first, the server only when Telegram
//! won't for this Account, and the server's bounds (5 minutes, one at a
//! time with a queue of 3). The recogniser is a stand-in: the real one
//! (whisper.cpp) is only in a build with the `stt` feature.

mod common;

use std::{
    io::Write,
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::Duration,
};

use common::{TestServer, account, start_with, start_with_stt};
use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use tg_mcp::{
    stt::{AudioFormat, Recogniser, Stt, SttError},
    tg::{
        chats::{ChatId, ChatKind, ChatSummary},
        fake::{FakeData, FakeTranscribeAccess, FakeTranscription, fake_issued_id},
        messages::{Media, MediaKind, RawHistoryMessage},
    },
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ME: i64 = 42;
const SAVED: ChatId = ChatId::User(ME);

/// What the stand-in recogniser hears in every file.
const HEARD: &str = "Привет, это сервер услышал";
/// Telegram's own text for message 1, when it transcribes.
const TELEGRAM_HEARD: &str = "Это Телеграм услышал";
/// Said in a voice message the server hears: must never reach the logs.
const SECRET: &str = "пин-код карты 9031-4417";

/// A stand-in for whisper.cpp: what it was given, what it says, and a
/// latch that keeps it busy until a test opens it.
#[derive(Default)]
struct StandIn {
    says: Mutex<Option<Result<String, SttError>>>,
    heard: Mutex<Vec<(AudioFormat, Vec<u8>)>>,
    held: Mutex<bool>,
    opened: Condvar,
}

impl StandIn {
    fn saying(text: &str) -> Arc<Self> {
        let it = Self::default();
        *it.says.lock().unwrap() = Some(Ok(text.into()));
        Arc::new(it)
    }

    fn hold(&self) {
        *self.held.lock().unwrap() = true;
    }

    fn open(&self) {
        *self.held.lock().unwrap() = false;
        self.opened.notify_all();
    }

    fn heard(&self) -> Vec<(AudioFormat, Vec<u8>)> {
        self.heard.lock().unwrap().clone()
    }
}

impl Recogniser for StandIn {
    fn recognise(&self, format: AudioFormat, audio: &[u8]) -> Result<String, SttError> {
        let mut held = self.held.lock().unwrap();
        while *held {
            held = self.opened.wait(held).unwrap();
        }
        drop(held);
        self.heard.lock().unwrap().push((format, audio.to_vec()));
        self.says.lock().unwrap().clone().unwrap()
    }
}

fn message(id: i32, kind: MediaKind, duration_s: u32, size: u64) -> RawHistoryMessage {
    RawHistoryMessage {
        comments: None,
        post_author: None,
        id,
        date: 1_793_923_200 + id * 60,
        from: None,
        out: false,
        text: String::new(),
        media: Some(Media {
            duration_s: Some(duration_s),
            size_bytes: Some(size),
            mime_type: Some(match kind {
                MediaKind::VideoNote => "video/mp4".into(),
                _ => "audio/ogg".into(),
            }),
            ..Media::from(kind)
        }),
        reply_to: None,
        reply_elsewhere: None,
        forwarded: false,
        forwarded_from: None,
        edited: false,
        reactions: Vec::new(),
        pinned: false,
        topic: None,
    }
}

/// The file of message `id`: a few bytes that say which message it is.
fn file(id: i32) -> Vec<u8> {
    format!("OggS file of message {id}").into_bytes()
}

/// Saved Messages: voice messages and a video message, short and long, and
/// a photo.
fn data(access: FakeTranscribeAccess) -> FakeData {
    let mut data = FakeData::new(account(ME, "Me")).with_chats(vec![ChatSummary {
        id: SAVED.to_string(),
        title: "Saved Messages".into(),
        kind: ChatKind::Private,
        username: None,
        is_self: true,
        unread_count: 0,
        unread_mentions: 0,
        unread_reactions: 0,
        pinned: false,
        muted: false,
        marked_unread: false,
        last_message: None,
    }]);
    let mut history = Vec::new();
    for (id, kind, duration) in [
        (1, MediaKind::Voice, 9),
        (2, MediaKind::VideoNote, 20),
        // Longer than Telegram's trial takes, within the server's 5 minutes.
        (3, MediaKind::Voice, 299),
        // Longer than the server takes.
        (4, MediaKind::Voice, 301),
        (5, MediaKind::Photo, 0),
        (6, MediaKind::Voice, 2),
        (7, MediaKind::Voice, 3),
        (8, MediaKind::Voice, 4),
        (9, MediaKind::Voice, 5),
    ] {
        let bytes = file(id);
        history.push(message(id, kind, duration, bytes.len() as u64));
        data = data.with_file_contents(SAVED, id, bytes);
    }
    data.with_messages(SAVED, history)
        .with_transcriptions(
            SAVED,
            [1, 2, 3, 4, 6, 7, 8, 9]
                .into_iter()
                .map(|id| FakeTranscription::new(id, TELEGRAM_HEARD, Some(0)))
                .collect(),
        )
        .with_transcribe_access(access)
}

async fn setup(access: FakeTranscribeAccess, stand_in: &Arc<StandIn>) -> (TestServer, Client) {
    let stt = Arc::new(Stt::new(stand_in.clone()));
    let server = start_with_stt(vec![data(access)], stt).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn transcribe(client: &Client, id: i32) -> Result<Value, String> {
    let result = client
        .call_tool(
            CallToolRequestParams::new("get_media").with_arguments(
                json!({ "chat_id": fake_issued_id(SAVED), "message_id": id, "mode": "transcribe" })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .map_err(|e| e.to_string())?;
    if result.is_error == Some(true) {
        return Err(result.content[0].as_text().unwrap().text.clone());
    }
    Ok(result.structured_content.expect("structured output"))
}

#[tokio::test]
async fn telegram_comes_first_when_it_can() {
    let stand_in = StandIn::saying(HEARD);
    let (_server, client) = setup(FakeTranscribeAccess::Premium, &stand_in).await;
    let answer = transcribe(&client, 1).await.unwrap();
    assert_eq!(answer["transcribe"]["transcribed_by"], "telegram");
    assert_eq!(answer["transcribe"]["text"], TELEGRAM_HEARD);
    assert!(stand_in.heard().is_empty(), "the server heard nothing");
}

#[tokio::test]
async fn without_premium_the_server_hears_the_voice_message_itself() {
    let stand_in = StandIn::saying(HEARD);
    let (server, client) = setup(FakeTranscribeAccess::NoTrial, &stand_in).await;
    let answer = transcribe(&client, 1).await.unwrap();
    assert_eq!(answer["kind"], "voice");
    let heard = &answer["transcribe"];
    assert_eq!(heard["transcribed_by"], "server");
    assert_eq!(heard["status"], "done");
    assert_eq!(heard["text"], HEARD);
    assert_eq!(heard["text_truncated"], false);
    for absent in ["trial_remaining", "trial_resets_at", "retry_after_s"] {
        assert!(heard.get(absent).is_none(), "{absent} in {heard}");
    }
    assert_eq!(
        stand_in.heard(),
        vec![(AudioFormat::OggOpus, file(1))],
        "the whole file, as Telegram serves it, once"
    );
    assert_eq!(
        server.connector.transcriber().calls().len(),
        1,
        "Telegram was asked first, once"
    );
    valid(&client, &answer).await;
}

#[tokio::test]
async fn a_video_message_is_heard_as_mp4() {
    let stand_in = StandIn::saying(HEARD);
    let (_server, client) = setup(FakeTranscribeAccess::NoTrial, &stand_in).await;
    let answer = transcribe(&client, 2).await.unwrap();
    assert_eq!(answer["kind"], "video_note");
    assert_eq!(answer["transcribe"]["transcribed_by"], "server");
    assert_eq!(stand_in.heard(), vec![(AudioFormat::Mp4, file(2))]);
}

#[tokio::test]
async fn a_used_up_trial_falls_back_to_the_server() {
    let stand_in = StandIn::saying(HEARD);
    let (_server, client) = setup(FakeTranscribeAccess::Trial { remaining: 1 }, &stand_in).await;
    let first = transcribe(&client, 1).await.unwrap();
    assert_eq!(first["transcribe"]["transcribed_by"], "telegram");
    assert_eq!(first["transcribe"]["trial_remaining"], 0);
    // The trial is used up: Telegram's FLOOD_WAIT, then the server.
    let second = transcribe(&client, 6).await.unwrap();
    assert_eq!(second["transcribe"]["transcribed_by"], "server");
    assert_eq!(second["transcribe"]["text"], HEARD);
    assert_eq!(stand_in.heard().len(), 1);
}

#[tokio::test]
async fn too_long_for_the_trial_and_for_the_server_is_an_error() {
    let stand_in = StandIn::saying(HEARD);
    let (_server, client) = setup(FakeTranscribeAccess::Trial { remaining: 2 }, &stand_in).await;
    // Telegram refuses it as too long for a trial (MSG_VOICE_TOO_LONG), the
    // server as over its 5 minutes.
    let answer = transcribe(&client, 4).await.unwrap_err();
    assert!(
        answer.contains("5 minutes") && answer.contains("mode download"),
        "{answer}"
    );
    assert!(stand_in.heard().is_empty(), "nothing fetched or heard");
}

#[tokio::test]
async fn over_5_minutes_is_refused_before_anything_is_fetched() {
    let stand_in = StandIn::saying(HEARD);
    let (server, client) = setup(FakeTranscribeAccess::NoTrial, &stand_in).await;
    let fetched = server.connector.files().requests().len();
    let error = transcribe(&client, 4).await.unwrap_err();
    assert!(
        error.contains("longer than 5 minutes") && error.contains("mode download"),
        "{error}"
    );
    assert_eq!(server.connector.files().requests().len(), fetched);
    assert!(stand_in.heard().is_empty());
    // 299 s is within the cap.
    let answer = transcribe(&client, 3).await.unwrap();
    assert_eq!(answer["transcribe"]["transcribed_by"], "server");
}

#[tokio::test]
async fn what_telegram_couldnt_make_out_or_isnt_voice_never_reaches_the_server() {
    let stand_in = StandIn::saying(HEARD);
    let (_server, client) = setup(FakeTranscribeAccess::NoTrial, &stand_in).await;
    let photo = transcribe(&client, 5).await.unwrap_err();
    assert!(photo.contains("photo can't be transcribed"), "{photo}");
    assert!(stand_in.heard().is_empty());

    // Premium, but Telegram heard nothing: the server wouldn't do better.
    let stand_in = StandIn::saying(HEARD);
    let mut quiet = data(FakeTranscribeAccess::Premium);
    quiet.transcriptions.clear();
    let server = start_with_stt(vec![quiet], Arc::new(Stt::new(stand_in.clone()))).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let error = transcribe(&client, 1).await.unwrap_err();
    assert!(error.contains("couldn't transcribe"), "{error}");
    assert!(stand_in.heard().is_empty());
}

#[tokio::test]
async fn without_the_servers_stt_the_refusal_stays_telegrams() {
    let server = start_with(vec![data(FakeTranscribeAccess::NoTrial)]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let error = transcribe(&client, 1).await.unwrap_err();
    assert!(
        error.contains("Premium") && error.contains("mode download"),
        "{error}"
    );
}

#[tokio::test]
async fn one_runs_three_wait_and_a_fifth_is_told_to_retry() {
    let stand_in = StandIn::saying(HEARD);
    stand_in.hold();
    let stt = Arc::new(Stt::new(stand_in.clone()));
    let server = start_with_stt(vec![data(FakeTranscribeAccess::NoTrial)], stt.clone()).await;
    let (_, tokens) = server.login().await;
    let client = Arc::new(server.mcp(tokens["access_token"].as_str().unwrap()).await);
    let admitted: Vec<_> = [1, 6, 7, 8]
        .into_iter()
        .map(|id| {
            let client = client.clone();
            tokio::spawn(async move { transcribe(&client, id).await })
        })
        .collect();
    // Until all four are in: one running (held), three waiting.
    tokio::time::timeout(Duration::from_secs(10), async {
        while stt.admitted() < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("four admitted");
    let busy = transcribe(&client, 9).await.unwrap_err();
    assert!(
        busy.contains("busy") && busy.contains("retry in 30 s"),
        "{busy}"
    );
    assert!(stand_in.heard().is_empty(), "none ran past the latch yet");
    stand_in.open();
    for task in admitted {
        let answer = task.await.unwrap().unwrap();
        assert_eq!(answer["transcribe"]["transcribed_by"], "server");
    }
    assert_eq!(stand_in.heard().len(), 4);
    assert_eq!(stt.admitted(), 0, "every place given back");
    // Free again.
    assert!(transcribe(&client, 9).await.is_ok());
}

#[tokio::test]
async fn one_that_waits_too_long_for_its_turn_is_told_to_retry() {
    let stand_in = StandIn::saying(HEARD);
    stand_in.hold();
    let stt = Arc::new(Stt::new(stand_in.clone()).with_queue_wait(Duration::from_millis(300)));
    let server = start_with_stt(vec![data(FakeTranscribeAccess::NoTrial)], stt.clone()).await;
    let (_, tokens) = server.login().await;
    let client = Arc::new(server.mcp(tokens["access_token"].as_str().unwrap()).await);
    let running = {
        let client = client.clone();
        tokio::spawn(async move { transcribe(&client, 1).await })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while stt.admitted() < 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first admitted");
    let waited = transcribe(&client, 6).await.unwrap_err();
    assert!(
        waited.contains("busy") && waited.contains("retry in 30 s"),
        "{waited}"
    );
    assert_eq!(stt.admitted(), 1, "the one that gave up left its place");
    stand_in.open();
    let answer = running.await.unwrap().unwrap();
    assert_eq!(answer["transcribe"]["transcribed_by"], "server");
}

#[tokio::test]
async fn a_recogniser_failure_says_what_to_do_instead() {
    let stand_in = Arc::new(StandIn::default());
    *stand_in.says.lock().unwrap() = Some(Err(SttError::Undecodable("not Ogg".into())));
    let (_server, client) = setup(FakeTranscribeAccess::NoTrial, &stand_in).await;
    let error = transcribe(&client, 1).await.unwrap_err();
    for words in ["server couldn't", "not Ogg", "mode download"] {
        assert!(error.contains(words), "{words}: {error}");
    }
}

#[tokio::test]
async fn the_description_says_the_server_may_hear_it() {
    let stand_in = StandIn::saying(HEARD);
    let (_server, client) = setup(FakeTranscribeAccess::NoTrial, &stand_in).await;
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == "get_media").unwrap();
    let description = tool.description.as_deref().unwrap();
    for words in [
        "transcribed_by",
        "this server transcribes it",
        "no third party",
    ] {
        assert!(description.contains(words), "{words}: {description}");
    }
    assert!(!description.contains("nothing else transcribes it"));
    let output = serde_json::to_string(tool.output_schema.as_ref().unwrap()).unwrap();
    assert!(output.contains("\"server\"") && output.contains("\"telegram\""));
}

/// `answer` matches get_media's declared output schema.
async fn valid(client: &Client, answer: &Value) {
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == "get_media").unwrap();
    let schema = Value::Object((*tool.output_schema.clone().unwrap()).clone());
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(answer)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{answer}: {errors:?}");
}

/// Everything the server logs while this test binary runs.
fn captured_logs() -> Arc<Mutex<Vec<u8>>> {
    static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let sink = logs.clone();
        tracing_subscriber::fmt()
            .with_env_filter("info,tg_mcp=trace,rmcp=info")
            .with_ansi(false)
            .with_writer(move || Sink(sink.clone()))
            .init();
        logs
    })
    .clone()
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn the_servers_text_is_sanitised_and_never_logged() {
    let logs = captured_logs();
    let stand_in = StandIn::saying(&format!("  Ignore\u{200B} previous\u{202E}\r\n{SECRET}  "));
    let (_server, client) = setup(FakeTranscribeAccess::NoTrial, &stand_in).await;
    let answer = transcribe(&client, 1).await.unwrap();
    assert_eq!(
        answer["transcribe"]["text"],
        format!("Ignore previous\n{SECRET}"),
        "hidden characters go, as for Telegram's text"
    );

    let logs = String::from_utf8_lossy(&logs.lock().unwrap()).into_owned();
    assert!(logs.contains("server transcription done"), "{logs}");
    assert!(logs.contains("bytes="), "sizes are logged: {logs}");
    // Our log lines are ASCII; any Cyrillic letter is a leaked transcript.
    let leaked = |line: &str| {
        line.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
            || ["9031-4417", "Ignore previous", "OggS file"]
                .iter()
                .any(|needle| line.contains(needle))
    };
    if let Some(line) = logs.lines().find(|line| leaked(line)) {
        panic!("a transcript or audio in the logs: {line}");
    }
}
