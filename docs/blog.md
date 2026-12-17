# The blog

`https://tgmcp.dev/blog/` (English) and `https://tgmcp.dev/ru/blog/` (Russian), published from `site/` with the landing page (`.github/workflows/pages.yml`). Static HTML, no build step: what is in `site/` is what is served.

## What a post is

A folder whose name is the post's slug, holding one `index.html`: `site/blog/<slug>/index.html`, and its translation, if any, at `site/ru/blog/<slug>/index.html` (same slug). Images for a post go in its folder. Every page links `/blog/blog.css` for its look; nothing on a blog page needs JavaScript (Umami's script is the only one).

Copy the newest post as a template. The head carries, and the check below compares:

- `<html lang>`, one `<h1>`, and the date in `<p class="meta"><time datetime="YYYY-MM-DD">`;
- `canonical` and `og:url`: the post's own address;
- `hreflang` links: the post itself, its translation (which must link back) and `x-default` (the English post);
- JSON-LD `BlogPosting`: `headline` word for word the `<h1>`, `datePublished` the `<time>`, `inLanguage` the page's `lang`, `url` the canonical address.

## Where a new post must also appear

By hand, in the same commit:

1. Its language's index (`site/blog/index.html` or `site/ru/blog/index.html`): a new `<li>` at the top of `.posts`, newest first.
2. Its language's `feed.xml`: a new `<entry>` at the top, and the feed's own `<updated>` moved to the post's date.
3. `site/sitemap.xml`: a `<url>` with `<loc>`, `<lastmod>` and the same `hreflang` links as the page.

Then:

```bash
node tests/site/blog-check.cjs
```

It fails on a post missing from any of the three, metadata that disagrees with the page, a translation that doesn't link back, a link to this site that doesn't resolve, or horizontal overflow at 320 to 1920 px.

## What goes in a post

Things that happened, from the repository: a release (from `CHANGELOG.md`), a decision (from `docs/adr/`), research (from `docs/research/`). Every claim checkable against the code, the changelog or an ADR; no features that aren't shipped, no numbers that aren't in the repo. A post in Russian is a translation written for a Russian reader, not a word-for-word copy; links to English-only pages say so ("на английском") and carry `hreflang="en"`.
