//! `one-member` (#169): get_members `user` answers for one member, the Peer
//! in G (a basic group) and in the forum (a supergroup): their role and when
//! they joined; someone who isn't a member says so.

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use crate::{
    fixtures::{Fixtures, PUBLIC_BOT},
    run::{McpSession, Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "one-member",
    title: "get_members `user`: one member's role and join date, or not a member",
    run: |run| Box::pin(one_member(run)),
};

async fn one_member(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let peer = fixtures.a.clone();
    let me = format!("user:{}", run.world.test_account);

    for (name, chat) in [("G", &fixtures.g), ("the forum", &fixtures.forum)] {
        let page = one(&session, chat, &peer).await?;
        let member = &page["members"][0];
        ensure!(
            page["members"].as_array().map(Vec::len) == Some(1)
                && member["id"] == json!(peer)
                && member["role"] == "member"
                && member["joined_at"]
                    .as_str()
                    .is_some_and(|d| d.ends_with('Z'))
                && page.get("not_a_member").is_none(),
            "the Peer in {name}: {page}"
        );
        // When Telegram says the Peer joined, through the Driver.
        if let Some(date) = run
            .world
            .driver
            .joined(chat, run.world.peer_account)
            .await?
        {
            let want = tg_mcp::tg::chats::rfc3339(i32::try_from(date)?);
            ensure!(
                member["joined_at"] == json!(want),
                "the Peer in {name} joined {want}, get_members says {}",
                member["joined_at"]
            );
        }
        // Only a basic group names who added a member; the Test account did.
        if chat == &fixtures.g {
            ensure!(
                member["invited_by"]
                    .as_str()
                    .is_some_and(|by| by == me || by.starts_with(&format!("{me}~"))),
                "the Peer in G was added by {}, not the Test account",
                member["invited_by"]
            );
        }
        run.passed(format!(
            "the Peer in {name}: one member, role member, joined {} as Telegram holds it{}",
            member["joined_at"].as_str().unwrap_or_default(),
            if chat == &fixtures.g {
                ", added by the Test account"
            } else {
                ""
            }
        ));
    }

    let me_in_g = one(&session, &fixtures.g, &fixtures.saved).await?;
    ensure!(
        me_in_g["members"][0]["role"] == "creator" && me_in_g["members"][0]["is_self"] == true,
        "the Test account in G: {me_in_g}"
    );
    run.passed("the Test account in G: creator, is_self");

    let stranger = run.world.driver.public_bot(PUBLIC_BOT).await?.chat_id;
    for (name, chat) in [("G", &fixtures.g), ("the forum", &fixtures.forum)] {
        let page = one(&session, chat, &stranger).await?;
        ensure!(
            page == json!({ "members": [], "not_a_member": true }),
            "@{PUBLIC_BOT} in {name}: {page}"
        );
    }
    run.passed(format!(
        "@{PUBLIC_BOT}, in neither: not_a_member, no empty page passed off as an answer"
    ));
    Ok(())
}

async fn one(session: &McpSession, chat: &str, user: &str) -> Result<Value> {
    session
        .call("get_members", json!({ "chat_id": chat, "user": user }))
        .await
}
