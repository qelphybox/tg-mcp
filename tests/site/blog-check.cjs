// Playwright checks for the blog in site/blog/ and site/ru/blog/ (no build step, so the
// lists a post must appear in are kept by hand, and this keeps them honest).
//
//   node tests/site/blog-check.cjs [site-dir]
//
// A post is a folder with an index.html under blog/ (English) or ru/blog/ (Russian); the
// folder name is its slug. For every post: it is linked from its language's blog index,
// it has an entry in that language's feed.xml and a <loc> in sitemap.xml; its canonical
// and og:url are its own address; its JSON-LD BlogPosting parses and agrees with the page
// (headline = h1, datePublished = the date shown, inLanguage = <html lang>); its hreflang
// links include itself and point at pages that exist and link back. Every blog page, at
// 320, 768, 1280 and 1920 px: no horizontal overflow, no console errors, no failed
// requests, no third-party request but Umami's script (stubbed), and every link to this
// site resolves. The indexes list posts newest first; the feeds parse; both landing
// pages link to their blog. Exits non-zero on any failed check.
//
// Needs Node and the `playwright` package with Chromium, as landing-check.cjs does.
'use strict';
const http = require('http');
const fs = require('fs');
const path = require('path');
const { chromium } = require('playwright');

const ROOT = path.resolve(process.argv[2] || 'site');
const SITE = 'https://tgmcp.dev';
const WIDTHS = [320, 768, 1280, 1920];
const LANGS = { en: '/blog/', ru: '/ru/blog/' };
const TYPES = { '.html': 'text/html; charset=utf-8', '.css': 'text/css; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.txt': 'text/plain; charset=utf-8', '.jpg': 'image/jpeg', '.xml': 'application/xml; charset=utf-8' };

const failures = [];
function check(ok, what) {
  console.log((ok ? 'ok   ' : 'FAIL ') + what);
  if (!ok) failures.push(what);
}

function fileFor(p) {
  if (p.endsWith('/')) p += 'index.html';
  const file = path.join(ROOT, p);
  return file.startsWith(ROOT) && fs.existsSync(file) && !fs.statSync(file).isDirectory() ? file : null;
}

function serve() {
  const server = http.createServer((req, res) => {
    const file = fileFor(decodeURIComponent(new URL(req.url, 'http://x').pathname));
    if (!file) { res.writeHead(404); return res.end(); }
    res.writeHead(200, { 'content-type': TYPES[path.extname(file)] || 'application/octet-stream' });
    fs.createReadStream(file).pipe(res);
  });
  return new Promise((r) => server.listen(0, '127.0.0.1', () => r(server)));
}

function posts(lang) {
  const dir = path.join(ROOT, LANGS[lang]);
  return fs.readdirSync(dir, { withFileTypes: true })
    .filter((d) => d.isDirectory() && fs.existsSync(path.join(dir, d.name, 'index.html')))
    .map((d) => LANGS[lang] + d.name + '/');
}

async function guard(page, origin, log) {
  page.on('console', (m) => { if (m.type() === 'error') log.errors.push(m.text()); });
  page.on('pageerror', (e) => log.errors.push(String(e)));
  page.on('requestfailed', (r) => log.failed.push(r.url() + ' ' + (r.failure() || {}).errorText));
  page.on('response', (r) => { if (r.status() >= 400) log.failed.push(r.url() + ' ' + r.status()); });
  await page.route('**/*', (route) => {
    const url = route.request().url();
    if (url.startsWith(origin)) return route.continue();
    if (url === 'https://cloud.umami.is/script.js') return route.fulfill({ status: 200, contentType: 'text/javascript', body: '' });
    log.thirdParty.push(url);
    return route.abort();
  });
}

async function widths(browser, origin, p) {
  for (const w of WIDTHS) {
    const ctx = await browser.newContext({ viewport: { width: w, height: 900 } });
    const page = await ctx.newPage();
    const log = { errors: [], failed: [], thirdParty: [] };
    await guard(page, origin, log);
    await page.goto(origin + p, { waitUntil: 'networkidle' });
    const over = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    const bad = log.errors.concat(log.failed, log.thirdParty);
    check(over <= 0 && bad.length === 0, `${p} ${w}px: no overflow (${over}), errors, failed or third-party requests ${bad.length ? JSON.stringify(bad) : ''}`);
    await ctx.close();
  }
}

// What a page says about itself, read with JavaScript off (as a crawler would).
async function facts(browser, origin, p) {
  const ctx = await browser.newContext({ javaScriptEnabled: false });
  const page = await ctx.newPage();
  await page.route('**/*', (r) => (r.request().url().startsWith(origin) ? r.continue() : r.abort()));
  await page.goto(origin + p);
  const f = await page.evaluate((SITE) => {
    const norm = (t) => (t || '').replace(/\s+/g, ' ').trim();
    const rel = (u) => (u && u.startsWith(SITE) ? u.slice(SITE.length) : u);
    const attr = (sel, a) => { const el = document.querySelector(sel); return el ? el.getAttribute(a) : null; };
    const alt = {};
    for (const l of document.querySelectorAll('link[rel="alternate"][hreflang]')) alt[l.hreflang] = rel(l.getAttribute('href'));
    let ld = null; let ldOk = true;
    for (const el of document.querySelectorAll('script[type="application/ld+json"]')) {
      try { const d = JSON.parse(el.textContent); if (d['@type'] === 'BlogPosting') ld = d; } catch (e) { ldOk = false; }
    }
    const links = Array.from(document.querySelectorAll('a[href], link[href]'))
      .map((a) => a.getAttribute('href')).filter((h) => h.startsWith('/') || h.startsWith(SITE + '/')).map(rel);
    return {
      lang: document.documentElement.lang, h1s: Array.from(document.querySelectorAll('h1')).map((h) => norm(h.textContent)),
      canonical: rel(attr('link[rel="canonical"]', 'href')), ogUrl: rel(attr('meta[property="og:url"]', 'content')),
      date: attr('.meta time', 'datetime'), alt, ld, ldOk, links,
      feed: rel(attr('link[type="application/atom+xml"]', 'href')),
      listed: Array.from(document.querySelectorAll('.posts li')).map((li) => ({ href: li.querySelector('h2 a').getAttribute('href'), date: li.querySelector('time').getAttribute('datetime') }))
    };
  }, SITE);
  await ctx.close();
  return f;
}

async function feed(browser, origin, p) {
  const page = await browser.newPage();
  const res = await page.request.get(origin + p);
  const text = await res.text();
  await page.close();
  const entries = [...text.matchAll(/<entry>[\s\S]*?<id>([^<]+)<\/id>[\s\S]*?<published>([^<]+)<\/published>[\s\S]*?<\/entry>/g)]
    .map((m) => ({ id: m[1].replace(SITE, ''), published: m[2] }));
  const updated = (text.match(/<feed[\s\S]*?<updated>([^<]+)<\/updated>/) || [])[1];
  const wellFormed = res.ok() && /^<\?xml/.test(text) && (text.match(/<entry>/g) || []).length === (text.match(/<\/entry>/g) || []).length && /<\/feed>\s*$/.test(text);
  return { wellFormed, entries, updated };
}

(async () => {
  const server = await serve();
  const origin = `http://127.0.0.1:${server.address().port}`;
  const browser = await chromium.launch();
  const sitemap = fs.readFileSync(path.join(ROOT, 'sitemap.xml'), 'utf8');
  const inSitemap = (p) => sitemap.includes(`<loc>${SITE}${p}</loc>`);
  try {
    for (const [lang, index] of Object.entries(LANGS)) {
      const list = posts(lang);
      const idx = await facts(browser, origin, index);
      const fd = await feed(browser, origin, idx.feed || index + 'feed.xml');
      check(idx.lang === lang && idx.canonical === index && idx.alt.en === LANGS.en && idx.alt.ru === LANGS.ru && idx.alt['x-default'] === LANGS.en,
        `${index}: lang ${lang}, canonical and hreflang (${JSON.stringify(idx.alt)})`);
      check(inSitemap(index), `${index}: in sitemap.xml`);
      check(fd.wellFormed, `${idx.feed}: a well-formed Atom feed`);
      const dates = idx.listed.map((l) => l.date);
      check(dates.join() === [...dates].sort().reverse().join(), `${index}: posts newest first (${dates.join(', ')})`);
      check(idx.listed.length === list.length, `${index}: lists ${idx.listed.length} posts, ${list.length} on disk`);
      check(fd.entries.length === list.length, `${idx.feed}: ${fd.entries.length} entries, ${list.length} posts on disk`);
      const newest = fd.entries.map((e) => e.published).sort().pop();
      check(!newest || (fd.updated && fd.updated >= newest), `${idx.feed}: <updated> (${fd.updated}) not before the newest post (${newest})`);
      for (const p of [index, ...list]) await widths(browser, origin, p);

      for (const p of list) {
        const f = await facts(browser, origin, p);
        const shown = idx.listed.find((l) => l.href === p);
        const entry = fd.entries.find((e) => e.id === p);
        check(f.lang === lang && f.h1s.length === 1, `${p}: lang ${f.lang}, one h1`);
        check(f.canonical === p && f.ogUrl === p, `${p}: canonical and og:url are the post (${f.canonical}, ${f.ogUrl})`);
        check(f.ldOk && f.ld && f.ld.headline === f.h1s[0] && f.ld.datePublished === f.date && f.ld.inLanguage === lang && f.ld.url === SITE + p,
          `${p}: JSON-LD BlogPosting agrees with the page`);
        check(!!shown && shown.date === f.date, `${p}: listed on ${index} with its date`);
        check(!!entry && entry.published.startsWith(f.date), `${p}: in ${idx.feed} with its date`);
        check(inSitemap(p), `${p}: in sitemap.xml`);
        check(f.alt[lang] === p && !!f.alt['x-default'], `${p}: hreflang has itself and x-default (${JSON.stringify(f.alt)})`);
        for (const [l, other] of Object.entries(f.alt)) {
          if (other === p || l === 'x-default') continue;
          const o = fileFor(other) ? await facts(browser, origin, other) : null;
          check(!!o && o.alt[lang] === p && o.alt[l] === other, `${p}: hreflang ${l} → ${other} exists and links back`);
        }
        const broken = f.links.filter((h) => !fileFor(new URL(h, SITE).pathname));
        check(broken.length === 0, `${p}: every link to this site resolves ${broken.length ? JSON.stringify(broken) : ''}`);
      }
      const broken = idx.links.filter((h) => !fileFor(new URL(h, SITE).pathname));
      check(broken.length === 0, `${index}: every link to this site resolves ${broken.length ? JSON.stringify(broken) : ''}`);
    }
    for (const [lang, index] of Object.entries(LANGS)) {
      const landing = lang === 'en' ? '/' : '/ru/';
      const f = await facts(browser, origin, landing);
      check(f.links.includes(index), `${landing} links to ${index}`);
    }
  } finally {
    await browser.close();
    server.close();
  }
  console.log(failures.length ? `\n${failures.length} check(s) failed` : '\nall checks passed');
  process.exit(failures.length ? 1 : 0);
})();
