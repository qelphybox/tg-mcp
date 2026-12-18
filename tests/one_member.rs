//! `get_members` `user` (#169) through `/mcp` with rmcp's own client: one
//! member's role, rank, join date and who invited or promoted them, in a
//! supergroup and a basic group; someone who isn't a member says so.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, FakeMember, FakeMembers, fake_issued_id},
    members::{MemberDetail, Role},
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ME: i64 = 42;
const TEAM: ChatId = ChatId::Channel(300);
const FAMILY: ChatId = ChatId::Chat(404);
/// A basic group the account left.
const LEFT: ChatId = ChatId::Chat(405);
/// A broadcast channel the account only reads.
const NEWS: ChatId = ChatId::Channel(500);
const OLGA: i64 = 1;
const ANNA: i64 = 2;
const JOE: i64 = 5;
/// In no group.
const STRANGER: i64 = 77;
/// 2026-11-06T00:00:00Z
const DAY: i32 = 1_793_923_200;

fn chat(id: ChatId, title: &str, kind: ChatKind) -> ChatSummary {
    ChatSummary {
        unread_reactions: 0,
        unread_mentions: 0,
        id: id.to_string(),
        title: title.into(),
        kind,
        username: None,
        is_self: false,
        unread_count: 0,
        pinned: false,
        muted: false,
        marked_unread: false,
        last_message: None,
    }
}

fn member(id: i64, name: &str, role: Role, detail: MemberDetail) -> FakeMember {
    FakeMember {
        id,
        name: name.into(),
        username: None,
        bot: false,
        role,
        detail,
    }
}

async fn client() -> (common::TestServer, Client) {
    let data = FakeData::new(account(ME, "Me"))
        .with_chats(vec![
            chat(TEAM, "Team", ChatKind::Supergroup),
            chat(FAMILY, "Family", ChatKind::Group),
            chat(NEWS, "News", ChatKind::Channel),
            chat(LEFT, "Old group", ChatKind::Group),
            chat(ChatId::User(STRANGER), "Stranger", ChatKind::Private),
        ])
        .with_members(
            TEAM,
            FakeMembers {
                members: vec![
                    member(
                        OLGA,
                        "Olga",
                        Role::Creator,
                        MemberDetail {
                            rank: Some("Founder \u{200B}".into()),
                            ..MemberDetail::default()
                        },
                    ),
                    member(
                        ANNA,
                        "Anna",
                        Role::Admin,
                        MemberDetail {
                            rank: Some("x".repeat(300)),
                            joined: Some(DAY),
                            inviter: Some(OLGA),
                            promoted_by: Some(OLGA),
                        },
                    ),
                    member(
                        JOE,
                        "Joe",
                        Role::Member,
                        MemberDetail {
                            joined: Some(DAY + 60),
                            inviter: Some(ANNA),
                            ..MemberDetail::default()
                        },
                    ),
                    member(ME, "Me", Role::Member, MemberDetail::default()),
                ],
                ..FakeMembers::default()
            },
        )
        .with_members(
            FAMILY,
            FakeMembers {
                members: vec![
                    member(11, "Mom", Role::Creator, MemberDetail::default()),
                    member(
                        JOE,
                        "Joe",
                        Role::Member,
                        MemberDetail {
                            joined: Some(DAY),
                            inviter: Some(11),
                            ..MemberDetail::default()
                        },
                    ),
                ],
                ..FakeMembers::default()
            },
        )
        .with_members(
            LEFT,
            FakeMembers {
                forbidden: true,
                ..FakeMembers::default()
            },
        )
        .with_members(
            NEWS,
            FakeMembers {
                members: vec![member(21, "Editor", Role::Creator, MemberDetail::default())],
                admins_required: true,
                ..FakeMembers::default()
            },
        );
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn call(client: &Client, arguments: Value) -> Result<Value, rmcp::ServiceError> {
    client
        .call_tool(
            CallToolRequestParams::new("get_members")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .map(|r| r.structured_content.expect("structured output"))
}

fn invalid_params(result: Result<Value, rmcp::ServiceError>) -> String {
    match result {
        Err(rmcp::ServiceError::McpError(e)) if e.code == ErrorCode::INVALID_PARAMS => {
            e.message.to_string()
        }
        other => panic!("expected invalid_params, got {other:?}"),
    }
}

fn user(id: i64) -> String {
    fake_issued_id(ChatId::User(id))
}

async fn one(client: &Client, group: ChatId, id: i64) -> Value {
    call(
        client,
        json!({ "chat_id": fake_issued_id(group), "user": user(id) }),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn one_member_of_a_supergroup_with_role_rank_join_date_and_who_brought_them() {
    let (_server, client) = client().await;
    let page = one(&client, TEAM, ANNA).await;
    assert_eq!(
        page,
        json!({
            "members": [{
                "id": user(ANNA),
                "name": "Anna",
                "role": "admin",
                "rank": format!("{}…", "x".repeat(15)),
                "joined_at": "2026-11-06T00:00:00Z",
                "invited_by": user(OLGA),
                "promoted_by": user(OLGA),
            }],
        })
    );
    let joe = one(&client, TEAM, JOE).await;
    assert_eq!(joe["members"][0]["role"], "member");
    assert_eq!(joe["members"][0]["invited_by"], user(ANNA));
    assert_eq!(joe["members"][0].get("rank"), None);
    let olga = one(&client, TEAM, OLGA).await;
    assert_eq!(olga["members"][0]["role"], "creator");
    assert_eq!(
        olga["members"][0]["rank"], "Founder",
        "sanitised and trimmed"
    );
    assert_eq!(olga["members"][0].get("joined_at"), None);
}

#[tokio::test]
async fn one_member_of_a_basic_group() {
    let (_server, client) = client().await;
    let page = one(&client, FAMILY, JOE).await;
    assert_eq!(page["members"][0]["role"], "member");
    assert_eq!(page["members"][0]["joined_at"], "2026-11-06T00:00:00Z");
    assert_eq!(page["members"][0]["invited_by"], user(11));
}

#[tokio::test]
async fn someone_who_is_no_member_says_so() {
    let (_server, client) = client().await;
    for group in [TEAM, FAMILY] {
        let page = one(&client, group, STRANGER).await;
        assert_eq!(
            page,
            json!({ "members": [], "not_a_member": true }),
            "{group}"
        );
    }
}

#[tokio::test]
async fn user_takes_no_listing_parameters_and_only_a_user_id() {
    let (_server, client) = client().await;
    let team = fake_issued_id(TEAM);
    for (other, value) in [
        ("query", json!("a")),
        ("admins_only", json!(true)),
        ("limit", json!(5)),
        ("cursor", json!("x")),
    ] {
        let mut args = json!({ "chat_id": team, "user": user(JOE) });
        args[other] = value;
        let message = invalid_params(call(&client, args).await);
        assert!(
            message.contains("user") && message.contains(other),
            "{other}: {message}"
        );
    }
    let message = invalid_params(
        call(
            &client,
            json!({ "chat_id": team, "user": fake_issued_id(FAMILY) }),
        )
        .await,
    );
    assert!(message.contains("user:"), "{message}");
}

#[tokio::test]
async fn a_channel_that_shows_its_subscribers_only_to_admins_says_so() {
    let (_server, client) = client().await;
    let message = invalid_params(
        call(
            &client,
            json!({ "chat_id": fake_issued_id(NEWS), "user": user(21) }),
        )
        .await,
    );
    assert!(message.contains("only to its admins"), "{message}");
}

#[tokio::test]
async fn a_group_the_account_left_says_so_rather_than_not_a_member() {
    let (_server, client) = client().await;
    let message = invalid_params(
        call(
            &client,
            json!({ "chat_id": fake_issued_id(LEFT), "user": user(JOE) }),
        )
        .await,
    );
    assert!(message.contains("no longer in this group"), "{message}");
}
