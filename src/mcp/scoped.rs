//! Which Scope each tool needs (ADR-0012). A tool's Scope is the router it is
//! declared in: [`super::TgMcp::scoped_tools`] puts each router under one
//! Scope, so a new tool gets its Scope from the block it is written in and is
//! never listed or called without it. Scopes are flags: a tool is listed and
//! callable for exactly the sets that contain its Scope (`write` contains
//! `draft` and `bots`), so each set of flags sees its own router's worth.
//! It also holds every tool to the parameters its input schema lists
//! ([`super::arguments`]).

use std::collections::HashMap;

use rmcp::{
    ErrorData,
    handler::server::router::tool::ToolRouter,
    model::{JsonObject, Tool},
};

use super::arguments;
use crate::scope::{Scope, Scopes};

/// Every tool, with the Scope a Grant needs to see it in `tools/list` and to call it.
pub struct ScopedTools<S> {
    router: ToolRouter<S>,
    required: HashMap<String, Scope>,
}

impl<S: Send + Sync + 'static> ScopedTools<S> {
    pub fn new() -> Self {
        Self {
            router: ToolRouter::new(),
            required: HashMap::new(),
        }
    }

    /// Add every tool of `router` under `scope`, each input schema closed to
    /// other parameters ([`arguments::forbid_others`]). Panics on a tool name
    /// that is already there: one tool, one Scope.
    pub fn with(mut self, scope: Scope, mut router: ToolRouter<S>) -> Self {
        for route in router.map.values_mut() {
            arguments::forbid_others(&mut route.attr);
        }
        for tool in router.list_all() {
            let name = tool.name.to_string();
            assert!(
                self.required.insert(name.clone(), scope).is_none(),
                "tool {name} is declared under two Scopes"
            );
        }
        self.router.merge(router);
        self
    }

    /// The tools a Grant with `scopes` may use, sorted by name.
    pub fn listed(&self, scopes: Scopes) -> Vec<Tool> {
        self.router
            .list_all()
            .into_iter()
            .filter(|tool| self.allows(&tool.name, scopes))
            .collect()
    }

    fn allows(&self, name: &str, scopes: Scopes) -> bool {
        self.required
            .get(name)
            .is_some_and(|scope| scopes.contains(*scope))
    }

    /// Err when a Grant with `scopes` may not call `name`, saying how to get
    /// the Scope it needs. An unknown name passes: the router answers it as any
    /// unknown tool.
    pub fn check(&self, name: &str, scopes: Scopes) -> Result<(), ErrorData> {
        match self.required.get(name) {
            Some(scope) if !scopes.contains(*scope) => Err(ErrorData::invalid_params(
                refusal(name, *scope, scopes),
                None,
            )),
            _ => Ok(()),
        }
    }

    /// Err when `arguments` has a key tool `name`'s input schema doesn't list:
    /// a misspelt parameter would otherwise be dropped silently. An unknown
    /// tool passes: the router answers it as any unknown tool.
    pub fn check_arguments(
        &self,
        name: &str,
        arguments: Option<&JsonObject>,
    ) -> Result<(), ErrorData> {
        match self.router.map.get(name) {
            Some(route) => arguments::check(&route.attr, arguments)
                .map_err(|refusal| ErrorData::invalid_params(refusal, None)),
            None => Ok(()),
        }
    }

    /// The definition of tool `name`, to adjust what it lists (description,
    /// schemas) before serving. Its Scope stays as declared.
    pub fn tool_mut(&mut self, name: &str) -> Option<&mut Tool> {
        self.router.map.get_mut(name).map(|route| &mut route.attr)
    }

    /// Every tool, whatever the Scope: what the router dispatches to once
    /// [`ScopedTools::check`] passed.
    pub fn router(&self) -> &ToolRouter<S> {
        &self.router
    }
}

/// Why a Grant with `scopes` may not call `name`, which needs `scope`, and
/// whether connecting again would help.
fn refusal(name: &str, scope: Scope, scopes: Scopes) -> String {
    let needs = format!("{name} needs the `{scope}` Scope");
    // The boxes on Consent that would grant `scope`.
    let choose = match scope {
        Scope::Write => "Write",
        Scope::Draft if scopes.drafts_only_by_operator() => "Drafts",
        Scope::Draft => "Drafts or Write",
        _ => "Bots or Write",
    };
    if scopes.writes_off() {
        format!(
            "{needs}, and the operator of this server turned writing off: every connection \
             to it is read-only. Connecting again doesn't change that."
        )
    } else if scope == Scope::Bots && scopes.drafts_only_by_operator() {
        format!(
            "{needs}, and the operator of this server turned bots off: no connection to it \
             reaches a bot. Connecting again doesn't change that."
        )
    } else if scope == Scope::Write && scopes.drafts_only_by_operator() {
        format!(
            "{needs}, and the operator of this server allows Drafts only: every connection \
             to it can at most write Drafts. Connecting again doesn't change that."
        )
    } else if scope == Scope::Write
        && scopes.contains(Scope::Draft)
        && !scopes.contains(Scope::Bots)
    {
        format!(
            "{needs}. This connection is drafts-only: it may write Drafts and nothing that \
             others see. Writing needs a new connection: the user connects again and chooses \
             Write on the consent screen."
        )
    } else if scopes.predates_write() {
        format!(
            "{needs}. This connection was made before tg-mcp had it (it was granted `send` \
             or `organize`), so it is read-only now: the user connects again and chooses \
             {choose} on the consent screen."
        )
    } else {
        format!(
            "{needs}, which this connection was not granted (it has: {scopes}). The user \
             connects again and chooses {choose} on the consent screen."
        )
    }
}

impl<S: Send + Sync + 'static> Default for ScopedTools<S> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, sync::Arc};

    use axum::{extract::Request, middleware::Next};
    use rmcp::{
        RoleClient, ServiceExt,
        model::{CallToolRequestParams, ClientConfig},
        service::RunningService,
        transport::{
            StreamableHttpClientTransport,
            streamable_http_server::{
                StreamableHttpServerConfig, StreamableHttpService,
                session::local::LocalSessionManager,
            },
        },
    };

    use super::*;
    use crate::{
        auth::Caller,
        links::MediaLinks,
        mcp::TgMcp,
        scope::Writes,
        sessions::{TokenTtl, Vault},
        tg::{Account, Connector, FakeConnector, fake::FakeData},
    };

    fn tools() -> ScopedTools<TgMcp> {
        TgMcp::scoped_tools()
    }

    fn writes() -> Scopes {
        Scopes::READ_WRITE
    }

    fn drafts() -> Scopes {
        Scopes::READ_DRAFT
    }

    /// A Grant stored with the Scopes of before ADR-0010, without `draft`.
    fn predating() -> Scopes {
        Scopes::from_stored("read send organize")
    }

    const WRITE_TOOLS: [&str; 10] = [
        "send_message",
        "react",
        "mark_read",
        "edit_message",
        "pin_message",
        "delete_messages",
        "send_poll",
        "vote",
        "upload_file",
        "send_media",
    ];

    /// The tools of `bots` (#219, #220).
    const BOT_TOOLS: [&str; 7] = [
        "connect_bot",
        "list_bots",
        "forget_bot",
        "read_bot",
        "run_bot",
        "deploy_bot",
        "migrate_bot",
    ];
    /// Of them, the ones that only read.
    const BOT_READS: [&str; 2] = ["list_bots", "read_bot"];

    #[test]
    fn every_tool_needs_read_but_save_draft_and_the_write_tools() {
        let tools = TgMcp::scoped_tools();
        let all = tools.router().list_all();
        assert!(all.iter().any(|t| t.name == "whoami"));
        assert!(all.iter().any(|t| t.name == "get_drafts"));
        for tool in &all {
            let needed = if tool.name == "save_draft" {
                Scope::Draft
            } else if WRITE_TOOLS.contains(&tool.name.as_ref()) {
                Scope::Write
            } else if BOT_TOOLS.contains(&tool.name.as_ref()) {
                Scope::Bots
            } else {
                Scope::Read
            };
            assert_eq!(tools.required[tool.name.as_ref()], needed, "{}", tool.name);
            // `draft` and `write` are exactly the tools that aren't read-only;
            // of `bots`, list_bots and read_bot only read.
            let read_only = tool
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
                .unwrap_or(false);
            assert_eq!(
                read_only,
                needed == Scope::Read || BOT_READS.contains(&tool.name.as_ref()),
                "{}",
                tool.name
            );
        }
        let writing = WRITE_TOOLS.len() + 1 + BOT_TOOLS.len();
        assert_eq!(tools.listed(Scopes::READ_ONLY).len(), all.len() - writing);
        assert_eq!(tools.listed(predating()).len(), all.len() - writing);
        assert_eq!(
            tools.listed(drafts()).len(),
            all.len() - WRITE_TOOLS.len() - BOT_TOOLS.len()
        );
        assert_eq!(
            tools.listed(Scopes::READ_BOTS).len(),
            all.len() - WRITE_TOOLS.len() - 1
        );
        assert_eq!(tools.listed(writes()).len(), all.len());
    }

    #[test]
    fn a_tool_is_listed_and_callable_with_its_scope_or_any_above_it() {
        let tools = tools();
        let names = |scopes| {
            tools
                .listed(scopes)
                .into_iter()
                .map(|t| t.name.to_string())
                .collect::<Vec<_>>()
        };
        let read = names(Scopes::READ_ONLY);
        let draft = names(drafts());
        let write = names(writes());
        assert!(read.contains(&"whoami".to_string()));
        assert!(read.contains(&"get_drafts".to_string()));
        assert!(draft.contains(&"get_drafts".to_string()));
        for name in WRITE_TOOLS {
            assert!(!read.contains(&name.to_string()), "{name}");
            assert!(!draft.contains(&name.to_string()), "{name}");
            assert!(write.contains(&name.to_string()), "{name}");
            assert!(tools.check(name, Scopes::READ_ONLY).is_err(), "{name}");
            assert!(tools.check(name, predating()).is_err(), "{name}");
            assert!(tools.check(name, drafts()).is_err(), "{name}");
            assert!(tools.check(name, writes()).is_ok(), "{name}");
        }
        assert!(!read.contains(&"save_draft".to_string()));
        assert!(draft.contains(&"save_draft".to_string()));
        assert!(write.contains(&"save_draft".to_string()));
        assert!(tools.check("save_draft", Scopes::READ_ONLY).is_err());
        assert!(tools.check("save_draft", predating()).is_err());
        assert!(tools.check("save_draft", drafts()).is_ok());
        assert!(tools.check("save_draft", writes()).is_ok());
        assert!(tools.check("whoami", Scopes::READ_ONLY).is_ok());
        assert!(tools.check("get_drafts", predating()).is_ok());
        assert!(tools.check("no_such_tool", Scopes::READ_ONLY).is_ok());
    }

    #[test]
    fn a_refused_tool_says_which_scope_and_how_to_get_it() {
        let tools = tools();
        let message = |name, scopes| tools.check(name, scopes).unwrap_err().message;
        assert_eq!(
            message("send_message", Scopes::READ_ONLY),
            "send_message needs the `write` Scope, which this connection was not granted (it \
             has: read). The user connects again and chooses Write on the consent screen."
        );
        assert_eq!(
            message("save_draft", Scopes::READ_ONLY),
            "save_draft needs the `draft` Scope, which this connection was not granted (it \
             has: read). The user connects again and chooses Drafts or Write on the consent \
             screen."
        );
        assert_eq!(
            message("react", predating()),
            "react needs the `write` Scope. This connection was made before tg-mcp had it (it \
             was granted `send` or `organize`), so it is read-only now: the user connects \
             again and chooses Write on the consent screen."
        );
    }

    #[test]
    fn a_write_under_draft_is_refused_as_drafts_only() {
        let tools = tools();
        // A draft Grant, and one stored with `draft` before 0.5.0.
        for scopes in [drafts(), Scopes::from_stored("read draft send organize")] {
            let refused = tools.check("send_message", scopes).unwrap_err();
            assert_eq!(
                refused.message,
                "send_message needs the `write` Scope. This connection is drafts-only: it may \
                 write Drafts and nothing that others see. Writing needs a new connection: the \
                 user connects again and chooses Write on the consent screen."
            );
        }
    }

    #[test]
    fn with_drafts_only_a_write_is_refused_as_the_operators_doing() {
        let tools = tools();
        for scopes in [writes(), drafts()] {
            let limited = scopes.under(Writes::Drafts);
            assert_eq!(tools.listed(limited).len(), tools.listed(drafts()).len());
            assert!(tools.check("save_draft", limited).is_ok());
            let refused = tools.check("send_message", limited).unwrap_err();
            assert_eq!(
                refused.message,
                "send_message needs the `write` Scope, and the operator of this server allows \
                 Drafts only: every connection to it can at most write Drafts. Connecting \
                 again doesn't change that."
            );
        }
        let reader = Scopes::READ_ONLY.under(Writes::Drafts);
        assert_eq!(
            tools.check("save_draft", reader).unwrap_err().message,
            "save_draft needs the `draft` Scope, which this connection was not granted (it \
             has: read). The user connects again and chooses Drafts on the consent screen."
        );
    }

    #[test]
    fn with_writing_turned_off_a_write_is_refused_as_the_operators_doing() {
        let tools = tools();
        for scopes in [writes(), drafts(), predating(), Scopes::READ_ONLY] {
            let off = scopes.under(Writes::Off);
            assert_eq!(
                tools.listed(off).len(),
                tools.listed(Scopes::READ_ONLY).len()
            );
            for name in ["send_message", "save_draft"] {
                let refused = tools.check(name, off).unwrap_err();
                assert!(
                    refused.message.ends_with(
                        "and the operator of this server turned writing off: every connection \
                         to it is read-only. Connecting again doesn't change that."
                    ),
                    "{name}: {}",
                    refused.message
                );
            }
        }
    }

    /// A stand-in for the bot tools of #219 and #220: one tool under each
    /// flag, so every set of flags shows what it lists and refuses.
    #[derive(Clone)]
    struct Stand;

    #[rmcp::tool_router(router = read_router)]
    impl Stand {
        #[rmcp::tool(description = "reads")]
        async fn reads(&self) -> String {
            String::new()
        }
    }

    #[rmcp::tool_router(router = draft_router)]
    impl Stand {
        #[rmcp::tool(description = "drafts")]
        async fn drafts(&self) -> String {
            String::new()
        }
    }

    #[rmcp::tool_router(router = bots_router)]
    impl Stand {
        #[rmcp::tool(description = "deploys")]
        async fn deploys(&self) -> String {
            String::new()
        }
    }

    #[rmcp::tool_router(router = write_router)]
    impl Stand {
        #[rmcp::tool(description = "sends")]
        async fn sends(&self) -> String {
            String::new()
        }
    }

    fn stand() -> ScopedTools<Stand> {
        ScopedTools::new()
            .with(Scope::Read, Stand::read_router())
            .with(Scope::Draft, Stand::draft_router())
            .with(Scope::Bots, Stand::bots_router())
            .with(Scope::Write, Stand::write_router())
    }

    #[test]
    fn each_set_of_flags_lists_exactly_its_flags_tools() {
        let tools = stand();
        let names = |scopes| {
            tools
                .listed(scopes)
                .into_iter()
                .map(|t| t.name.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Scopes::READ_ONLY), ["reads"]);
        assert_eq!(names(drafts()), ["drafts", "reads"]);
        assert_eq!(names(Scopes::READ_BOTS), ["deploys", "reads"]);
        assert_eq!(
            names(Scopes::READ_DRAFT_BOTS),
            ["deploys", "drafts", "reads"]
        );
        assert_eq!(names(writes()), ["deploys", "drafts", "reads", "sends"]);
        // The operator's switch: drafts keeps Drafts, off keeps reading.
        assert_eq!(names(writes().under(Writes::Drafts)), ["drafts", "reads"]);
        assert_eq!(names(Scopes::READ_BOTS.under(Writes::Drafts)), ["reads"]);
        assert_eq!(names(writes().under(Writes::Off)), ["reads"]);
        // The real bots router: a bots Grant lists the reader's tools and the bot tools.
        let real = TgMcp::scoped_tools();
        assert_eq!(
            real.listed(Scopes::READ_BOTS).len(),
            real.listed(Scopes::READ_ONLY).len() + BOT_TOOLS.len()
        );
    }

    #[test]
    fn a_refusal_names_the_missing_flag() {
        let tools = stand();
        let message = |name, scopes| tools.check(name, scopes).unwrap_err().message;
        assert_eq!(
            message("deploys", Scopes::READ_ONLY),
            "deploys needs the `bots` Scope, which this connection was not granted (it has: \
             read). The user connects again and chooses Bots or Write on the consent screen."
        );
        assert_eq!(
            message("deploys", drafts()),
            "deploys needs the `bots` Scope, which this connection was not granted (it has: \
             read draft). The user connects again and chooses Bots or Write on the consent \
             screen."
        );
        assert_eq!(
            message("drafts", Scopes::READ_BOTS),
            "drafts needs the `draft` Scope, which this connection was not granted (it has: \
             read bots). The user connects again and chooses Drafts or Write on the consent \
             screen."
        );
        assert_eq!(
            message("sends", Scopes::READ_DRAFT_BOTS),
            "sends needs the `write` Scope, which this connection was not granted (it has: \
             read draft bots). The user connects again and chooses Write on the consent screen."
        );
        assert!(message("sends", drafts()).contains("This connection is drafts-only"));
        assert_eq!(
            message("deploys", predating()),
            "deploys needs the `bots` Scope. This connection was made before tg-mcp had it (it \
             was granted `send` or `organize`), so it is read-only now: the user connects \
             again and chooses Bots or Write on the consent screen."
        );
        for scopes in [Scopes::READ_BOTS, Scopes::READ_DRAFT_BOTS, writes()] {
            assert!(tools.check("deploys", scopes).is_ok(), "{scopes:?}");
        }
    }

    #[test]
    fn with_drafts_only_or_off_a_bot_tool_is_refused_as_the_operators_doing() {
        let tools = stand();
        for scopes in [writes(), Scopes::READ_BOTS, Scopes::READ_DRAFT_BOTS] {
            assert_eq!(
                tools
                    .check("deploys", scopes.under(Writes::Drafts))
                    .unwrap_err()
                    .message,
                "deploys needs the `bots` Scope, and the operator of this server turned bots \
                 off: no connection to it reaches a bot. Connecting again doesn't change that."
            );
            assert!(
                tools
                    .check("deploys", scopes.under(Writes::Off))
                    .unwrap_err()
                    .message
                    .contains("the operator of this server turned writing off"),
                "{scopes:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "declared under two Scopes")]
    fn one_tool_has_one_scope() {
        let _ = TgMcp::scoped_tools().with(Scope::Write, TgMcp::scoped_tools().router().clone());
    }

    /// `/mcp` as rmcp serves it, for a caller with `scopes`.
    type Client = RunningService<RoleClient, ClientConfig>;

    /// Stops the server and removes its database when dropped.
    type Running = (tokio_util::sync::DropGuard, tempfile::TempDir);

    async fn serve(scopes: Scopes) -> (Client, Running) {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open_path(&dir.path().join("t.db"), TokenTtl::default())
            .await
            .unwrap();
        let session = serde_json::to_vec(&FakeData::new(Account {
            id: 42,
            first_name: "Alice".into(),
            last_name: None,
            username: None,
        }))
        .unwrap();
        let issued = vault
            .create_grant_with_scopes("client", 42, &session, scopes)
            .await
            .unwrap();
        let grant = vault.open(issued.access.expose()).await.unwrap();
        let caller = Caller {
            grant_id: grant.grant_id.clone(),
            account_id: grant.account_id,
            scopes,
            telegram: FakeConnector::default().connect(grant).await.unwrap(),
            session_key: None,
        };

        let links = Arc::new(MediaLinks::new("http://127.0.0.1"));
        let shutdown = tokio_util::sync::CancellationToken::new();
        let mcp = StreamableHttpService::new(
            move || Ok(TgMcp::with_tools(links.clone(), tools())),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default()
                .with_allowed_hosts(["127.0.0.1"])
                .with_cancellation_token(shutdown.clone()),
        );
        let app = axum::Router::new()
            .nest_service("/mcp", mcp)
            .layer(axum::middleware::from_fn(
                move |mut request: Request, next: Next| {
                    request.extensions_mut().insert(caller.clone());
                    next.run(request)
                },
            ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let stop = shutdown.clone();
        tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        });
        crate::serverless::install_crypto_provider();
        let transport = StreamableHttpClientTransport::from_uri(format!("http://{addr}/mcp"));
        let client = ClientConfig::default()
            .serve(transport)
            .await
            .expect("initialize");
        (client, (shutdown.drop_guard(), dir))
    }

    #[tokio::test]
    async fn tools_list_and_calls_follow_the_callers_scopes() {
        let (reader, _guard) = serve(Scopes::READ_ONLY).await;
        let (writer, _guard2) = serve(writes()).await;
        let (old, _guard3) = serve(predating()).await;
        let (drafter, _guard4) = serve(drafts()).await;

        let read: Vec<_> = reader.list_all_tools().await.unwrap();
        let write: Vec<_> = writer.list_all_tools().await.unwrap();
        let predated: Vec<_> = old.list_all_tools().await.unwrap();
        let draft: Vec<_> = drafter.list_all_tools().await.unwrap();
        assert!(!read.iter().any(|t| t.name == "save_draft"));
        assert!(write.iter().any(|t| t.name == "save_draft"));
        assert!(draft.iter().any(|t| t.name == "save_draft"));
        assert!(!draft.iter().any(|t| t.name == "send_message"));
        assert_eq!(
            write.len(),
            read.len() + WRITE_TOOLS.len() + 1 + BOT_TOOLS.len()
        );
        assert_eq!(draft.len(), read.len() + 1);
        assert_eq!(predated, read);

        // Into Saved Messages, which every Account has.
        let save = || {
            let saved_messages =
                crate::tg::fake::fake_issued_id(crate::tg::chats::ChatId::User(42));
            CallToolRequestParams::new("save_draft").with_arguments(
                serde_json::json!({ "chat_id": saved_messages, "text": "hi" })
                    .as_object()
                    .unwrap()
                    .clone(),
            )
        };
        let refused = reader
            .call_tool(save())
            .await
            .expect_err("a read Grant may not call a write tool");
        assert!(
            refused.to_string().contains("needs the `draft` Scope"),
            "{refused}"
        );
        let refused = old
            .call_tool(save())
            .await
            .expect_err("a Grant that predates write may not call a write tool");
        assert!(refused.to_string().contains("connects again"), "{refused}");
        for client in [&writer, &drafter] {
            let done = client.call_tool(save()).await.unwrap();
            assert_eq!(done.is_error, Some(false));
            assert_eq!(done.structured_content.unwrap()["status"], "saved");
        }
        let send = CallToolRequestParams::new("send_message").with_arguments(
            serde_json::json!({
                "chat_id": crate::tg::fake::fake_issued_id(crate::tg::chats::ChatId::User(42)),
                "text": "hi"
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        let refused = drafter
            .call_tool(send)
            .await
            .expect_err("a draft Grant may not send");
        assert!(refused.to_string().contains("drafts-only"), "{refused}");

        // Read tools work for all.
        for client in [&reader, &writer, &old, &drafter] {
            let whoami = client
                .call_tool(CallToolRequestParams::new("whoami"))
                .await
                .unwrap();
            assert_eq!(whoami.structured_content.unwrap()["id"], 42);
        }
    }

    #[tokio::test]
    async fn instructions_follow_the_callers_scopes() {
        let (reader, _guard) = serve(Scopes::READ_ONLY).await;
        let (writer, _guard2) = serve(writes()).await;
        let (old, _guard3) = serve(predating()).await;
        let (drafter, _guard4) = serve(drafts()).await;
        let said = |client: &Client| {
            client
                .peer_info()
                .and_then(|info| info.instructions.clone())
                .unwrap()
        };
        assert_eq!(said(&reader), crate::mcp::instructions(Scopes::READ_ONLY));
        assert_eq!(said(&writer), crate::mcp::instructions(writes()));
        assert_eq!(said(&old), crate::mcp::instructions(predating()));
        assert!(said(&writer).contains("in any of the user's chats"));
        assert!(said(&old).contains("connects again"));
        assert_ne!(said(&reader), said(&old));
        assert_eq!(said(&drafter), crate::mcp::instructions(drafts()));
        assert!(said(&drafter).starts_with(
            "Unofficial Telegram MCP server (uses the Telegram API). Drafts-only access"
        ));
    }

    /// A tool's parameters as its published input schema lists them.
    fn parameters(tool: &Tool) -> Vec<String> {
        arguments::parameters(&tool.input_schema)
            .map(String::from)
            .collect()
    }

    fn every_scope() -> Scopes {
        Scopes::READ_WRITE
    }

    fn call(tool: &str, arguments: serde_json::Value) -> CallToolRequestParams {
        CallToolRequestParams::new(tool.to_string())
            .with_arguments(arguments.as_object().unwrap().clone())
    }

    async fn refusal(client: &Client, tool: &str, arguments: serde_json::Value) -> String {
        match client.call_tool(call(tool, arguments)).await {
            Err(rmcp::ServiceError::McpError(e))
                if e.code == rmcp::model::ErrorCode::INVALID_PARAMS =>
            {
                e.message.to_string()
            }
            other => panic!("{tool}: expected invalid_params, got {other:?}"),
        }
    }

    #[test]
    fn every_published_input_schema_forbids_other_parameters() {
        // As the server serves them.
        let links = Arc::new(MediaLinks::new("http://127.0.0.1"));
        let server = TgMcp::new(links, Arc::default(), None);
        for tool in server.tools.listed(every_scope()) {
            assert_eq!(
                tool.input_schema.get("additionalProperties"),
                Some(&serde_json::Value::Bool(false)),
                "{}",
                tool.name
            );
        }
    }

    #[test]
    fn every_tool_takes_each_parameter_its_schema_lists() {
        let tools = tools();
        for tool in tools.router().list_all() {
            let all: JsonObject = parameters(&tool)
                .into_iter()
                .map(|name| (name, serde_json::Value::Null))
                .collect();
            assert!(
                tools.check_arguments(&tool.name, Some(&all)).is_ok(),
                "{}",
                tool.name
            );
            assert!(tools.check_arguments(&tool.name, None).is_ok());
        }
    }

    #[tokio::test]
    async fn every_tool_refuses_an_unknown_parameter_and_names_it() {
        let (client, _guard) = serve(every_scope()).await;
        let listed = client.list_all_tools().await.unwrap();
        assert_eq!(listed.len(), tools().router().list_all().len());
        for tool in &listed {
            let known = parameters(tool);
            let message = refusal(&client, &tool.name, serde_json::json!({ "foo": 1 })).await;
            let takes = if known.is_empty() {
                "this tool takes no parameters".to_string()
            } else {
                format!("this tool takes: {}", known.join(", "))
            };
            assert_eq!(
                message,
                format!("unknown parameter `foo`; {takes}"),
                "{}",
                tool.name
            );

            // A near miss of each parameter: written camelCase, or upper case.
            for name in &known {
                let camel = name
                    .split('_')
                    .enumerate()
                    .map(|(i, part)| {
                        let mut chars = part.chars();
                        match (i, chars.next()) {
                            (0, _) | (_, None) => part.to_string(),
                            (_, Some(first)) => first.to_uppercase().chain(chars).collect(),
                        }
                    })
                    .collect::<String>();
                let miss = if camel != *name {
                    camel
                } else {
                    name.to_uppercase()
                };
                let message =
                    refusal(&client, &tool.name, serde_json::json!({ miss.clone(): 1 })).await;
                assert_eq!(
                    message,
                    format!("unknown parameter `{miss}`; did you mean `{name}`?"),
                    "{}",
                    tool.name
                );
            }
        }
    }

    #[tokio::test]
    async fn the_misspellings_seen_in_use_get_the_right_suggestion() {
        let (client, _guard) = serve(every_scope()).await;
        for (tool, miss, meant) in [
            ("get_messages", "pinnedOnly", "pinned_only"),
            ("list_chats", "archive", "archived"),
            ("search_messages", "chat", "chat_id"),
        ] {
            let message = refusal(&client, tool, serde_json::json!({ miss: true })).await;
            assert_eq!(
                message,
                format!("unknown parameter `{miss}`; did you mean `{meant}`?")
            );
        }
        // An unknown key next to known ones is refused all the same.
        let message = refusal(
            &client,
            "list_chats",
            serde_json::json!({ "limit": 5, "archive": true }),
        )
        .await;
        assert!(
            message.starts_with("unknown parameter `archive`"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn known_parameters_still_work() {
        let (client, _guard) = serve(every_scope()).await;
        let saved_messages = crate::tg::fake::fake_issued_id(crate::tg::chats::ChatId::User(42));
        for (tool, arguments) in [
            ("whoami", serde_json::json!({})),
            (
                "list_chats",
                serde_json::json!({ "limit": 5, "archived": false }),
            ),
            ("get_drafts", serde_json::json!({})),
            ("search_messages", serde_json::json!({ "query": "hi" })),
            (
                "save_draft",
                serde_json::json!({ "chat_id": saved_messages, "text": "hi" }),
            ),
        ] {
            let done = client.call_tool(call(tool, arguments)).await;
            assert!(
                done.as_ref().is_ok_and(|r| r.is_error != Some(true)),
                "{tool}: {done:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_unknown_parameter_is_shown_shortened() {
        let (client, _guard) = serve(every_scope()).await;
        let long = "x".repeat(10_000);
        let message = refusal(&client, "whoami", serde_json::json!({ long: 1 })).await;
        assert!(message.len() < 200, "{}", message.len());
        assert!(message.starts_with("unknown parameter `xxx"), "{message}");
    }
}
