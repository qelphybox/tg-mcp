//! Server-rendered pages of the Login flow. No template engine: a handful of
//! pages, every interpolated value goes through [`esc`].

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use super::qr;
use crate::{
    scope::{Scope, Writes},
    tg::sanitise::sanitise,
};

/// Applied to every page. No framing (the Consent button must not be clickjackable),
/// scripts only from us. No `form-action`: Chrome applies it to the redirect after
/// the Consent POST, which goes to the client's own redirect_uri.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; \
                   img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; \
                   frame-ancestors 'none'";

pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn page(status: StatusCode, title: &str, body: &str) -> Response {
    page_with_csp(status, title, body, CSP)
}

/// The Consent screen: two columns on a wide screen, one on a phone.
fn page_wide(status: StatusCode, title: &str, body: &str) -> Response {
    render(status, title, body, CSP, r#" class="wide""#)
}

/// A page under `csp` instead of the Login flow's.
pub(crate) fn page_with_csp(
    status: StatusCode,
    title: &str,
    body: &str,
    csp: &'static str,
) -> Response {
    render(status, title, body, csp, "")
}

/// The tg-mcp mark: a chat bubble with an unread dot.
const MARK: &str = r##"<svg width="26" height="26" viewBox="0 0 26 26" fill="none" aria-hidden="true"><rect x="1.5" y="3.5" width="23" height="17" rx="6" stroke="#F1ECF7" stroke-width="2"/><path d="M7 20.5 6 24.5l5-4" stroke="#F1ECF7" stroke-width="2" stroke-linejoin="round"/><circle cx="19" cy="7" r="4" fill="#E4B2EA" stroke="#000" stroke-width="2"/></svg>"##;

/// The look of every page: the landing page's (tgmcp.dev) wallpaper, glass
/// card and type. Fonts and the wallpaper pattern come from `/login/assets/`.
const STYLE: &str = include_str!("pages.css");

fn render(
    status: StatusCode,
    title: &str,
    body: &str,
    csp: &'static str,
    main_class: &str,
) -> Response {
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark">
<link rel="icon" href="/icon.svg" type="image/svg+xml">
<link rel="icon" href="/favicon.ico" sizes="32x32" type="image/png">
<title>{title} · Telegram MCP (unofficial)</title>
<style>
{STYLE}</style>
</head>
<body>
<div class="wall" aria-hidden="true"></div>
<header class="brand">{MARK}tg-mcp</header>
<main{main_class}>
{body}
<footer>Unofficial Telegram MCP server. Uses the Telegram API; not affiliated with Telegram. <a href="/forget">Delete my data</a></footer>
</main>
</body>
</html>"#,
        title = esc(title),
    );
    let mut response = (status, html).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub fn error(status: StatusCode, title: &str, message: &str) -> Response {
    page(
        status,
        title,
        &format!("<h1>{}</h1><p>{}</p>", esc(title), esc(message)),
    )
}

pub fn login(login_id: &str) -> Response {
    page(
        StatusCode::OK,
        "Log in with Telegram",
        &format!(
            r#"<h1>Log in with Telegram</h1>
<p>Open Telegram on your phone → <b>Settings → Devices → Link Desktop Device</b>, and scan this code.</p>
<div class="qr" id="qr" data-login="{id}">{loader}<span class="muted">Preparing a login code…</span></div>
<p class="muted" id="status">The code refreshes by itself. Keep this page open.</p>
<script src="/login/assets/login.js"></script>"#,
            id = esc(login_id),
            loader = qr::loader_svg(),
        ),
    )
}

/// The Cloud password step. `error` is shown inline after a failed attempt.
pub fn password(
    status: StatusCode,
    login_id: &str,
    hint: Option<&str>,
    error: Option<&str>,
) -> Response {
    let hint = hint
        .filter(|h| !h.is_empty())
        .map(|h| format!(r#"<p class="muted">Hint: <b>{}</b></p>"#, esc(h)))
        .unwrap_or_default();
    let error = error
        .map(|e| format!(r#"<p class="error" role="alert">{}</p>"#, esc(e)))
        .unwrap_or_default();
    page(
        status,
        "Two-step verification",
        &format!(
            r#"<h1>Two-step verification</h1>
<p>This account has a cloud password. Enter it to finish logging in.</p>
{error}<form method="post" action="/login/{id}/password">
  <label for="password">Cloud password</label>
  <input id="password" name="password" type="password" autocomplete="current-password" maxlength="1024" required autofocus>
  {hint}<p class="muted">It is checked with Telegram once and never stored.</p>
  <div class="row">
    <button type="submit" class="primary">Continue</button>
  </div>
</form>"#,
            id = esc(login_id),
        ),
    )
}

/// `/forget`: what it does, and the button that starts its QR login.
pub fn forget_intro() -> Response {
    page(
        StatusCode::OK,
        "Delete my data",
        r#"<h1>Delete my data</h1>
<p>This deletes every connection this server holds for your Telegram account: each app's access, its tokens and its encrypted Telegram session. You don't need the apps or their tokens.</p>
<p>First log in with Telegram, so the server knows the account is yours. You will see how many connections there are before anything is deleted.</p>
<form method="post" action="/forget">
  <div class="row"><button type="submit" class="primary">Log in with Telegram</button></div>
</form>
<p class="muted">The login made for this check is ended right after.</p>"#,
    )
}

/// `/forget` after the login: `count` connections of `account_name`, for `apps`.
pub fn forget_review(
    login_id: &str,
    account_name: &str,
    count: usize,
    apps: &[String],
) -> Response {
    let account = esc(&sanitise(account_name));
    let form = |buttons: &str| {
        format!(
            r#"<form method="post" action="/login/{id}/forget">
  <div class="row">{buttons}</div>
</form>"#,
            id = esc(login_id),
        )
    };
    let body = if count == 0 {
        format!(
            r#"<h1>Nothing to delete</h1>
<p>This server holds no connections for <b>{account}</b>.</p>
{form}"#,
            form = form(
                r#"<button type="submit" name="decision" value="cancel" class="primary">Done</button>"#
            ),
        )
    } else {
        let connections = if count == 1 {
            "1 connection".to_string()
        } else {
            format!("{count} connections")
        };
        let apps = apps
            .iter()
            .map(|name| format!("“{}”", esc(&sanitise(name))))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            r#"<h1>Delete all?</h1>
<p>This server holds <b>{connections}</b> for <b>{account}</b>.</p>
<p class="muted">Apps: {apps} (the names they gave themselves, not verified).</p>
<p>Deleting ends each app's access at once; to use one again, connect it again.</p>
{form}"#,
            form = form(
                r#"<button type="submit" name="decision" value="cancel">Cancel</button>
    <button type="submit" name="decision" value="delete" class="primary">Delete</button>"#
            ),
        )
    };
    page(StatusCode::OK, "Delete my data", &body)
}

/// `/forget` done: `deleted` connections are gone.
pub fn forget_deleted(deleted: usize) -> Response {
    let connections = if deleted == 1 {
        "1 connection".to_string()
    } else {
        format!("{deleted} connections")
    };
    page(
        StatusCode::OK,
        "Deleted",
        &format!(
            r#"<h1>Deleted</h1>
<p>Deleted {connections}.</p>
<p>Old “Unofficial MCP Server” sessions may still be listed in Telegram → Settings → Devices: end them there. Nobody can use them, not even us: their keys were only in your apps' tokens.</p>"#
        ),
    )
}

/// `/forget` cancelled.
pub fn forget_cancelled() -> Response {
    page(
        StatusCode::OK,
        "Nothing deleted",
        r#"<h1>Nothing deleted</h1>
<p>Nothing was deleted. The login made for this check has been ended.</p>"#,
    )
}

pub struct ConsentView<'a> {
    pub login_id: &'a str,
    /// Self-declared at registration: anyone can call themselves "Claude".
    pub client_name: &'a str,
    /// Where the authorization code goes, the one fact the server can vouch for.
    pub redirect_target: &'a str,
    /// The code goes to a loopback host, which names no one.
    pub redirect_is_loopback: bool,
    pub account_name: &'a str,
    pub account_username: Option<&'a str>,
    /// The operator's switch: which Scopes the page offers (`TG_MCP_WRITES`).
    pub writes: Writes,
}

/// An eye: reading.
const READ_ICON: &str = r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/></svg>"#;

/// A pencil: Drafts.
const DRAFT_ICON: &str = r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/></svg>"#;

/// A robot: bots.
const BOTS_ICON: &str = r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="4" y="8" width="16" height="12" rx="3"/><path d="M12 8V4M9 13h.01M15 13h.01M9 17h6"/></svg>"#;

/// A paper plane: writing.
const WRITE_ICON: &str = r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m22 2-7 20-4-9-9-4Z"/><path d="M22 2 11 13"/></svg>"#;

/// The redirect host leads, in the heading; the client name follows, muted and
/// marked unverified. Names lose hidden characters (a right-to-left override
/// could reverse the sentence) before they are escaped.
///
/// The Scopes are checkboxes (ADR-0012): Read shown ticked and disabled,
/// Drafts, Bots and Write unticked as served whatever the client asked for. A
/// server whose operator allows less offers less (Read and Drafts, or Read
/// alone). Ticking Write shows Drafts and Bots as included, and ticking a box
/// swaps the wording for what it means, by CSS alone: the page runs no script.
fn consent_body(view: &ConsentView<'_>) -> String {
    let recipient = if view.redirect_is_loopback {
        "an app on this computer (localhost)".to_string()
    } else {
        esc(view.redirect_target)
    };
    let username = view
        .account_username
        .map(|u| format!(" (@{})", esc(&sanitise(u))))
        .unwrap_or_default();
    let client_name = sanitise(view.client_name);
    let client = match client_name.trim() {
        "" => "The app gave no name.".to_string(),
        name => format!("The app calls itself “{}” (not verified).", esc(name)),
    };
    let boxes: String = view.writes.offered().map(scope_box).collect();
    format!(
        r#"<form method="post" action="/login/{id}/consent" class="consent">
<div class="who">
  <h1 class="ask">Allow <b>{recipient}</b> <span class="read-only">read-only </span><span class="drafts" hidden>drafts-only </span>access to all chats of <b>{account}</b>{username}?</h1>
<p class="muted">{client}</p>
  <fieldset class="scopes">
    <legend class="muted">It may:</legend>{boxes}
  </fieldset>
  <p class="muted read-only">In your chats it can only read: it can't send, edit or delete anything.</p>
  <p class="muted drafts" hidden>In your chats it can only write drafts, which stay in your message field until you send them: it can't send, react, edit or delete anything.</p>
  <p class="muted writes" hidden>Its messages go out at once, as you, to any chat or person it can name. Whether you are asked first is up to the app. It can't delete or forward messages.</p>
  <p class="muted bots" hidden>It reaches a bot only after you paste that bot's token on a separate page, never in the chat. What it deploys runs as the bot, not as you.</p>
  <p class="muted note"><b>To disconnect later</b>, end the <b>Unofficial MCP Server</b> session in Telegram → Settings → Devices. Removing or disconnecting this server in the app alone does not end that session.</p>
</div>
<div class="actions">
  <p class="muted deny">If you didn't just connect an app to this Telegram account, deny.</p>
  <div class="row">
    <button type="submit" name="decision" value="deny">Deny</button>
    <button type="submit" name="decision" value="allow" class="primary">Allow</button>
  </div>
</div>
</form>"#,
        account = esc(&sanitise(view.account_name)),
        id = esc(view.login_id),
    )
}

/// One Scope's checkbox on Consent. Read is ticked and disabled (always
/// granted, never posted); the others are unticked. Drafts and Bots carry the
/// note that Write includes them, shown when Write is ticked.
fn scope_box(scope: Scope) -> String {
    let (icon, what) = match scope {
        Scope::Read => (
            READ_ICON,
            "<b>Read</b> chats and messages, and download their media. Always included.",
        ),
        Scope::Draft => (
            DRAFT_ICON,
            "<b>Drafts</b>: write drafts in any of your chats for you to send. It sends nothing itself.",
        ),
        Scope::Bots => (
            BOTS_ICON,
            "<b>Bots</b>: deploy and run the bots you connect on a separate page; nothing in your chats.",
        ),
        Scope::Write => (
            WRITE_ICON,
            "<b>Write</b>: send messages as you, react, edit and pin your messages, mark chats as read, in any of your chats. Includes Drafts and Bots.",
        ),
    };
    let input = match scope {
        Scope::Read => r#"<input type="checkbox" class="flag" checked disabled>"#.to_string(),
        _ => format!(r#"<input type="checkbox" class="flag" name="scope" value="{scope}">"#),
    };
    let included = match scope {
        Scope::Draft | Scope::Bots => r#"<span class="included" hidden> Included in Write.</span>"#,
        _ => "",
    };
    format!(
        r#"
    <label class="scope {scope}"><span class="ico">{icon}</span>{input} <span>{what}{included}</span></label>"#
    )
}

pub fn consent(status: StatusCode, view: &ConsentView<'_>) -> Response {
    page_wide(status, "Allow access", &consent_body(view))
}

/// Polls the login status and swaps the QR; moves on to Consent when logged in.
pub const LOGIN_JS: &str = r#""use strict";
(function () {
  const box = document.getElementById("qr");
  const status = document.getElementById("status");
  const id = box.dataset.login;
  let shown = null;
  async function tick() {
    let res;
    try {
      res = await fetch("/login/" + encodeURIComponent(id) + "/status", { cache: "no-store" });
    } catch (_) {
      status.textContent = "Connection lost, retrying…";
      return setTimeout(tick, 3000);
    }
    let s = null;
    try { s = await res.json(); } catch (_) {}
    if (!res.ok || !s) {
      status.textContent = (s && s.message) || "This login expired. Start again from your app.";
      box.replaceChildren();
      return;
    }
    if (s.state === "logged_in") {
      status.textContent = "Logged in. One more step…";
      window.location.assign(s.next);
      return;
    }
    if (s.state === "password") {
      status.textContent = "Scanned. This account has a cloud password…";
      window.location.assign(s.next);
      return;
    }
    if (s.state === "waiting" && s.qr_url !== shown) {
      shown = s.qr_url;
      box.replaceChildren();
      if (s.qr_svg) {
        const img = document.createElement("img");
        img.alt = "Telegram login QR code";
        img.src = "data:image/svg+xml;base64," + s.qr_svg;
        box.appendChild(img);
      } else {
        const a = document.createElement("a");
        a.href = s.qr_url;
        a.textContent = "Open in Telegram";
        box.appendChild(a);
      }
    }
    setTimeout(tick, 1500);
  }
  tick();
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_page_links_the_servers_icon_under_the_same_csp() {
        let response = error(StatusCode::BAD_REQUEST, "Oops", "Something.");
        assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        for link in [
            r#"<link rel="icon" href="/icon.svg" type="image/svg+xml">"#,
            r#"<link rel="icon" href="/favicon.ico" sizes="32x32" type="image/png">"#,
        ] {
            assert!(html.contains(link), "{link}: {html}");
        }
        // Same-origin images were already allowed: nothing loosened.
        assert!(CSP.contains("img-src 'self' data:;"));
    }

    fn view<'a>(client_name: &'a str, target: &'a str, loopback: bool) -> ConsentView<'a> {
        ConsentView {
            login_id: "L",
            client_name,
            redirect_target: target,
            redirect_is_loopback: loopback,
            account_name: "Alice",
            account_username: Some("alice"),
            writes: Writes::On,
        }
    }

    /// `html` without the elements served `hidden`: what the user reads first.
    fn shown(html: &str) -> String {
        let mut out = html.to_string();
        while let Some(at) = out.find(" hidden>") {
            let open = out[..at].rfind('<').expect("an opening tag");
            let tag: String = out[open + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            let close = format!("</{tag}>");
            let end = out[at..].find(&close).expect("a closing tag") + at + close.len();
            out.replace_range(open..end, "");
        }
        out
    }

    /// Tags gone, whitespace collapsed: the sentences as read.
    fn text(html: &str) -> String {
        let mut out = String::new();
        let mut in_tag = false;
        for c in html.chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => out.push(c),
                _ => {}
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn heading(html: &str) -> &str {
        let start = html.find("<h1").expect("an h1");
        let end = html[start..].find("</h1>").expect("a closed h1") + start;
        &html[start..end]
    }

    /// The text of the element with `class="muted"` that contains `needle`.
    fn muted_containing<'h>(html: &'h str, needle: &str) -> Option<&'h str> {
        html.split(r#"<p class="muted">"#)
            .skip(1)
            .map(|rest| &rest[..rest.find("</p>").unwrap_or(rest.len())])
            .find(|p| p.contains(needle))
    }

    #[test]
    fn the_heading_names_the_redirect_host_and_not_the_client() {
        let html = consent_body(&view("Claude", "claude.ai", false));
        let h1 = heading(&html);
        assert!(h1.contains("<b>claude.ai</b>"), "{h1}");
        assert!(
            text(&shown(h1)).contains("read-only access to all chats"),
            "{h1}"
        );
        assert!(h1.contains("<b>Alice</b> (@alice)"), "{h1}");
        assert!(!h1.contains("Claude"), "{h1}");
        assert!(html.find("claude.ai").unwrap() < html.find("Claude").unwrap());
    }

    #[test]
    fn the_client_name_is_muted_and_marked_unverified() {
        let html = consent_body(&view("Claude", "evil.example", false));
        let line = muted_containing(&html, "Claude").expect("client name in a muted line");
        assert!(line.contains("calls itself"), "{line}");
        assert!(line.contains("(not verified)"), "{line}");
        assert_eq!(html.matches("Claude").count(), 1, "{html}");
    }

    #[test]
    fn a_loopback_redirect_is_an_app_on_this_computer() {
        let html = consent_body(&view("Claude Code", "127.0.0.1", true));
        let h1 = heading(&html);
        assert!(
            h1.contains("<b>an app on this computer (localhost)</b>"),
            "{h1}"
        );
        assert!(!h1.contains("127.0.0.1"), "{h1}");

        let html = consent_body(&view(
            "Cursor",
            "cursor://anysphere.cursor-retrieval",
            false,
        ));
        assert!(
            heading(&html).contains("<b>cursor://anysphere.cursor-retrieval</b>"),
            "{html}"
        );
        assert!(!html.contains("this computer"), "{html}");
    }

    #[test]
    fn everything_interpolated_is_escaped() {
        let html = consent_body(&ConsentView {
            login_id: "L\"><x",
            client_name: "<script>alert(1)</script>",
            redirect_target: "a<b>.example",
            redirect_is_loopback: false,
            account_name: "<i>Mallory</i>",
            account_username: Some("m&m"),
            writes: Writes::On,
        });
        assert!(!html.contains("<script>"), "{html}");
        assert!(
            html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{html}"
        );
        assert!(html.contains("a&lt;b&gt;.example"), "{html}");
        assert!(html.contains("&lt;i&gt;Mallory&lt;/i&gt;"), "{html}");
        assert!(html.contains("(@m&amp;m)"), "{html}");
        assert!(html.contains("/login/L&quot;&gt;&lt;x/consent"), "{html}");
    }

    #[test]
    fn hidden_characters_are_stripped_from_names() {
        // A right-to-left override could reverse the rest of the sentence visually.
        let html = consent_body(&ConsentView {
            login_id: "L",
            client_name: "Cla\u{200B}ude\u{202E}edoC",
            redirect_target: "claude.ai",
            redirect_is_loopback: false,
            account_name: "Al\u{202E}ice\u{2066}",
            account_username: Some("ali\u{200F}ce"),
            writes: Writes::On,
        });
        assert!(html.contains("Claude"), "{html}");
        assert!(html.contains("edoC"), "{html}");
        assert!(html.contains("<b>Alice</b> (@alice)"), "{html}");
        assert!(
            !html.chars().any(crate::tg::sanitise::is_format),
            "hidden characters left in {html:?}"
        );
    }

    #[test]
    fn a_name_that_is_only_hidden_characters_reads_as_no_name() {
        let html = consent_body(&view("\u{202E}\u{200B}", "claude.ai", false));
        assert!(!html.contains("“”"), "{html}");
        assert!(muted_containing(&html, "gave no name").is_some(), "{html}");
    }

    /// The `scope` checkboxes as served: (value, checked), and whether any
    /// radio button is left.
    fn boxes(html: &str) -> Vec<(String, bool)> {
        assert!(!html.contains(r#"type="radio""#), "{html}");
        html.split("<input ")
            .skip(1)
            .filter(|tag| tag.starts_with(r#"type="checkbox""#))
            .filter(|tag| !tag[..tag.find('>').unwrap()].contains("disabled"))
            .map(|tag| {
                let tag = &tag[..tag.find('>').unwrap()];
                assert!(tag.contains(r#"name="scope""#), "{tag}");
                let value = tag.split(r#"value=""#).nth(1).unwrap();
                let value = value[..value.find('"').unwrap()].to_string();
                (value, tag.ends_with(" checked"))
            })
            .collect()
    }

    /// Read's box: ticked, disabled, never posted.
    fn read_box(html: &str) -> bool {
        html.contains(r#"<input type="checkbox" class="flag" checked disabled>"#)
    }

    #[test]
    fn the_page_offers_three_boxes_besides_read_none_ticked() {
        let html = consent_body(&view("Claude", "claude.ai", false));
        let page = text(&shown(&html));
        assert!(
            page.starts_with("Allow claude.ai read-only access to all chats of Alice (@alice)?"),
            "{page}"
        );
        for line in [
            "Read chats and messages, and download their media. Always included.",
            "Drafts: write drafts in any of your chats for you to send. It sends nothing itself.",
            "Bots: deploy and run the bots you connect on a separate page; nothing in your chats.",
            "Write: send messages as you, react, edit and pin your messages, mark chats as \
             read, in any of your chats. Includes Drafts and Bots.",
            "In your chats it can only read: it can't send, edit or delete anything.",
        ] {
            assert!(page.contains(line), "{line}: {page}");
        }
        for not_yet in [
            "drafts-only",
            "go out at once",
            "Included in Write",
            "paste",
        ] {
            assert!(!page.contains(not_yet), "{not_yet}: {page}");
        }
        // Only Read ticked when served, whatever was asked for.
        assert!(read_box(&html), "{html}");
        assert_eq!(
            boxes(&html),
            [
                ("draft".to_string(), false),
                ("bots".to_string(), false),
                ("write".to_string(), false),
            ]
        );
        assert_eq!(html.matches(" checked").count(), 1, "{html}");
    }

    #[test]
    fn each_boxs_wording_is_in_the_page_for_css_to_show() {
        let html = consent_body(&view("Claude", "claude.ai", false));
        let all = text(&html);
        for line in [
            "In your chats it can only write drafts, which stay in your message field until \
             you send them: it can't send, react, edit or delete anything.",
            "Its messages go out at once, as you, to any chat or person it can name. Whether \
             you are asked first is up to the app. It can't delete or forward messages.",
            "It reaches a bot only after you paste that bot's token on a separate page, never \
             in the chat. What it deploys runs as the bot, not as you.",
        ] {
            assert!(all.contains(line), "{line}: {all}");
        }
        for hidden in [
            r#"<p class="muted drafts" hidden>"#,
            r#"<p class="muted writes" hidden>"#,
            r#"<p class="muted bots" hidden>"#,
            r#"<span class="drafts" hidden>drafts-only </span>"#,
        ] {
            assert!(html.contains(hidden), "{hidden}: {html}");
        }
        // Write's inclusion of Drafts and Bots is marked on both, for CSS to show.
        for scope in ["draft", "bots"] {
            let at = html
                .find(&format!(r#"<label class="scope {scope}">"#))
                .unwrap();
            let label = &html[at..at + html[at..].find("</label>").unwrap()];
            assert!(
                label.contains(r#"<span class="included" hidden> Included in Write.</span>"#),
                "{label}"
            );
        }
    }

    #[test]
    fn the_stylesheet_shows_write_including_the_others_without_script() {
        let css = include_str!("pages.css");
        for rule in [
            r#"main:has(input.flag[value="write"]:checked) span.included { display: inline;"#,
            r#"main:has(input.flag[value="write"]:checked) label.scope.draft input.flag,"#,
            r#"main:has(input.flag[value="write"]:checked) label.scope.bots input.flag {"#,
            r#"main:has(input.flag[value="write"]:checked) p.bots { display: block; }"#,
        ] {
            assert!(css.contains(rule), "{rule}");
        }
    }

    #[test]
    fn a_drafts_only_server_offers_read_and_drafts() {
        let html = consent_body(&ConsentView {
            writes: Writes::Drafts,
            ..view("Claude", "claude.ai", false)
        });
        assert!(read_box(&html), "{html}");
        assert_eq!(boxes(&html), [("draft".to_string(), false)]);
        let page = text(&shown(&html));
        assert!(!page.contains("Write:"), "{page}");
        assert!(!page.contains("Bots:"), "{page}");
        assert!(!html.contains(r#"name="scope" value="write""#), "{html}");
        assert!(!html.contains(r#"name="scope" value="bots""#), "{html}");
    }

    #[test]
    fn with_writing_turned_off_there_is_no_choice() {
        let html = consent_body(&ConsentView {
            writes: Writes::Off,
            ..view("Claude", "claude.ai", false)
        });
        let page = text(&shown(&html));
        assert!(
            page.starts_with("Allow claude.ai read-only access to all chats of Alice (@alice)?"),
            "{page}"
        );
        assert!(!html.contains(r#"name="scope""#), "{html}");
        assert!(read_box(&html), "{html}");
        for gone in ["Drafts:", "Bots:", "Write:"] {
            assert!(!page.contains(gone), "{gone}: {page}");
        }
        assert!(
            page.contains("Read chats and messages, and download their media. Always included."),
            "{page}"
        );
        assert!(
            page.contains(
                "In your chats it can only read: it can't send, edit or delete anything."
            ),
            "{page}"
        );
    }

    #[test]
    fn no_chat_picker_is_left() {
        let html = consent_body(&view("Claude", "claude.ai", false));
        for gone in [
            "consent/chats",
            r#"name="chat""#,
            r#"name="folder""#,
            r#"name="q""#,
            "send-off",
            r#"class="side""#,
        ] {
            assert!(!html.contains(gone), "{gone}: {html}");
        }
    }
}
