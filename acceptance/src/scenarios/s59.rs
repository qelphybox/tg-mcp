//! `s59`: acceptance §59, the server's icon: the five files at their fixed
//! URLs, public and cached, the SVG being the site's mark; `serverInfo` names
//! them (PNG 128, PNG 256, SVG) with the website; the sign-in pages link them
//! as favicon under the same CSP.

use anyhow::{Context, Result, ensure};
use reqwest::header;
use serde_json::{Value, json};

use crate::run::{Run, Scenario};

pub const SCENARIO: Scenario = Scenario {
    id: "s59",
    title: "The server's icon: five files at fixed URLs, in serverInfo, as the sign-in pages' favicon",
    run: |run| Box::pin(s59(run)),
};

/// The mark, as the landing page serves it (the master).
const MASTER_SVG: &[u8] = include_bytes!("../../../site/favicon.svg");

/// Each file: its path, type, and pixel side (PNGs).
const FILES: [(&str, &str, Option<u32>); 5] = [
    ("/icon.svg", "image/svg+xml", None),
    ("/icon.png", "image/png", Some(128)),
    ("/icon-256.png", "image/png", Some(256)),
    ("/icon-512.png", "image/png", Some(512)),
    ("/favicon.ico", "image/png", Some(32)),
];

async fn s59(run: &mut Run) -> Result<()> {
    // 1. The files, unauthenticated and cached.
    let http = reqwest::Client::new();
    for (path, kind, side) in FILES {
        let res = http.get(run.world.server.url(path)).send().await?;
        let status = res.status();
        let content_type = header_of(&res, header::CONTENT_TYPE);
        let caching = header_of(&res, header::CACHE_CONTROL);
        let bytes = res.bytes().await?;
        ensure!(status == 200, "{path} answered {status}");
        ensure!(
            content_type == kind,
            "{path} is served as {content_type:?}, not {kind}"
        );
        ensure!(
            caching == "public, max-age=86400",
            "{path} is cached as {caching:?}"
        );
        match side {
            Some(side) => {
                let (w, h, rgba) =
                    png_header(&bytes).with_context(|| format!("{path} is not a PNG"))?;
                ensure!(
                    w == side && h == side && rgba,
                    "{path} is {w}×{h} (RGBA: {rgba}), not {side}×{side} RGBA"
                );
            }
            None => ensure!(
                bytes.as_ref() == MASTER_SVG,
                "{path} differs from site/favicon.svg"
            ),
        }
    }
    run.passed("/icon.svg, /icon.png, /icon-256.png, /icon-512.png, /favicon.ico: 200, their types, 128/256/512/32 px RGBA, cached a day; the SVG is site/favicon.svg");

    // 2. serverInfo names them.
    let session = run.login(&[]).await?;
    let info = session.initialize_result()?;
    let base = &run.world.server.base;
    let want = json!([
        { "src": format!("{base}/icon.png"), "mimeType": "image/png", "sizes": ["128x128"] },
        { "src": format!("{base}/icon-256.png"), "mimeType": "image/png", "sizes": ["256x256"] },
        { "src": format!("{base}/icon.svg"), "mimeType": "image/svg+xml", "sizes": ["any"] },
    ]);
    ensure!(
        info["serverInfo"]["icons"] == want,
        "serverInfo.icons: {}",
        info["serverInfo"]["icons"]
    );
    ensure!(
        info["serverInfo"]["websiteUrl"] == Value::String(base.clone()),
        "serverInfo.websiteUrl: {}",
        info["serverInfo"]["websiteUrl"]
    );
    run.passed("serverInfo.icons: PNG 128, PNG 256, SVG, absolute on the server's URL, in that order; websiteUrl is the server");

    // 3. The sign-in pages' favicon, under the same CSP.
    let res = http.get(run.world.server.url("/forget")).send().await?;
    let csp = header_of(&res, header::CONTENT_SECURITY_POLICY);
    let html = res.text().await?;
    for link in [
        r#"<link rel="icon" href="/icon.svg" type="image/svg+xml">"#,
        r#"<link rel="icon" href="/favicon.ico" sizes="32x32" type="image/png">"#,
    ] {
        ensure!(html.contains(link), "the page doesn't link {link}");
    }
    ensure!(
        csp.contains("img-src 'self' data:"),
        "the page's CSP: {csp:?}"
    );
    run.passed("a sign-in page links /icon.svg and /favicon.ico as icons, its CSP still img-src 'self' data:");
    Ok(())
}

fn header_of(res: &reqwest::Response, name: header::HeaderName) -> String {
    res.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// Width, height and whether it is 8-bit RGBA, from a PNG's IHDR.
fn png_header(bytes: &[u8]) -> Option<(u32, u32, bool)> {
    if bytes.len() < 26 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h, bytes[24] == 8 && bytes[25] == 6))
}
