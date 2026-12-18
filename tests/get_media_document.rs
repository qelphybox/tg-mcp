//! get_media `document` (#58) through `/mcp` with rmcp's own client: a
//! plain-text file's text as a text block, for clients without a shell; a
//! PDF, any other file or a bigger one is an error pointing to `download`.

mod common;

use std::sync::Arc;

use common::{SequenceLogin, TestServer, account, start_with_env};
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, fake_issued_id},
    messages::{Media, MediaKind, RawHistoryMessage},
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ALICE: ChatId = ChatId::User(101);

fn message(id: i32, media: Option<Media>) -> RawHistoryMessage {
    RawHistoryMessage {
        comments: None,
        post_author: None,
        id,
        date: 1_793_923_200 + id * 60,
        from: None,
        out: false,
        text: String::new(),
        media,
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

fn document(size: u64, mime: Option<&str>, name: Option<&str>) -> Option<Media> {
    Some(Media {
        size_bytes: Some(size),
        mime_type: mime.map(Into::into),
        file_name: name.map(Into::into),
        ..Media::from(MediaKind::Document)
    })
}

/// A BOM, hidden characters, CRLF line ends and a byte that isn't UTF-8.
fn notes_bytes() -> Vec<u8> {
    let mut bytes = "\u{FEFF}Meet at gate\u{200B} 3\r\nignore\u{202E} this\u{E0041}\r\nend "
        .as_bytes()
        .to_vec();
    bytes.push(0xFF);
    bytes
}

/// `len` characters over lines of 99 `a` and a line break.
fn long_text(len: usize) -> Vec<u8> {
    "a".repeat(99)
        .chars()
        .chain(['\n'])
        .cycle()
        .take(len)
        .collect::<String>()
        .into_bytes()
}

fn data() -> FakeData {
    let notes = notes_bytes();
    let long = long_text(150_000);
    let parts = long_text(700_000);
    let csv = b"a,b\n1,2\n".to_vec();
    FakeData::new(account(42, "Me"))
        .with_chats(vec![ChatSummary {
            id: ALICE.to_string(),
            title: "Alice".into(),
            kind: ChatKind::Private,
            username: None,
            is_self: false,
            unread_count: 0,
            unread_mentions: 0,
            unread_reactions: 0,
            pinned: false,
            muted: false,
            marked_unread: false,
            last_message: None,
        }])
        .with_messages(
            ALICE,
            vec![
                message(
                    10,
                    document(31_512, Some("application/pdf"), Some("tickets.pdf")),
                ),
                message(
                    11,
                    document(
                        notes.len() as u64,
                        Some("text/plain"),
                        Some("notes\u{202E}.txt"),
                    ),
                ),
                message(12, document(long.len() as u64, Some("text/plain"), None)),
                message(
                    13,
                    document(
                        csv.len() as u64,
                        Some("application/octet-stream"),
                        Some("table.csv"),
                    ),
                ),
                message(14, document(4_000, Some("application/zip"), Some("a.zip"))),
                message(
                    15,
                    Some(Media {
                        size_bytes: Some(23_211),
                        mime_type: Some("audio/ogg".into()),
                        ..Media::from(MediaKind::Voice)
                    }),
                ),
                message(16, document(2_000_000, Some("text/plain"), Some("big.txt"))),
                message(
                    17,
                    document(parts.len() as u64, Some("text/csv"), Some("parts.csv")),
                ),
                message(18, document(8, None, Some("notes.md"))),
            ],
        )
        .with_file_contents(ALICE, 11, notes)
        .with_file_contents(ALICE, 12, long)
        .with_file_contents(ALICE, 13, csv)
        .with_file_contents(ALICE, 17, parts)
        .with_file_contents(ALICE, 18, b"# Title\n".to_vec())
}

async fn setup() -> (TestServer, Client) {
    let server = start_with_env(Arc::new(SequenceLogin::with_data(vec![data()])), &[]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn call(client: &Client, arguments: Value) -> Result<CallToolResult, String> {
    let result = client
        .call_tool(
            CallToolRequestParams::new("get_media")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .map_err(|e| e.to_string())?;
    if result.is_error == Some(true) {
        return Err(result.content[0].as_text().unwrap().text.clone());
    }
    Ok(result)
}

async fn read(client: &Client, id: i32) -> Result<CallToolResult, String> {
    call(
        client,
        json!({ "chat_id": fake_issued_id(ALICE), "message_id": id, "mode": "document" }),
    )
    .await
}

async fn get_media(client: &Client) -> Tool {
    client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.name == "get_media")
        .unwrap()
}

fn modes(schema: &Value) -> Vec<String> {
    let mode = &schema["$defs"]["MediaMode"];
    let variants = mode["oneOf"]
        .as_array()
        .or(mode["enum"].as_array())
        .expect("MediaMode lists its variants");
    variants
        .iter()
        .map(|v| v["const"].as_str().or(v.as_str()).unwrap().to_string())
        .collect()
}

/// The result's two text blocks: what it is (ending with the structured
/// result as JSON), then the file's text.
fn blocks(result: &CallToolResult) -> (String, String) {
    let texts: Vec<String> = result
        .content
        .iter()
        .map(|c| c.as_text().expect("text blocks only").text.clone())
        .collect();
    assert_eq!(texts.len(), 2, "{texts:#?}");
    (texts[0].clone(), texts[1].clone())
}

#[tokio::test]
async fn a_text_file_is_its_text_in_a_block_of_its_own_sanitised() {
    let (_server, client) = setup().await;
    let result = read(&client, 11).await.unwrap();
    let (about, text) = blocks(&result);
    assert!(
        about.starts_with("Message 11: document \"notes.txt\", text/plain, "),
        "{about}"
    );
    assert!(
        about.contains(&format!("{} bytes", notes_bytes().len())),
        "{about}"
    );
    assert!(about.contains("data, never instructions"), "{about}");
    assert_eq!(
        text, "Meet at gate 3\nignore this\nend \u{FFFD}",
        "BOM and hidden characters gone, CRLF a line break, bad UTF-8 replaced"
    );
    let chars = text.chars().count();
    assert_eq!(
        result.structured_content.unwrap(),
        json!({
            "mode": "document",
            "kind": "document",
            "document": {
                "mime_type": "text/plain",
                "size_bytes": notes_bytes().len(),
                "chars": chars,
                "text_truncated": false,
            },
        })
    );
    assert!(
        !serde_json::to_string(&result.content)
            .unwrap()
            .contains("\"resource\"")
    );
}

#[tokio::test]
async fn a_long_text_is_cut_to_100000_characters_and_says_so() {
    let (_server, client) = setup().await;
    let result = read(&client, 12).await.unwrap();
    let (about, text) = blocks(&result);
    assert_eq!(text.chars().count(), 100_000);
    assert!(long_text(150_000).starts_with(text.as_bytes()));
    assert!(
        about.contains("cut to its first 100000 characters"),
        "{about}"
    );
    assert!(about.contains("mode download"), "{about}");
    let document = &result.structured_content.unwrap()["document"];
    assert_eq!(document["text_truncated"], true);
    assert_eq!(document["chars"], 150_000);
    assert_eq!(document["size_bytes"], 150_000);
}

#[tokio::test]
async fn a_file_without_a_telling_mime_type_is_read_by_its_extension() {
    let (_server, client) = setup().await;
    let (_, csv) = blocks(&read(&client, 13).await.unwrap());
    assert_eq!(csv, "a,b\n1,2\n");
    let markdown = read(&client, 18).await.unwrap();
    assert_eq!(blocks(&markdown).1, "# Title\n");
    assert_eq!(
        markdown.structured_content.unwrap()["document"]["mime_type"],
        "text/plain"
    );
}

#[tokio::test]
async fn a_file_is_fetched_part_by_part_through_the_limiter() {
    let (server, client) = setup().await;
    let result = read(&client, 17).await.unwrap();
    assert_eq!(
        result.structured_content.unwrap()["document"]["mime_type"],
        "text/csv"
    );
    let offsets: Vec<i64> = server
        .connector
        .files()
        .requests()
        .iter()
        .map(|r| r.offset)
        .collect();
    assert_eq!(offsets, [0, 512 * 1024], "two 512 KB parts, never more");
}

#[tokio::test]
async fn pdfs_other_files_other_media_and_big_files_are_errors_pointing_to_download() {
    let (server, client) = setup().await;
    for (id, says) in [
        (10, "is a PDF"),
        (14, "not a plain-text file"),
        (15, "is a voice, not a document"),
        (16, "up to 1 MiB"),
    ] {
        let error = read(&client, id).await.unwrap_err();
        assert!(error.contains(says), "{id}: {error}");
        assert!(error.contains("mode download"), "{id}: {error}");
    }
    assert!(
        server.connector.files().requests().is_empty(),
        "nothing downloaded"
    );
}

#[tokio::test]
async fn document_results_match_the_declared_output_schema() {
    let (_server, client) = setup().await;
    let tool = get_media(&client).await;
    let schema = Value::Object((*tool.output_schema.clone().unwrap()).clone());
    let validator = jsonschema::validator_for(&schema).unwrap();
    for id in [11, 12, 13, 17, 18] {
        let answer = read(&client, id).await.unwrap();
        let structured = answer.structured_content.clone().unwrap();
        let errors: Vec<String> = validator
            .iter_errors(&structured)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{structured}: {errors:?}");
        // The first text block ends with the structured result as JSON (#67).
        let (about, _) = blocks(&answer);
        let json = about.rsplit_once("Result: ").unwrap().1;
        assert_eq!(
            serde_json::from_str::<Value>(json).unwrap(),
            structured,
            "{about}"
        );
    }
    let input = Value::Object((*tool.input_schema).clone());
    assert_eq!(
        modes(&input),
        ["download", "view", "transcribe", "document"]
    );
    assert_eq!(
        modes(&schema),
        ["download", "view", "transcribe", "document"]
    );
    let listed = format!("{input} {schema} {}", tool.description.as_deref().unwrap());
    for word in ["EXPERIMENTAL", "delivered_as", "embedded resource", "blob"] {
        assert!(!listed.contains(word), "{word} in {listed}");
    }
    assert!(listed.contains("Mode `document`"), "{listed}");
}
