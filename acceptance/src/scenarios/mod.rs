//! Every scenario, by id. Ids match the acceptance sections they replace.

use crate::run::Scenario;

mod audience;
mod bot_commands;
mod bot_deploy;
mod bot_token;
mod counts;
mod delete;
mod edit_pin_read;
mod login;
mod login_peer;
mod media;
mod one_member;
mod one_message;
mod polls;
mod public_posts;
mod public_search;
mod resolve;
mod s22;
mod s42;
mod s53;
mod s56;
mod s57;
mod s58;
mod s59;
mod s60;
mod s63;
mod saved;
mod scopes;
mod similar;
mod smoke;
mod stt;
mod unread;
mod util;
mod wait;
mod write;

/// Every scenario, in the order a full run takes them.
pub static ALL: &[Scenario] = &[
    login::SCENARIO,
    login_peer::SCENARIO,
    audience::SCENARIO,
    bot_commands::SCENARIO,
    one_member::SCENARIO,
    one_message::SCENARIO,
    counts::SCENARIO,
    s22::SCENARIO,
    s42::SCENARIO,
    s53::SCENARIO,
    scopes::SCENARIO,
    bot_token::SCENARIO,
    bot_deploy::SCENARIO,
    s56::SCENARIO,
    s57::SCENARIO,
    s58::SCENARIO,
    s59::SCENARIO,
    s63::SCENARIO,
    saved::SCENARIO,
    resolve::SCENARIO,
    similar::SCENARIO,
    public_posts::SCENARIO,
    public_search::SCENARIO,
    stt::SCENARIO,
    unread::SCENARIO,
    wait::SCENARIO,
    write::SCENARIO,
    edit_pin_read::SCENARIO,
    delete::SCENARIO,
    polls::SCENARIO,
    media::SCENARIO,
    // Last: it deletes every connection of the Test account on the server.
    s60::SCENARIO,
    smoke::SCENARIO,
];

/// The scenario with this id.
pub fn find(id: &str) -> Option<&'static Scenario> {
    ALL.iter().find(|s| s.id == id)
}
