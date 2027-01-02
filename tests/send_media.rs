//! Files (#212, #191) through the whole server: `upload_file` → the one-time
//! page (a browser's form, or `curl -F file=@…`) → `send_media` with
//! `dry_run`, then for real. The page takes one file of at most 10 MB, keeps
//! it in memory for its Grant only, never echoes it, and revoking the Grant
//! ends it.

mod common;

use common::{TestServer, account, start, start_with};
use reqwest::{StatusCode, header};
use rmcp::{
    RoleClient, model::CallToolRequestParams, model::ClientConfig, service::RunningService,
};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, fake_issued_id},
};

type Client = RunningService<RoleClient, ClientConfig>;

const BOUNDARY: &str = "----tgmcpboundary7MA4YWxk";

async fn write_grant(server: &TestServer) -> (String, Value, Client) {
    let (client_id, tokens) = server
        .login_scoped(Some("write"), &[("scope", "write"), ("decision", "allow")])
        .await;
    assert_eq!(tokens["scope"], "read write");
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (client_id, tokens, client)
}

async fn call(client: &Client, tool: &'static str, args: Value) -> Result<Value, String> {
    let result = client
        .call_tool(
            CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
        )
        .await;
    match result {
        Ok(r) if r.is_error != Some(true) => Ok(r.structured_content.unwrap_or(Value::Null)),
        Ok(r) => Err(format!("{:?}", r.content)),
        Err(e) => Err(e.to_string()),
    }
}

/// `multipart/form-data` with one file field, as a browser's form (and
/// `curl -F`) sends it.
fn multipart(field: &str, name: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

async fn put_file(
    server: &TestServer,
    url: &str,
    name: &str,
    bytes: &[u8],
) -> (StatusCode, String) {
    let res = server
        .http
        .post(url)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(multipart("file", name, bytes))
        .send()
        .await
        .unwrap();
    (res.status(), res.text().await.unwrap())
}

fn with_alice() -> FakeData {
    FakeData::new(account(42, "Me")).with_chats(vec![ChatSummary {
        id: ChatId::User(101).to_string(),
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
}

fn png() -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(b"the-picture-bytes");
    png
}

#[tokio::test]
async fn a_file_put_on_the_page_is_previewed_then_sent_and_gone() {
    let server = start_with(vec![with_alice()]).await;
    let (_, _, client) = write_grant(&server).await;
    let link = call(&client, "upload_file", json!({})).await.unwrap();
    let url = link["url"].as_str().unwrap();
    let id = link["upload_id"].as_str().unwrap();
    assert!(url.starts_with(&server.url("/upload/")), "{url}");

    let page = server.http.get(url).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        page.headers()[header::CACHE_CONTROL],
        "no-store",
        "never cached"
    );
    let html = page.text().await.unwrap();
    assert!(html.contains(r#"enctype="multipart/form-data""#), "{html}");
    assert!(html.contains(r#"name="file""#));

    // Nothing there yet.
    let early = call(
        &client,
        "send_media",
        json!({ "chat_id": fake_issued_id(ChatId::User(101)), "upload_id": id, "kind": "photo" }),
    )
    .await
    .unwrap_err();
    assert!(early.contains("nothing was uploaded"), "{early}");

    let (status, body) = put_file(&server, url, "../cat.png", &png()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("cat.png") && body.contains("25 bytes"),
        "{body}"
    );
    assert!(
        !body.contains("the-picture-bytes"),
        "the page echoes the file"
    );
    // One file per link.
    let (status, _) = put_file(&server, url, "other.png", &png()).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let chat = fake_issued_id(ChatId::User(101));
    let preview = call(
        &client,
        "send_media",
        json!({ "chat_id": chat, "upload_id": id, "kind": "photo", "caption": "hi", "dry_run": true }),
    )
    .await
    .unwrap();
    assert_eq!(preview["status"], "preview", "{preview}");
    assert_eq!(preview["file"]["name"], "cat.png");
    assert_eq!(preview["file"]["mime_type"], "image/png");
    let sent = call(
        &client,
        "send_media",
        json!({ "chat_id": chat, "upload_id": id, "kind": "photo", "caption": "hi" }),
    )
    .await
    .unwrap();
    assert_eq!(sent["status"], "sent", "{sent}");
    assert!(sent["message_id"].is_i64());
    // Sent: the link and the file are gone.
    let gone = server.http.get(url).send().await.unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_oversize_or_missing_file_is_refused_and_the_link_still_takes_one() {
    let server = start(vec![account(42, "Alice")]).await;
    let (_, _, client) = write_grant(&server).await;
    let link = call(&client, "upload_file", json!({})).await.unwrap();
    let url = link["url"].as_str().unwrap();

    let big = vec![b'x'; 10 * 1024 * 1024 + 1];
    let (status, body) = put_file(&server, url, "big.bin", &big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert!(body.contains("larger than 10 MB"), "{body}");
    let (status, _) = put_file(&server, url, "empty.txt", b"").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let res = server
        .http
        .post(url)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(multipart("other", "a.txt", b"hi"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST, "no field `file`");

    let (status, _) = put_file(&server, url, "notes.txt", b"hello").await;
    assert_eq!(status, StatusCode::OK);
    let unknown = server
        .http
        .get(server.url("/upload/nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn revoking_the_grant_ends_its_links_and_files() {
    let server = start(vec![account(42, "Alice")]).await;
    let (client_id, tokens, client) = write_grant(&server).await;
    let link = call(&client, "upload_file", json!({})).await.unwrap();
    let url = link["url"].as_str().unwrap();
    put_file(&server, url, "notes.txt", b"hello").await;
    let res = server
        .post_form(
            "/revoke",
            &[
                ("token", tokens["refresh_token"].as_str().unwrap()),
                ("client_id", &client_id),
            ],
            None,
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let gone = server.http.get(url).send().await.unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}
