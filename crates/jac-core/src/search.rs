use crate::config::JacConfig;
use anyhow::{anyhow, Result};
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use walkdir::WalkDir;

const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const API_UA: &str = concat!("jac-rs/", env!("CARGO_PKG_VERSION"), " (+https://jaccode.org)");
const MAX_FETCH_RAW_BYTES: usize = 2 * 1024 * 1024;
const MAX_GREP_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_GREP_FILES_SCANNED: usize = 25_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0').to_ascii_uppercase());
                out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap_or('0').to_ascii_uppercase());
            }
        }
    }
    out
}

pub fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel_semi) = s[i + 1..].find(';') {
                if rel_semi <= 12 {
                    let ent = &s[i + 1..i + 1 + rel_semi];
                    let decoded: Option<char> = match ent {
                        "amp" | "AMP" => Some('&'),
                        "lt" | "LT" => Some('<'),
                        "gt" | "GT" => Some('>'),
                        "quot" | "QUOT" => Some('"'),
                        "apos" | "#39" | "#x27" | "#X27" => Some('\''),
                        "nbsp" | "NBSP" | "#160" => Some(' '),
                        "ndash" | "#8211" => Some('–'),
                        "mdash" | "#8212" => Some('—'),
                        "hellip" | "#8230" => Some('…'),
                        "bull" | "#8226" => Some('•'),
                        "copy" => Some('©'),
                        "reg" => Some('®'),
                        "rsquo" | "lsquo" => Some('\''),
                        "rdquo" | "ldquo" => Some('"'),
                        _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                            u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                        }
                        _ if ent.starts_with('#') => {
                            ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                        }
                        _ => None,
                    };
                    if let Some(ch) = decoded {
                        out.push(ch);
                        i += 1 + rel_semi + 1;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_inline_html(fragment: &str) -> String {
    static RE_NOISE: OnceLock<Regex> = OnceLock::new();
    static RE_TAGS: OnceLock<Regex> = OnceLock::new();
    let re_noise = RE_NOISE.get_or_init(|| {
        RegexBuilder::new(r"<(style|script|svg|noscript)[^>]*>.*?</(style|script|svg|noscript)>")
            .case_insensitive(true)
            .dot_matches_new_line(true)
            .build()
            .expect("re_noise")
    });
    let re_tags = RE_TAGS.get_or_init(|| {
        RegexBuilder::new(r"<[^>]+>")
            .dot_matches_new_line(true)
            .build()
            .expect("re_tags")
    });
    let without_noise = re_noise.replace_all(fragment, " ");
    let without_tags = re_tags.replace_all(&without_noise, " ");
    let decoded = decode_html_entities(&without_tags);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn parse_startpage_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    static RE_ANCHOR: OnceLock<Regex> = OnceLock::new();
    static RE_DESC: OnceLock<Regex> = OnceLock::new();
    let re_anchor = RE_ANCHOR.get_or_init(|| {
        RegexBuilder::new(r#"<a\b([^>]*\bclass="[^"]*\bresult-link\b[^"]*"[^>]*)>(.*?)</a>"#)
            .case_insensitive(true)
            .dot_matches_new_line(true)
            .build()
            .expect("re_anchor")
    });
    let re_desc = RE_DESC.get_or_init(|| {
        RegexBuilder::new(r#"<p\b[^>]*\bclass="[^"]*\bdescription\b[^"]*"[^>]*>(.*?)</p>"#)
            .case_insensitive(true)
            .dot_matches_new_line(true)
            .build()
            .expect("re_desc")
    });
    static RE_HREF: OnceLock<Regex> = OnceLock::new();
    let re_href = RE_HREF.get_or_init(|| {
        RegexBuilder::new(r#"\bhref="([^"]+)""#)
            .case_insensitive(true)
            .build()
            .expect("re_href")
    });

    let matches: Vec<_> = re_anchor.captures_iter(html).collect();
    let mut seen_urls = HashSet::new();
    let mut out = Vec::new();

    for (idx, cap) in matches.iter().enumerate() {
        if out.len() >= max_results {
            break;
        }
        let Some(full_m) = cap.get(0) else { continue };
        let attrs = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let inner = cap.get(2).map(|m| m.as_str()).unwrap_or("");

        let Some(href_cap) = re_href.captures(attrs) else { continue };
        let raw_href = href_cap.get(1).map(|m| m.as_str()).unwrap_or("").trim();
        let url = decode_html_entities(raw_href);
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        if url.contains("startpage.com/") {
            continue;
        }
        let title = strip_inline_html(inner);
        if title.is_empty() {
            continue;
        }
        if !seen_urls.insert(url.clone()) {
            continue;
        }

        let after_start = full_m.end();
        let next_anchor_start = matches
            .get(idx + 1)
            .and_then(|nc| nc.get(0))
            .map(|nm| nm.start())
            .unwrap_or_else(|| html.len());
        let window_end = next_anchor_start.min(after_start.saturating_add(4096)).min(html.len());
        // Clamp to a valid UTF-8 boundary
        let mut safe_end = window_end;
        while safe_end > after_start && !html.is_char_boundary(safe_end) {
            safe_end -= 1;
        }
        let tail = &html[after_start..safe_end];
        let snippet = re_desc
            .captures(tail)
            .and_then(|dc| dc.get(1))
            .map(|m| strip_inline_html(m.as_str()))
            .unwrap_or_default();

        out.push(WebSearchHit {
            title,
            url,
            snippet,
        });
    }
    out
}

fn format_search_hits(query: &str, source_note: &str, hits: &[WebSearchHit]) -> String {
    let mut lines = Vec::with_capacity(hits.len() * 4 + 2);
    lines.push(format!(
        "Web search results for \"{query}\" ({} result{}{source_note}):\n",
        hits.len(),
        if hits.len() == 1 { "" } else { "s" }
    ));
    for (i, h) in hits.iter().enumerate() {
        lines.push(format!("[{}] {}", i + 1, h.title));
        lines.push(format!("    {}", h.url));
        if !h.snippet.is_empty() {
            lines.push(format!("    {}", h.snippet));
        }
    }
    lines.join("\n")
}

async fn search_brave_api(
    http: &reqwest::Client,
    api_key: &str,
    query: &str,
    max_results: usize,
) -> Option<Vec<WebSearchHit>> {
    let url = format!(
        "https://api.search.brave.com/res/v1/web/search?q={}&count={}",
        percent_encode(query),
        max_results
    );
    let resp = http
        .get(&url)
        .header("Accept", "application/json")
        .header("X-Subscription-Token", api_key)
        .header("User-Agent", API_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: Value = resp.json().await.ok()?;
    let arr = val.pointer("/web/results")?.as_array()?;
    let mut hits = Vec::new();
    for item in arr.iter().take(max_results) {
        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
        let link = item.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
        let desc = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !title.is_empty() && !link.is_empty() {
            hits.push(WebSearchHit {
                title: strip_inline_html(title),
                url: link.to_string(),
                snippet: strip_inline_html(desc),
            });
        }
    }
    if hits.is_empty() { None } else { Some(hits) }
}

async fn search_local_proxy(
    http: &reqwest::Client,
    query: &str,
    max_results: usize,
) -> Option<Vec<WebSearchHit>> {
    // Fast non-blocking check so we add <1ms overhead when search_proxy.py is not running
    tokio::time::timeout(
        Duration::from_millis(75),
        tokio::net::TcpStream::connect(("127.0.0.1", 8889)),
    )
    .await
    .ok()?
    .ok()?;

    let url = format!(
        "http://127.0.0.1:8889/?q={}&n={}",
        percent_encode(query),
        max_results
    );
    let resp = http
        .get(&url)
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: Value = resp.json().await.ok()?;
    let arr = val.get("results")?.as_array()?;
    let mut hits = Vec::new();
    for item in arr.iter().take(max_results) {
        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
        let href = item
            .get("href")
            .or_else(|| item.get("url"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let body = item
            .get("body")
            .or_else(|| item.get("snippet"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !title.is_empty() && !href.is_empty() {
            hits.push(WebSearchHit {
                title: title.to_string(),
                url: href.to_string(),
                snippet: body.to_string(),
            });
        }
    }
    if hits.is_empty() { None } else { Some(hits) }
}

async fn search_startpage(
    http: &reqwest::Client,
    query: &str,
    max_results: usize,
) -> Option<Vec<WebSearchHit>> {
    let form_body = format!(
        "query={}&cat=web&language=english",
        percent_encode(query)
    );
    let resp = http
        .post("https://www.startpage.com/sp/search")
        .header("User-Agent", BROWSER_UA)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_body)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let html = resp.text().await.ok()?;
    let hits = parse_startpage_html(&html, max_results);
    if hits.is_empty() { None } else { Some(hits) }
}

async fn search_public_apis_fallback(
    http: &reqwest::Client,
    query: &str,
    max_results: usize,
) -> Vec<WebSearchHit> {
    let enc = percent_encode(query);
    let gh_fut = async {
        let url = format!("https://api.github.com/search/repositories?q={enc}&per_page=3");
        let resp = http
            .get(&url)
            .header("User-Agent", API_UA)
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(6))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let val: Value = resp.json().await.ok()?;
        let items = val.get("items")?.as_array()?;
        let mut v = Vec::new();
        for it in items.iter().take(3) {
            let full = it.get("full_name").and_then(|x| x.as_str()).unwrap_or("");
            let html_url = it.get("html_url").and_then(|x| x.as_str()).unwrap_or("");
            let desc = it.get("description").and_then(|x| x.as_str()).unwrap_or("");
            let stars = it.get("stargazers_count").and_then(|x| x.as_u64()).unwrap_or(0);
            if !full.is_empty() && !html_url.is_empty() {
                v.push(WebSearchHit {
                    title: format!("{full} (GitHub, ★{stars})"),
                    url: html_url.to_string(),
                    snippet: desc.to_string(),
                });
            }
        }
        Some(v)
    };

    let hn_fut = async {
        let url = format!("https://hn.algolia.com/api/v1/search?query={enc}&hitsPerPage=3");
        let resp = http
            .get(&url)
            .header("User-Agent", API_UA)
            .timeout(Duration::from_secs(6))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let val: Value = resp.json().await.ok()?;
        let hits = val.get("hits")?.as_array()?;
        let mut v = Vec::new();
        for it in hits.iter().take(3) {
            let title = it.get("title").and_then(|x| x.as_str()).unwrap_or("").trim();
            let obj_id = it.get("objectID").and_then(|x| x.as_str()).unwrap_or("");
            let ext_url = it.get("url").and_then(|x| x.as_str()).unwrap_or("").trim();
            let pts = it.get("points").and_then(|x| x.as_u64()).unwrap_or(0);
            if !title.is_empty() {
                let link = if !ext_url.is_empty() {
                    ext_url.to_string()
                } else {
                    format!("https://news.ycombinator.com/item?id={obj_id}")
                };
                v.push(WebSearchHit {
                    title: title.to_string(),
                    url: link,
                    snippet: format!(
                        "Hacker News discussion ({pts} pts) — https://news.ycombinator.com/item?id={obj_id}"
                    ),
                });
            }
        }
        Some(v)
    };

    let wiki_fut = async {
        let url = format!(
            "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={enc}&format=json&srlimit=3"
        );
        let resp = http
            .get(&url)
            .header("User-Agent", API_UA)
            .timeout(Duration::from_secs(6))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let val: Value = resp.json().await.ok()?;
        let items = val.pointer("/query/search")?.as_array()?;
        let mut v = Vec::new();
        for it in items.iter().take(3) {
            let title = it.get("title").and_then(|x| x.as_str()).unwrap_or("").trim();
            let snip = it.get("snippet").and_then(|x| x.as_str()).unwrap_or("");
            if !title.is_empty() {
                let slug = title.replace(' ', "_");
                v.push(WebSearchHit {
                    title: format!("{title} — Wikipedia"),
                    url: format!("https://en.wikipedia.org/wiki/{slug}"),
                    snippet: strip_inline_html(snip),
                });
            }
        }
        Some(v)
    };

    let (gh, hn, wiki) = tokio::join!(gh_fut, hn_fut, wiki_fut);
    let mut merged = Vec::new();
    let mut seen = HashSet::new();
    for list in [gh, hn, wiki].into_iter().flatten() {
        for h in list {
            if seen.insert(h.url.clone()) {
                merged.push(h);
                if merged.len() >= max_results {
                    return merged;
                }
            }
        }
    }
    merged
}

pub async fn web_search(
    http: &reqwest::Client,
    cfg: &JacConfig,
    query: &str,
    max_results: usize,
) -> Result<String> {
    let q = query.trim();
    if q.is_empty() {
        return Err(anyhow!("Missing required non-empty 'query' parameter."));
    }
    let limit = max_results.clamp(1, 15);

    // Tier 0: Official Brave Search API if configured
    let brave_key = std::env::var("BRAVE_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            cfg.extra
                .get("braveApiKey")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
    if let Some(key) = brave_key {
        if let Some(hits) = search_brave_api(http, &key, q, limit).await {
            return Ok(format_search_hits(q, "", &hits));
        }
    }

    // Tier 1: Opportunistic local search_proxy.py (:8889) if running
    if let Some(hits) = search_local_proxy(http, q, limit).await {
        return Ok(format_search_hits(q, "", &hits));
    }

    // Tier 2: Native Startpage web search (zero-daemon, clean HTTP 200)
    if let Some(hits) = search_startpage(http, q, limit).await {
        return Ok(format_search_hits(q, "", &hits));
    }

    // Tier 3: Public JSON API fallback (GitHub + Hacker News + Wikipedia)
    let fallback_hits = search_public_apis_fallback(http, q, limit).await;
    if !fallback_hits.is_empty() {
        return Ok(format_search_hits(q, " via public APIs", &fallback_hits));
    }

    Ok(format!("No web search results found for \"{q}\"."))
}

pub fn html_to_readable_text(html: &str) -> (Option<String>, String) {
    static RE_TITLE: OnceLock<Regex> = OnceLock::new();
    static RE_DROP_BLOCKS: OnceLock<Regex> = OnceLock::new();
    static RE_DROP_CHROME: OnceLock<Regex> = OnceLock::new();
    static RE_COMMENTS: OnceLock<Regex> = OnceLock::new();
    static RE_MAIN: OnceLock<Regex> = OnceLock::new();
    static RE_HEADING: OnceLock<Regex> = OnceLock::new();
    static RE_PRE: OnceLock<Regex> = OnceLock::new();
    static RE_LI: OnceLock<Regex> = OnceLock::new();
    static RE_LINK: OnceLock<Regex> = OnceLock::new();
    static RE_BLOCK_BREAK: OnceLock<Regex> = OnceLock::new();
    static RE_CELL: OnceLock<Regex> = OnceLock::new();
    static RE_TAGS: OnceLock<Regex> = OnceLock::new();

    let re_title = RE_TITLE.get_or_init(|| {
        RegexBuilder::new(r"<title[^>]*>(.*?)</title>")
            .case_insensitive(true)
            .dot_matches_new_line(true)
            .build()
            .expect("re_title")
    });
    let title = re_title
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| strip_inline_html(m.as_str()))
        .filter(|s| !s.is_empty());

    let re_comments = RE_COMMENTS.get_or_init(|| {
        RegexBuilder::new(r"<!--.*?-->")
            .dot_matches_new_line(true)
            .build()
            .expect("re_comments")
    });
    let re_drop_blocks = RE_DROP_BLOCKS.get_or_init(|| {
        RegexBuilder::new(
            r"<(script|style|noscript|svg|template|iframe|canvas|head)\b[^>]*>.*?</(script|style|noscript|svg|template|iframe|canvas|head)>",
        )
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .build()
        .expect("re_drop_blocks")
    });
    let re_drop_chrome = RE_DROP_CHROME.get_or_init(|| {
        RegexBuilder::new(r"<(nav|footer)\b[^>]*>.*?</(nav|footer)>")
            .case_insensitive(true)
            .dot_matches_new_line(true)
            .build()
            .expect("re_drop_chrome")
    });

    let cleaned = re_comments.replace_all(html, "");
    let cleaned = re_drop_blocks.replace_all(&cleaned, "\n");

    // Prefer <main> or <article> when substantial, otherwise strip nav/footer chrome from full body
    let re_main = RE_MAIN.get_or_init(|| {
        RegexBuilder::new(r"<(main|article)\b[^>]*>(.*?)</(main|article)>")
            .case_insensitive(true)
            .dot_matches_new_line(true)
            .build()
            .expect("re_main")
    });

    let convert_fragment = |frag: &str| -> String {
        let re_pre = RE_PRE.get_or_init(|| {
            RegexBuilder::new(r"<pre\b[^>]*>(.*?)</pre>")
                .case_insensitive(true)
                .dot_matches_new_line(true)
                .build()
                .expect("re_pre")
        });
        let re_heading = RE_HEADING.get_or_init(|| {
            RegexBuilder::new(r"<h([1-6])\b[^>]*>(.*?)</h[1-6]>")
                .case_insensitive(true)
                .dot_matches_new_line(true)
                .build()
                .expect("re_heading")
        });
        let re_li = RE_LI.get_or_init(|| {
            RegexBuilder::new(r"<li\b[^>]*>")
                .case_insensitive(true)
                .build()
                .expect("re_li")
        });
        let re_link = RE_LINK.get_or_init(|| {
            RegexBuilder::new(r#"<a\b[^>]*\bhref="([^"]+)"[^>]*>(.*?)</a>"#)
                .case_insensitive(true)
                .dot_matches_new_line(true)
                .build()
                .expect("re_link")
        });
        let re_block_break = RE_BLOCK_BREAK.get_or_init(|| {
            RegexBuilder::new(
                r"</?(p|div|section|article|blockquote|tr|ul|ol|dl|dt|dd|header|hr|br|table)\b[^>]*>",
            )
            .case_insensitive(true)
            .build()
            .expect("re_block_break")
        });
        let re_cell = RE_CELL.get_or_init(|| {
            RegexBuilder::new(r"</?(td|th)\b[^>]*>")
                .case_insensitive(true)
                .build()
                .expect("re_cell")
        });
        let re_tags = RE_TAGS.get_or_init(|| {
            RegexBuilder::new(r"<[^>]+>")
                .dot_matches_new_line(true)
                .build()
                .expect("re_tags")
        });

        let s = re_pre.replace_all(frag, |caps: &regex::Captures| {
            let inner = re_tags.replace_all(&caps[1], "");
            let dec = decode_html_entities(&inner);
            format!("\n```\n{}\n```\n", dec.trim())
        });
        let s = re_heading.replace_all(&s, |caps: &regex::Captures| {
            let lvl: usize = caps[1].parse().unwrap_or(2);
            let hashes = "#".repeat(lvl.clamp(1, 6));
            let txt = strip_inline_html(&caps[2]);
            if txt.is_empty() {
                String::new()
            } else {
                format!("\n\n{hashes} {txt}\n")
            }
        });
        let s = re_link.replace_all(&s, |caps: &regex::Captures| {
            let href = decode_html_entities(caps[1].trim());
            let label = strip_inline_html(&caps[2]);
            if label.is_empty() {
                String::new()
            } else if (href.starts_with("http://") || href.starts_with("https://"))
                && href.len() <= 140
                && label != href
            {
                format!("[{label}]({href})")
            } else {
                label
            }
        });
        let s = re_li.replace_all(&s, "\n- ");
        let s = re_cell.replace_all(&s, " | ");
        let s = re_block_break.replace_all(&s, "\n");
        let s = re_tags.replace_all(&s, "");
        let decoded = decode_html_entities(&s);

        // Normalize lines while keeping fenced code indentation intact
        let mut out_lines: Vec<String> = Vec::new();
        let mut in_fence = false;
        let mut blank_run = 0usize;
        for raw_line in decoded.lines() {
            let trimmed_start = raw_line.trim_start();
            if trimmed_start.starts_with("```") {
                in_fence = !in_fence;
                blank_run = 0;
                out_lines.push("```".to_string());
                continue;
            }
            if in_fence {
                out_lines.push(raw_line.trim_end().to_string());
                continue;
            }
            let compact = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
            if compact.is_empty() {
                blank_run += 1;
                if blank_run <= 1 && !out_lines.is_empty() {
                    out_lines.push(String::new());
                }
            } else {
                blank_run = 0;
                out_lines.push(compact);
            }
        }
        out_lines.join("\n").trim().to_string()
    };

    let without_chrome = re_drop_chrome.replace_all(&cleaned, "\n");
    let full_text = convert_fragment(&without_chrome);

    if let Some(mc) = re_main.captures(&without_chrome) {
        if let Some(inner) = mc.get(2) {
            let main_text = convert_fragment(inner.as_str());
            if main_text.len() >= 320 && main_text.len() * 4 >= full_text.len() {
                return (title, main_text);
            }
        }
    }

    (title, full_text)
}

pub async fn fetch_url(http: &reqwest::Client, url: &str, max_chars: usize) -> Result<String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(anyhow!(
            "Invalid URL '{trimmed}': only http:// and https:// URLs are supported."
        ));
    }
    if lower.contains("169.254.169.254") || lower.contains("metadata.google.internal") {
        return Err(anyhow!("Blocked cloud link-local metadata address."));
    }
    let char_cap = max_chars.clamp(500, 40_000);

    let mut resp = http
        .get(trimmed)
        .header("User-Agent", BROWSER_UA)
        .header(
            "Accept",
            "text/markdown,text/plain;q=0.95,text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.5",
        )
        .header("Accept-Language", "en-US,en;q=0.9")
        .timeout(Duration::from_secs(15))
        .send()
        .await?;

    let status = resp.status();
    let final_url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("text/plain")
        .to_ascii_lowercase();

    if content_type.contains("application/pdf") {
        return Ok(format!(
            "URL: {final_url} (HTTP {status}, {content_type})\nBinary PDF document detected — use `jac__open_datasheet` or download to disk to inspect PDF pages."
        ));
    }
    if content_type.starts_with("image/")
        || content_type.starts_with("audio/")
        || content_type.starts_with("video/")
        || content_type.contains("application/octet-stream")
        || content_type.contains("application/zip")
    {
        return Ok(format!(
            "URL: {final_url} (HTTP {status}, {content_type})\nBinary media/archive payload skipped."
        ));
    }

    let mut buf = Vec::with_capacity(64 * 1024);
    let mut raw_truncated = false;
    while let Some(chunk) = resp.chunk().await? {
        let rem = MAX_FETCH_RAW_BYTES.saturating_sub(buf.len());
        if chunk.len() > rem {
            buf.extend_from_slice(&chunk[..rem]);
            raw_truncated = true;
            break;
        }
        buf.extend_from_slice(&chunk);
    }

    let probe_len = buf.len().min(1024);
    if buf[..probe_len].contains(&0) {
        return Ok(format!(
            "URL: {final_url} (HTTP {status}, {content_type}, {} bytes)\nBinary content detected (contains NUL bytes) — skipped text decoding.",
            buf.len()
        ));
    }

    let raw_text = String::from_utf8_lossy(&buf);
    let raw_has_cf_marker = raw_text.contains("__cf_chl_opt")
        || raw_text.contains("cf-browser-verification")
        || raw_text.contains("Enable JavaScript and cookies to continue");
    let is_json = content_type.contains("application/json") || content_type.contains("+json");
    let is_html = content_type.contains("text/html")
        || content_type.contains("application/xhtml")
        || (!is_json && {
            let head = raw_text.trim_start();
            head.len() >= 15
                && (head[..15].eq_ignore_ascii_case("<!doctype html>")
                    || head[..5].eq_ignore_ascii_case("<html"))
        });

    let (title_opt, body_text) = if is_json {
        let formatted = serde_json::from_str::<Value>(&raw_text)
            .ok()
            .and_then(|v| serde_json::to_string_pretty(&v).ok())
            .unwrap_or_else(|| raw_text.into_owned());
        (None, formatted)
    } else if is_html {
        html_to_readable_text(&raw_text)
    } else {
        (None, raw_text.into_owned())
    };

    let mut header = format!("URL: {final_url} (HTTP {status}, {content_type})");
    if let Some(ref t) = title_opt {
        header.push_str(&format!("\nTitle: {t}"));
    }
    header.push_str("\n\n");

    let total_chars = body_text.chars().count();
    let clipped: String = body_text.chars().take(char_cap).collect();
    let mut out = header;
    out.push_str(&clipped);
    if total_chars > char_cap || raw_truncated {
        out.push_str(&format!(
            "\n\n...[truncated at {char_cap} chars of {total_chars} total]"
        ));
    }
    if !status.is_success() {
        let code = status.as_u16();
        if matches!(code, 403 | 429 | 503) {
            let title_lc = title_opt
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_bot_wall = title_lc.contains("just a moment")
                || title_lc.contains("attention required")
                || title_lc.contains("access denied")
                || raw_has_cf_marker;
            if is_bot_wall {
                let host = reqwest::Url::parse(&final_url)
                    .ok()
                    .and_then(|u| u.host_str().map(|s| s.to_string()))
                    .unwrap_or_else(|| "this site".to_string());
                return Err(anyhow!(
                    "HTTP {status} on {final_url} — {host} returned an interactive bot/Cloudflare challenge page. Do NOT retry other URLs on {host} with `jac__fetch_url`; use `jac__web_search` snippets or fetch an alternative non-gated source instead."
                ));
            }
        }
        return Err(anyhow!("{out}"));
    }
    Ok(out)
}

pub fn should_skip_search_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "target"
            | "node_modules"
            | "__pycache__"
            | ".venv"
            | "venv"
            | "venvs"
            | "site-packages"
            | ".cache"
            | ".npm"
            | ".cargo"
            | ".rustup"
            | ".local"
            | ".next"
            | ".nuxt"
            | "dist"
            | "build"
            | "out"
            | "CMakeFiles"
            | "WindowsArchive"
    )
}

fn is_binary_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "gguf"
            | "safetensors"
            | "strata"
            | "q4iq"
            | "pt"
            | "pth"
            | "onnx"
            | "bin"
            | "elf"
            | "hex"
            | "o"
            | "obj"
            | "a"
            | "lib"
            | "so"
            | "dylib"
            | "dll"
            | "exe"
            | "pdb"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "pdf"
            | "zip"
            | "tar"
            | "gz"
            | "xz"
            | "zst"
            | "7z"
            | "mp3"
            | "mp4"
            | "wav"
            | "ogg"
            | "webm"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "idx"
            | "pyc"
            | "class"
    )
}

fn compile_glob_regex(glob: &str) -> Option<Regex> {
    let g = glob.trim();
    if g.is_empty() {
        return None;
    }
    let mut rx = String::from("^");
    let chars: Vec<char> = g.chars().collect();
    let mut i = 0;
    let mut in_brace = false;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    rx.push_str(".*");
                    i += 2;
                    continue;
                }
                rx.push_str("[^/]*");
            }
            '?' => rx.push_str("[^/]"),
            '{' => {
                in_brace = true;
                rx.push('(');
            }
            '}' if in_brace => {
                in_brace = false;
                rx.push(')');
            }
            ',' if in_brace => rx.push('|'),
            '.' | '+' | '(' | ')' | '[' | ']' | '^' | '$' | '|' | '\\' => {
                rx.push('\\');
                rx.push(chars[i]);
            }
            c => rx.push(c),
        }
        i += 1;
    }
    rx.push('$');
    RegexBuilder::new(&rx).case_insensitive(cfg!(windows)).build().ok()
}

fn grep_single_file(
    file_path: &Path,
    display_root: &Path,
    re: &Regex,
    max_results: usize,
    hits: &mut Vec<String>,
    matched_files: &mut usize,
    hit_cap: &mut bool,
) {
    if is_binary_extension(file_path) {
        return;
    }
    let Ok(meta) = std::fs::metadata(file_path) else {
        return;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_GREP_FILE_BYTES {
        return;
    }
    let Ok(mut f) = std::fs::File::open(file_path) else {
        return;
    };
    let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    if f.read_to_end(&mut buf).is_err() {
        return;
    }
    let probe = buf.len().min(1024);
    if buf[..probe].contains(&0) {
        return;
    }
    let text = String::from_utf8_lossy(&buf);
    if !re.is_match(&text) {
        return;
    }
    let rel = file_path
        .strip_prefix(display_root)
        .unwrap_or(file_path)
        .display()
        .to_string()
        .replace('\\', "/");

    let mut file_had_hit = false;
    for (idx, line) in text.lines().enumerate() {
        if re.is_match(line) {
            if hits.len() >= max_results {
                *hit_cap = true;
                break;
            }
            if !file_had_hit {
                file_had_hit = true;
                *matched_files += 1;
            }
            let trimmed = line.trim();
            let clipped: String = if trimmed.chars().count() > 220 {
                let head: String = trimmed.chars().take(220).collect();
                format!("{head}…")
            } else {
                trimmed.to_string()
            };
            hits.push(format!("{rel}:{}: {clipped}", idx + 1));
        }
    }
}

pub fn workspace_grep(
    cwd: &Path,
    pattern: &str,
    sub_path: Option<&str>,
    file_glob: Option<&str>,
    case_insensitive: bool,
    literal: bool,
    max_results: usize,
) -> Result<String> {
    if pattern.is_empty() {
        return Err(anyhow!("Missing required non-empty 'pattern' parameter."));
    }
    let limit = max_results.clamp(1, 200);

    let (re, literal_fallback_note) = if literal {
        let r = RegexBuilder::new(&regex::escape(pattern))
            .case_insensitive(case_insensitive)
            .build()?;
        (r, false)
    } else {
        match RegexBuilder::new(pattern)
            .case_insensitive(case_insensitive)
            .build()
        {
            Ok(r) => (r, false),
            Err(_) => {
                let r = RegexBuilder::new(&regex::escape(pattern))
                    .case_insensitive(case_insensitive)
                    .build()?;
                (r, true)
            }
        }
    };

    let glob_re = file_glob.and_then(compile_glob_regex);
    let glob_matches_path = |p: &Path, root: &Path| -> bool {
        let Some(ref gre) = glob_re else {
            return true;
        };
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if gre.is_match(fname) {
            return true;
        }
        let rel = p
            .strip_prefix(root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/");
        gre.is_match(&rel)
    };

    let target: PathBuf = match sub_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sp) => {
            let p = Path::new(sp);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        }
        None => cwd.to_path_buf(),
    };

    if !target.exists() {
        return Err(anyhow!("Search path does not exist: {}", target.display()));
    }

    let mut hits = Vec::new();
    let mut matched_files = 0usize;
    let mut hit_cap = false;
    let mut files_scanned = 0usize;

    if target.is_file() {
        let root = target.parent().unwrap_or(cwd);
        grep_single_file(
            &target,
            root,
            &re,
            limit,
            &mut hits,
            &mut matched_files,
            &mut hit_cap,
        );
    } else {
        let display_root = if target.starts_with(cwd) {
            cwd
        } else {
            target.as_path()
        };
        let walker = WalkDir::new(&target)
            .max_depth(12)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                if e.file_type().is_dir() {
                    if name.starts_with('.') && name != ".github" {
                        return false;
                    }
                    return !should_skip_search_dir(&name);
                }
                true
            });

        for entry in walker.flatten() {
            if hit_cap || files_scanned >= MAX_GREP_FILES_SCANNED {
                break;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path();
            if !glob_matches_path(p, display_root) {
                continue;
            }
            files_scanned += 1;
            grep_single_file(
                p,
                display_root,
                &re,
                limit,
                &mut hits,
                &mut matched_files,
                &mut hit_cap,
            );
        }
    }

    if hits.is_empty() {
        return Ok(format!(
            "No matches for '{}' in {} ({} files scanned).",
            pattern,
            target.display(),
            files_scanned.max(1)
        ));
    }

    let mut footer = format!(
        "\n— {} match{} across {} file{}",
        hits.len(),
        if hits.len() == 1 { "" } else { "es" },
        matched_files,
        if matched_files == 1 { "" } else { "s" }
    );
    if hit_cap {
        footer.push_str(&format!(
            " (cap of {limit} reached; narrow with `path` or `glob`)"
        ));
    }
    if literal_fallback_note {
        footer.push_str(" [invalid regex syntax auto-matched as literal]");
    }
    hits.push(footer);
    Ok(hits.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startpage_parser_strips_inline_css_and_extracts_snippets() {
        let sample = r#"
        <html><body>
        <a class="result-title result-link css-11za2kn" href="https://github.com/teee000/Roll-JEPA" target="_blank">
            <style data-emotion="css 1mz1tw">.css-1mz1tw{color:#2E39B3;}</style>
            <h2 class="wgl-title css-1mz1tw">Roll-JEPA achieves 96.7% &amp; mm precision - GitHub</h2>
        </a>
        <style>.css-2pmifb{font-size:14px;}</style>
        <p class="description css-2pmifb">3 days ago <b>...</b> <b>Roll</b>-<b>JEPA</b> deployed by <b>Tianjin University</b>.</p>
        <a class="result-link" href="https://www.startpage.com/en/about">Internal link ignored</a>
        <a class="result-title result-link" href="https://www.microchip.com/en-us/product/pic32cm5164jh01048">
            <h2>PIC32CM5164JH01048 - Microchip</h2>
        </a>
        <p class="description">32-bit ARM Cortex-M0+ MCU with 2x CAN-FD &amp; 5V tolerant I/O.</p>
        </body></html>
        "#;
        let hits = parse_startpage_html(sample, 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0].title,
            "Roll-JEPA achieves 96.7% & mm precision - GitHub"
        );
        assert_eq!(hits[0].url, "https://github.com/teee000/Roll-JEPA");
        assert!(hits[0].snippet.contains("Tianjin University"));
        assert!(!hits[0].title.contains("css-1mz1tw"));
        assert_eq!(hits[1].title, "PIC32CM5164JH01048 - Microchip");
        assert!(hits[1].snippet.contains("2x CAN-FD & 5V"));
    }

    #[test]
    fn html_to_readable_preserves_headings_links_code_and_strips_scripts() {
        let html = r#"
        <!doctype html>
        <html>
        <head><title>Roll-JEPA &mdash; World Model</title><style>body{margin:0}</style></head>
        <body>
            <nav><a href="/home">Home</a></nav>
            <main>
                <h1>Roll-JEPA Overview</h1>
                <p>Achieves <b>96.7%</b> across 40 LIBERO tasks. See <a href="https://arxiv.org/abs/2612.00001">the paper</a>.</p>
                <ul><li>Millimeter precision</li><li>Joint training</li></ul>
                <pre><code>cargo test --release
echo "ok &amp; clean"</code></pre>
            </main>
            <script>alert("noise");</script>
            <footer>Copyright 2026</footer>
        </body>
        </html>
        "#;
        let (title, body) = html_to_readable_text(html);
        assert_eq!(title.as_deref(), Some("Roll-JEPA — World Model"));
        assert!(body.contains("# Roll-JEPA Overview"));
        assert!(body.contains("[the paper](https://arxiv.org/abs/2612.00001)"));
        assert!(body.contains("- Millimeter precision"));
        assert!(body.contains("echo \"ok & clean\""));
        assert!(!body.contains("alert("));
        assert!(!body.contains("Copyright 2026"));
    }

    #[test]
    fn workspace_grep_respects_globs_skips_binaries_and_handles_bad_regex() {
        let tmp = std::env::temp_dir().join(format!("jac_grep_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::create_dir_all(tmp.join("target")).unwrap();
        std::fs::write(
            tmp.join("src/lib.rs"),
            "pub fn init_can_fd(baud: u32) {\n    println!(\"CAN-FD ready\");\n}\n",
        )
        .unwrap();
        std::fs::write(tmp.join("src/notes.md"), "CAN-FD notes here\n").unwrap();
        // Should be skipped (inside target/)
        std::fs::write(tmp.join("target/junk.rs"), "init_can_fd(0);\n").unwrap();
        // Should be skipped (binary NUL byte)
        std::fs::write(tmp.join("src/blob.dat"), b"init_can_fd\x00binary").unwrap();

        let res_rs = workspace_grep(&tmp, "can-fd", None, Some("*.rs"), true, false, 50).unwrap();
        assert!(res_rs.contains("src/lib.rs:2:"));
        assert!(!res_rs.contains("notes.md"));
        assert!(!res_rs.contains("target/junk.rs"));

        // Unclosed paren auto-falls back to literal instead of failing
        let res_lit = workspace_grep(&tmp, "init_can_fd(", None, None, false, false, 50).unwrap();
        assert!(res_lit.contains("src/lib.rs:1:"));
        assert!(!res_lit.contains("blob.dat"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
