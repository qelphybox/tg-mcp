//! The bot tools (#213), under the `bots` Scope (ADR-0012): deploying and
//! running the bots the user connects, on a separate page with each bot's
//! token. Empty until #219 (`connect_bot`, `list_bots`, `forget_bot`) and
//! #220 (`read_bot`, `run_bot`, `deploy_bot`, `migrate_bot`) fill it; the
//! router exists now so the Scope gates a block like every other one.

use rmcp::handler::server::router::tool::ToolRouter;

use super::TgMcp;

impl TgMcp {
    /// The tools of the `bots` Scope: none yet.
    pub(super) fn bot_tools() -> ToolRouter<Self> {
        ToolRouter::new()
    }
}
