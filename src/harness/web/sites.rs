//! Site-specific structured scrapers, `llms.txt` discovery, and optional SPA
//! reader fallbacks (inspired by `oh-my-pi`'s `web/scrapers/`).
//!
//! Every handler uses safe public HTTP endpoints (never shelling out) and falls
//! back cleanly to the general HTML-to-Markdown extractor on any non-200 or
//! unexpected payload.

use crate::harness::registry::ToolContext;
use crate::harness::web::html::{decode_html_entities, html_to_markdown, strip_html_text};
use crate::harness::web::{
    FetchPolicy, WebRuntimeConfig, http_get_safe, http_post_json_safe, is_probably_binary,
};
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Url;
use serde_json::{Value, json};

/// Result produced by a site-specific handler.
pub struct SiteFetchOutput {
    pub final_url: String,
    pub content: String,
    pub source_tag: &'static str,
}

/// Attempts a site-specific structured fetch for known developer, reference,
/// package-registry, and community sites. Returns `None` if no handler matches
/// or if the structured endpoint fails (letting the caller fall back to normal
/// HTML fetching).
pub(super) async fn try_special_site_fetch(
    url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);

    if host == "github.com" {
        return fetch_github(url, ctx, policy).await;
    }
    if matches!(host, "reddit.com" | "old.reddit.com" | "np.reddit.com") {
        return fetch_reddit(url, ctx, policy).await;
    }
    if host.ends_with(".wikipedia.org") && url.path().starts_with("/wiki/") {
        return fetch_wikipedia(url, ctx, policy).await;
    }
    if host == "arxiv.org" {
        return fetch_arxiv(url, ctx, policy).await;
    }
    if host == "crates.io" {
        return fetch_crates_io(url, ctx, policy).await;
    }
    if host == "npmjs.com" {
        return fetch_npm(url, ctx, policy).await;
    }
    if host == "pypi.org" {
        return fetch_pypi(url, ctx, policy).await;
    }
    if host == "news.ycombinator.com" {
        return fetch_hacker_news(url, ctx, policy).await;
    }
    if matches!(
        host,
        "stackoverflow.com" | "serverfault.com" | "superuser.com" | "askubuntu.com"
    ) {
        return fetch_stackexchange(url, host, ctx, policy).await;
    }
    if matches!(host, "youtube.com" | "m.youtube.com" | "youtu.be") {
        return fetch_youtube(url, ctx, policy).await;
    }
    None
}

// ===== GitHub =====

fn code_fence_lang_from_path(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "ts" => "ts",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "py" => "python",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" => "cpp",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "rb" => "ruby",
        "php" => "php",
        "cs" => "csharp",
        "sh" | "bash" | "zsh" => "bash",
        "ps1" => "powershell",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "json" => "json",
        "xml" => "xml",
        "html" | "htm" => "html",
        "css" => "css",
        "sql" => "sql",
        "md" | "markdown" => "markdown",
        _ => "",
    }
}

async fn fetch_github(
    url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 {
        return None;
    }
    let owner = segs[0];
    let repo = segs[1];
    // Skip GitHub meta routes.
    if matches!(
        owner,
        "settings" | "orgs" | "topics" | "explore" | "marketplace" | "search" | "login" | "signup"
    ) {
        return None;
    }

    // 1. Blob URL: github.com/{owner}/{repo}/blob/{ref}/{path...}
    if segs.len() >= 5 && segs[2] == "blob" {
        let git_ref = segs[3];
        let file_path = segs[4..].join("/");
        let raw_url = Url::parse(&format!(
            "https://raw.githubusercontent.com/{owner}/{repo}/{git_ref}/{file_path}"
        ))
        .ok()?;
        let resp = http_get_safe(&raw_url, "text/plain, */*", &[], ctx, policy)
            .await
            .ok()?;
        if resp.status != 200 || is_probably_binary(&resp.content_type, &resp.body) {
            return None;
        }
        let body = String::from_utf8_lossy(&resp.body);
        let lang = code_fence_lang_from_path(&file_path);
        let lines = body.lines().count();
        let content = format!(
            "# {owner}/{repo}: `{file_path}`\nURL: {url}\nRaw: {raw_url} ({lines} lines)\n\n```{lang}\n{body}\n```"
        );
        return Some(SiteFetchOutput {
            final_url: url.to_string(),
            content,
            source_tag: "github-raw",
        });
    }

    // 2. Issue or Pull Request: github.com/{owner}/{repo}/(issues|pull)/{number}
    if segs.len() == 4
        && matches!(segs[2], "issues" | "pull")
        && let Ok(num) = segs[3].parse::<u64>()
    {
        let api_url = Url::parse(&format!(
            "https://api.github.com/repos/{owner}/{repo}/issues/{num}"
        ))
        .ok()?;
        let resp = http_get_safe(
            &api_url,
            "application/vnd.github+json",
            &[("X-GitHub-Api-Version", "2022-11-28")],
            ctx,
            policy,
        )
        .await
        .ok()?;
        if resp.status != 200 {
            return None;
        }
        let issue: Value = serde_json::from_slice(&resp.body).ok()?;
        let comments = if issue.get("comments").and_then(Value::as_u64).unwrap_or(0) > 0 {
            if let Ok(c_url) = Url::parse(&format!(
                "https://api.github.com/repos/{owner}/{repo}/issues/{num}/comments?per_page=15"
            )) && let Ok(c_resp) = http_get_safe(
                &c_url,
                "application/vnd.github+json",
                &[("X-GitHub-Api-Version", "2022-11-28")],
                ctx,
                policy,
            )
            .await
                && c_resp.status == 200
            {
                serde_json::from_slice::<Vec<Value>>(&c_resp.body).unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let content = format_github_issue_markdown(owner, repo, &issue, &comments, url.as_str());
        return Some(SiteFetchOutput {
            final_url: url.to_string(),
            content,
            source_tag: "github-api",
        });
    }

    // 3. Repository root: github.com/{owner}/{repo}
    if segs.len() == 2 {
        let api_url = Url::parse(&format!("https://api.github.com/repos/{owner}/{repo}")).ok()?;
        let resp = http_get_safe(
            &api_url,
            "application/vnd.github+json",
            &[("X-GitHub-Api-Version", "2022-11-28")],
            ctx,
            policy,
        )
        .await
        .ok()?;
        if resp.status != 200 {
            return None;
        }
        let meta: Value = serde_json::from_slice(&resp.body).ok()?;
        let default_branch = meta
            .get("default_branch")
            .and_then(Value::as_str)
            .unwrap_or("main");
        let readme = {
            let mut found = None;
            for name in ["README.md", "readme.md", "README.MD"] {
                if let Ok(r_url) = Url::parse(&format!(
                    "https://raw.githubusercontent.com/{owner}/{repo}/{default_branch}/{name}"
                )) && let Ok(r_resp) =
                    http_get_safe(&r_url, "text/markdown, text/plain", &[], ctx, policy).await
                    && r_resp.status == 200
                    && !r_resp.body.is_empty()
                {
                    found = Some(String::from_utf8_lossy(&r_resp.body).into_owned());
                    break;
                }
            }
            found
        };
        let content = format_github_repo_markdown(&meta, readme.as_deref(), url.as_str());
        return Some(SiteFetchOutput {
            final_url: url.to_string(),
            content,
            source_tag: "github-api",
        });
    }

    None
}

pub(crate) fn format_github_repo_markdown(meta: &Value, readme: Option<&str>, url: &str) -> String {
    let full_name = meta
        .get("full_name")
        .and_then(Value::as_str)
        .unwrap_or("GitHub Repository");
    let desc = meta
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let stars = meta
        .get("stargazers_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let forks = meta.get("forks_count").and_then(Value::as_u64).unwrap_or(0);
    let lang = meta.get("language").and_then(Value::as_str).unwrap_or("");
    let license = meta
        .get("license")
        .and_then(|l| l.get("spdx_id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let homepage = meta
        .get("homepage")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let topics: Vec<&str> = meta
        .get("topics")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let mut out = format!("# {full_name}\nURL: {url}\n");
    let mut stats = vec![format!("Stars: {stars}"), format!("Forks: {forks}")];
    if !lang.is_empty() {
        stats.push(format!("Language: {lang}"));
    }
    if !license.is_empty() && license != "NOASSERTION" {
        stats.push(format!("License: {license}"));
    }
    out.push_str(&stats.join(" | "));
    out.push('\n');
    if let Some(hp) = homepage {
        out.push_str(&format!("Homepage: {hp}\n"));
    }
    if !topics.is_empty() {
        out.push_str(&format!("Topics: {}\n", topics.join(", ")));
    }
    if !desc.is_empty() {
        out.push_str(&format!("\n{desc}\n"));
    }
    if let Some(rm) = readme.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n## README\n\n{rm}"));
    }
    out.trim().to_string()
}

pub(crate) fn format_github_issue_markdown(
    owner: &str,
    repo: &str,
    issue: &Value,
    comments: &[Value],
    url: &str,
) -> String {
    let num = issue.get("number").and_then(Value::as_u64).unwrap_or(0);
    let title = issue
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Issue");
    let state = issue.get("state").and_then(Value::as_str).unwrap_or("");
    let author = issue
        .get("user")
        .and_then(|u| u.get("login"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let created = issue
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("");
    let labels: Vec<&str> = issue
        .get("labels")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|l| l.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    let body = issue
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let mut out = format!(
        "# {owner}/{repo} #{num}: {title}\nURL: {url}\nState: {state} | Author: @{author} | Created: {created}\n"
    );
    if !labels.is_empty() {
        out.push_str(&format!("Labels: {}\n", labels.join(", ")));
    }
    if !body.is_empty() {
        out.push_str(&format!("\n{body}\n"));
    }
    if !comments.is_empty() {
        out.push_str("\n## Comments\n");
        for c in comments {
            let user = c
                .get("user")
                .and_then(|u| u.get("login"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let dt = c.get("created_at").and_then(Value::as_str).unwrap_or("");
            let cbody = c.get("body").and_then(Value::as_str).unwrap_or("").trim();
            if !cbody.is_empty() {
                out.push_str(&format!("\n### @{user} ({dt})\n{cbody}\n"));
            }
        }
    }
    out.trim().to_string()
}

// ===== Reddit =====

async fn fetch_reddit(
    url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    if !url.path().contains("/comments/") {
        return None;
    }
    let clean_path = url.path().trim_end_matches('/');
    let json_url = Url::parse(&format!(
        "https://www.reddit.com{clean_path}.json?limit=20&depth=3&raw_json=1"
    ))
    .ok()?;
    let resp = http_get_safe(&json_url, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if resp.status != 200 {
        return None;
    }
    let val: Value = serde_json::from_slice(&resp.body).ok()?;
    let content = format_reddit_thread_markdown(&val, url.as_str())?;
    Some(SiteFetchOutput {
        final_url: url.to_string(),
        content,
        source_tag: "reddit-json",
    })
}

pub(crate) fn format_reddit_thread_markdown(val: &Value, url: &str) -> Option<String> {
    let arr = val.as_array()?;
    let post = arr
        .first()?
        .get("data")?
        .get("children")?
        .as_array()?
        .first()?
        .get("data")?;

    let title = post
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Reddit Post");
    let sub = post
        .get("subreddit_name_prefixed")
        .and_then(Value::as_str)
        .unwrap_or("r/reddit");
    let author = post
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let score = post.get("score").and_then(Value::as_i64).unwrap_or(0);
    let num_comments = post
        .get("num_comments")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let selftext = post
        .get("selftext")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let link_url = post
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.contains("reddit.com/r/"));

    let mut out = format!(
        "# {title}\nURL: {url}\n{sub} | u/{author} | Score: {score} | Comments: {num_comments}\n"
    );
    if let Some(ext) = link_url {
        out.push_str(&format!("Linked URL: {ext}\n"));
    }
    if !selftext.is_empty() {
        out.push_str(&format!("\n{selftext}\n"));
    }

    if let Some(children) = arr
        .get(1)
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("children"))
        .and_then(Value::as_array)
    {
        let mut count = 0usize;
        let mut comments_buf = String::new();
        for child in children {
            collect_reddit_comments(child, 0, &mut count, &mut comments_buf);
            if count >= 25 {
                break;
            }
        }
        if !comments_buf.is_empty() {
            out.push_str("\n## Top Comments\n\n");
            out.push_str(&comments_buf);
        }
    }
    Some(out.trim().to_string())
}

fn collect_reddit_comments(node: &Value, depth: usize, count: &mut usize, out: &mut String) {
    if *count >= 25 || depth > 2 {
        return;
    }
    if node.get("kind").and_then(Value::as_str) != Some("t1") {
        return;
    }
    let Some(data) = node.get("data") else {
        return;
    };
    let body = data
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if body.is_empty() || body == "[deleted]" || body == "[removed]" {
        return;
    }
    let author = data
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let score = data.get("score").and_then(Value::as_i64).unwrap_or(0);
    let indent = "  ".repeat(depth);
    let short: String = body.chars().take(600).collect();
    let one_line = short
        .replace("\n\n", "\n")
        .replace('\n', &format!("\n{indent}  "));
    out.push_str(&format!(
        "{indent}- **u/{author}** ({score} pts): {one_line}\n"
    ));
    *count += 1;

    if let Some(replies) = data
        .get("replies")
        .and_then(|r| r.get("data"))
        .and_then(|d| d.get("children"))
        .and_then(Value::as_array)
    {
        for rep in replies.iter().take(4) {
            collect_reddit_comments(rep, depth + 1, count, out);
        }
    }
}

// ===== Wikipedia =====

async fn fetch_wikipedia(
    url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    let host = url.host_str()?;
    let raw_title = url.path().strip_prefix("/wiki/")?;
    if raw_title.is_empty() || raw_title.contains(':') {
        return None;
    }
    let title = crate::harness::web::percent_decode(raw_title).replace('_', " ");
    let mut api = Url::parse(&format!("https://{host}/w/api.php")).ok()?;
    {
        let mut qp = api.query_pairs_mut();
        qp.append_pair("action", "query");
        qp.append_pair("prop", "extracts");
        qp.append_pair("explaintext", "1");
        qp.append_pair("redirects", "1");
        qp.append_pair("format", "json");
        qp.append_pair("titles", &title);
    }
    let resp = http_get_safe(&api, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if resp.status != 200 {
        return None;
    }
    let val: Value = serde_json::from_slice(&resp.body).ok()?;
    let pages = val.get("query")?.get("pages")?.as_object()?;
    let page = pages.values().next()?;
    let extract = page.get("extract").and_then(Value::as_str)?.trim();
    if extract.is_empty() {
        return None;
    }
    let resolved_title = page.get("title").and_then(Value::as_str).unwrap_or(&title);
    let content = format!("# {resolved_title}\nURL: {url}\n\n{extract}");
    Some(SiteFetchOutput {
        final_url: url.to_string(),
        content,
        source_tag: "wikipedia-api",
    })
}

// ===== arXiv =====

pub(crate) fn extract_arxiv_id(url: &Url) -> Option<String> {
    let path = url.path().trim_matches('/');
    let rest = path
        .strip_prefix("abs/")
        .or_else(|| path.strip_prefix("html/"))
        .or_else(|| path.strip_prefix("pdf/"))?;
    let id = rest.trim_end_matches(".pdf").trim();
    if id.is_empty() || id.contains(char::is_whitespace) {
        return None;
    }
    Some(id.to_string())
}

async fn fetch_arxiv(url: &Url, ctx: &ToolContext, policy: FetchPolicy) -> Option<SiteFetchOutput> {
    let id = extract_arxiv_id(url)?;
    let mut api = Url::parse("https://export.arxiv.org/api/query").ok()?;
    api.query_pairs_mut().append_pair("id_list", &id);
    let resp = http_get_safe(
        &api,
        "application/atom+xml, application/xml",
        &[],
        ctx,
        policy,
    )
    .await
    .ok()?;
    if resp.status != 200 {
        return None;
    }
    let xml = String::from_utf8_lossy(&resp.body);
    let content = parse_arxiv_atom_xml(&xml, &id)?;
    Some(SiteFetchOutput {
        final_url: format!("https://arxiv.org/abs/{id}"),
        content,
        source_tag: "arxiv-api",
    })
}

pub(crate) fn parse_arxiv_atom_xml(xml: &str, id: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut in_entry = false;
    let mut cur_tag = String::new();
    let mut title = String::new();
    let mut summary = String::new();
    let mut published = String::new();
    let mut authors: Vec<String> = Vec::new();
    let mut cur_author = String::new();
    let mut categories: Vec<String> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "entry" {
                    in_entry = true;
                } else if in_entry {
                    if name == "category" {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"term" {
                                categories.push(
                                    String::from_utf8_lossy(attr.value.as_ref()).into_owned(),
                                );
                            }
                        }
                    }
                    cur_tag = name;
                }
            }
            Ok(Event::Empty(e)) if in_entry => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "category" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"term" {
                            categories
                                .push(String::from_utf8_lossy(attr.value.as_ref()).into_owned());
                        }
                    }
                }
            }
            Ok(Event::Text(e)) if in_entry => {
                if let Ok(t) = e.decode() {
                    match cur_tag.as_str() {
                        "title" => title.push_str(&t),
                        "summary" => summary.push_str(&t),
                        "published" if published.is_empty() => published.push_str(&t),
                        "name" => cur_author.push_str(&t),
                        _ => {}
                    }
                }
            }
            Ok(Event::GeneralRef(e)) if in_entry => {
                let decoded =
                    decode_html_entities(&format!("&{};", String::from_utf8_lossy(e.as_ref())));
                match cur_tag.as_str() {
                    "title" => title.push_str(&decoded),
                    "summary" => summary.push_str(&decoded),
                    "name" => cur_author.push_str(&decoded),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "name" && !cur_author.trim().is_empty() {
                    authors.push(strip_html_text(&cur_author));
                    cur_author.clear();
                } else if name == "entry" && in_entry {
                    break;
                }
                cur_tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    let title = strip_html_text(&title);
    let summary = strip_html_text(&summary);
    if title.is_empty() && summary.is_empty() {
        return None;
    }
    let mut out = format!(
        "# {title}\nURL: https://arxiv.org/abs/{id}\nPDF: https://arxiv.org/pdf/{id}.pdf\n"
    );
    if !authors.is_empty() {
        out.push_str(&format!("Authors: {}\n", authors.join(", ")));
    }
    if !published.trim().is_empty() {
        out.push_str(&format!("Published: {}\n", published.trim()));
    }
    if !categories.is_empty() {
        out.push_str(&format!("Categories: {}\n", categories.join(", ")));
    }
    if !summary.is_empty() {
        out.push_str(&format!("\n## Abstract\n\n{summary}"));
    }
    Some(out.trim().to_string())
}

// ===== Crates.io / npm / PyPI =====

async fn fetch_crates_io(
    url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 || segs[0] != "crates" {
        return None;
    }
    let name = segs[1];
    let api = Url::parse(&format!("https://crates.io/api/v1/crates/{name}")).ok()?;
    let resp = http_get_safe(&api, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if resp.status != 200 {
        return None;
    }
    let val: Value = serde_json::from_slice(&resp.body).ok()?;
    let c = val.get("crate")?;
    let id = c.get("name").and_then(Value::as_str).unwrap_or(name);
    let ver = c
        .get("max_stable_version")
        .or_else(|| c.get("max_version"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let desc = c
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let downloads = c.get("downloads").and_then(Value::as_u64).unwrap_or(0);
    let repo = c.get("repository").and_then(Value::as_str);
    let docs = c.get("documentation").and_then(Value::as_str);
    let homepage = c.get("homepage").and_then(Value::as_str);

    let mut out = format!("# Crate `{id}` v{ver}\nURL: {url}\nDownloads: {downloads}\n");
    if let Some(r) = repo {
        out.push_str(&format!("Repository: {r}\n"));
    }
    if let Some(d) = docs {
        out.push_str(&format!("Docs: {d}\n"));
    }
    if let Some(h) = homepage {
        out.push_str(&format!("Homepage: {h}\n"));
    }
    if !desc.is_empty() {
        out.push_str(&format!("\n{desc}\n"));
    }
    if let Some(v0) = val
        .get("versions")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(lic) = v0.get("license").and_then(Value::as_str) {
            out.push_str(&format!("\nLicense: {lic}"));
        }
        if let Some(msrv) = v0.get("rust_version").and_then(Value::as_str) {
            out.push_str(&format!(" | MSRV: {msrv}"));
        }
        if let Some(features) = v0.get("features").and_then(Value::as_object)
            && !features.is_empty()
        {
            let keys: Vec<&str> = features.keys().map(String::as_str).take(20).collect();
            out.push_str(&format!("\nFeatures: {}", keys.join(", ")));
        }
    }
    Some(SiteFetchOutput {
        final_url: url.to_string(),
        content: out.trim().to_string(),
        source_tag: "crates-api",
    })
}

async fn fetch_npm(url: &Url, ctx: &ToolContext, policy: FetchPolicy) -> Option<SiteFetchOutput> {
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 || segs[0] != "package" {
        return None;
    }
    let pkg = if segs[1].starts_with('@') && segs.len() >= 3 {
        format!("{}/{}", segs[1], segs[2])
    } else {
        segs[1].to_string()
    };
    let api = Url::parse(&format!("https://registry.npmjs.org/{pkg}/latest")).ok()?;
    let resp = http_get_safe(&api, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if resp.status != 200 {
        return None;
    }
    let val: Value = serde_json::from_slice(&resp.body).ok()?;
    let name = val.get("name").and_then(Value::as_str).unwrap_or(&pkg);
    let ver = val
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let desc = val
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let license = val.get("license").and_then(Value::as_str).unwrap_or("");
    let homepage = val.get("homepage").and_then(Value::as_str);
    let repo = val
        .get("repository")
        .and_then(|r| r.as_str().or_else(|| r.get("url").and_then(Value::as_str)));

    let mut out = format!("# npm `{name}` v{ver}\nURL: {url}\n");
    if !license.is_empty() {
        out.push_str(&format!("License: {license}\n"));
    }
    if let Some(hp) = homepage {
        out.push_str(&format!("Homepage: {hp}\n"));
    }
    if let Some(r) = repo {
        out.push_str(&format!("Repository: {r}\n"));
    }
    if !desc.is_empty() {
        out.push_str(&format!("\n{desc}\n"));
    }
    if let Some(deps) = val.get("dependencies").and_then(Value::as_object)
        && !deps.is_empty()
    {
        let list: Vec<String> = deps
            .iter()
            .take(20)
            .map(|(k, v)| format!("{k}@{}", v.as_str().unwrap_or("*")))
            .collect();
        out.push_str(&format!("\nDependencies: {}", list.join(", ")));
    }
    Some(SiteFetchOutput {
        final_url: url.to_string(),
        content: out.trim().to_string(),
        source_tag: "npm-registry",
    })
}

async fn fetch_pypi(url: &Url, ctx: &ToolContext, policy: FetchPolicy) -> Option<SiteFetchOutput> {
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 || segs[0] != "project" {
        return None;
    }
    let pkg = segs[1];
    let api = Url::parse(&format!("https://pypi.org/pypi/{pkg}/json")).ok()?;
    let resp = http_get_safe(&api, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if resp.status != 200 {
        return None;
    }
    let val: Value = serde_json::from_slice(&resp.body).ok()?;
    let info = val.get("info")?;
    let name = info.get("name").and_then(Value::as_str).unwrap_or(pkg);
    let ver = info
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let summary = info
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let py_req = info
        .get("requires_python")
        .and_then(Value::as_str)
        .unwrap_or("");
    let desc = info
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let mut out = format!("# PyPI `{name}` v{ver}\nURL: {url}\n");
    if !py_req.is_empty() {
        out.push_str(&format!("Requires Python: {py_req}\n"));
    }
    if let Some(urls) = info.get("project_urls").and_then(Value::as_object) {
        for (k, v) in urls.iter().take(6) {
            if let Some(u) = v.as_str() {
                out.push_str(&format!("{k}: {u}\n"));
            }
        }
    }
    if !summary.is_empty() {
        out.push_str(&format!("\n{summary}\n"));
    }
    if !desc.is_empty() && desc != summary {
        out.push_str(&format!("\n## Description\n\n{desc}"));
    }
    Some(SiteFetchOutput {
        final_url: url.to_string(),
        content: out.trim().to_string(),
        source_tag: "pypi-api",
    })
}

// ===== Hacker News =====

async fn fetch_hacker_news(
    url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    let id = url
        .query_pairs()
        .find(|(k, _)| k == "id")
        .and_then(|(_, v)| v.parse::<u64>().ok())?;
    let api = Url::parse(&format!(
        "https://hacker-news.firebaseio.com/v0/item/{id}.json"
    ))
    .ok()?;
    let resp = http_get_safe(&api, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if resp.status != 200 {
        return None;
    }
    let item: Value = serde_json::from_slice(&resp.body).ok()?;
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Hacker News Item");
    let by = item.get("by").and_then(Value::as_str).unwrap_or("unknown");
    let score = item.get("score").and_then(Value::as_i64).unwrap_or(0);
    let descendants = item.get("descendants").and_then(Value::as_u64).unwrap_or(0);
    let link = item.get("url").and_then(Value::as_str);
    let text = item
        .get("text")
        .and_then(Value::as_str)
        .map(strip_html_text)
        .unwrap_or_default();

    let mut out =
        format!("# {title}\nURL: {url}\nBy: {by} | Score: {score} | Comments: {descendants}\n");
    if let Some(l) = link {
        out.push_str(&format!("Article: {l}\n"));
    }
    if !text.is_empty() {
        out.push_str(&format!("\n{text}\n"));
    }

    if let Some(kids) = item.get("kids").and_then(Value::as_array) {
        let mut comments = Vec::new();
        for kid_id in kids.iter().filter_map(Value::as_u64).take(8) {
            if ctx.cancelled() {
                break;
            }
            if let Ok(k_url) = Url::parse(&format!(
                "https://hacker-news.firebaseio.com/v0/item/{kid_id}.json"
            )) && let Ok(k_resp) =
                http_get_safe(&k_url, "application/json", &[], ctx, policy).await
                && k_resp.status == 200
                && let Ok(k_val) = serde_json::from_slice::<Value>(&k_resp.body)
                && let Some(raw_text) = k_val.get("text").and_then(Value::as_str)
            {
                let author = k_val.get("by").and_then(Value::as_str).unwrap_or("unknown");
                let cleaned = strip_html_text(raw_text);
                if !cleaned.is_empty() {
                    let short: String = cleaned.chars().take(600).collect();
                    comments.push(format!("- **{author}**: {short}"));
                }
            }
        }
        if !comments.is_empty() {
            out.push_str("\n## Top Comments\n\n");
            out.push_str(&comments.join("\n"));
        }
    }

    Some(SiteFetchOutput {
        final_url: url.to_string(),
        content: out.trim().to_string(),
        source_tag: "hn-api",
    })
}

// ===== Stack Exchange =====

async fn fetch_stackexchange(
    url: &Url,
    host: &str,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 || segs[0] != "questions" {
        return None;
    }
    let qid = segs[1].parse::<u64>().ok()?;
    let site = host.split('.').next().unwrap_or("stackoverflow");
    let q_api = Url::parse(&format!(
        "https://api.stackexchange.com/2.3/questions/{qid}?order=desc&sort=votes&site={site}&filter=withbody"
    ))
    .ok()?;
    let q_resp = http_get_safe(&q_api, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if q_resp.status != 200 {
        return None;
    }
    let q_val: Value = serde_json::from_slice(&q_resp.body).ok()?;
    let q = q_val.get("items")?.as_array()?.first()?;
    let title = decode_html_entities(q.get("title").and_then(Value::as_str).unwrap_or("Question"));
    let score = q.get("score").and_then(Value::as_i64).unwrap_or(0);
    let tags: Vec<&str> = q
        .get("tags")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let body_md = q
        .get("body")
        .and_then(Value::as_str)
        .map(|h| html_to_markdown(h, Some(url)).markdown)
        .unwrap_or_default();

    let mut out = format!("# {title}\nURL: {url}\nScore: {score}");
    if !tags.is_empty() {
        out.push_str(&format!(" | Tags: {}", tags.join(", ")));
    }
    out.push_str(&format!("\n\n{body_md}\n"));

    if let Ok(a_api) = Url::parse(&format!(
        "https://api.stackexchange.com/2.3/questions/{qid}/answers?order=desc&sort=votes&site={site}&filter=withbody&pagesize=5"
    )) && let Ok(a_resp) = http_get_safe(&a_api, "application/json", &[], ctx, policy).await
        && a_resp.status == 200
        && let Ok(a_val) = serde_json::from_slice::<Value>(&a_resp.body)
        && let Some(items) = a_val.get("items").and_then(Value::as_array)
        && !items.is_empty()
    {
        out.push_str("\n## Answers\n");
        for (i, ans) in items.iter().enumerate() {
            let ascore = ans.get("score").and_then(Value::as_i64).unwrap_or(0);
            let accepted = ans
                .get("is_accepted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let badge = if accepted { " ✓ Accepted" } else { "" };
            let abody = ans
                .get("body")
                .and_then(Value::as_str)
                .map(|h| html_to_markdown(h, Some(url)).markdown)
                .unwrap_or_default();
            out.push_str(&format!(
                "\n### Answer {} (score {ascore}{badge})\n\n{abody}\n",
                i + 1
            ));
        }
    }

    Some(SiteFetchOutput {
        final_url: url.to_string(),
        content: out.trim().to_string(),
        source_tag: "stackexchange-api",
    })
}

// ===== YouTube =====

/// Extracts the 11-character video ID from `watch`, `youtu.be`, `shorts`, or `embed` URLs.
pub(crate) fn extract_youtube_video_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let candidate = if host == "youtu.be" {
        url.path_segments()?.find(|s| !s.is_empty())?.to_string()
    } else if matches!(host, "youtube.com" | "m.youtube.com") {
        let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
        if segs.first().copied() == Some("watch") {
            url.query_pairs()
                .find(|(k, _)| k == "v")
                .map(|(_, v)| v.into_owned())?
        } else if segs.len() >= 2 && matches!(segs[0], "shorts" | "embed" | "live" | "v") {
            segs[1].to_string()
        } else {
            return None;
        }
    } else {
        return None;
    };
    let clean = candidate.trim();
    if (8..=16).contains(&clean.len())
        && clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Some(clean.to_string())
    } else {
        None
    }
}

async fn fetch_youtube(
    url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<SiteFetchOutput> {
    let video_id = extract_youtube_video_id(url)?;
    let canonical = format!("https://www.youtube.com/watch?v={video_id}");
    let mut oembed = Url::parse("https://www.youtube.com/oembed").ok()?;
    {
        let mut qp = oembed.query_pairs_mut();
        qp.append_pair("url", &canonical);
        qp.append_pair("format", "json");
    }
    let resp = http_get_safe(&oembed, "application/json", &[], ctx, policy)
        .await
        .ok()?;
    if resp.status != 200 {
        return None;
    }
    let val: Value = serde_json::from_slice(&resp.body).ok()?;
    let title = val
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("YouTube Video");
    let author = val.get("author_name").and_then(Value::as_str).unwrap_or("");
    let author_url = val.get("author_url").and_then(Value::as_str);

    let mut out = format!("# {title}\nURL: {canonical}\n");
    if !author.is_empty() {
        if let Some(au) = author_url {
            out.push_str(&format!("Channel: [{author}]({au})\n"));
        } else {
            out.push_str(&format!("Channel: {author}\n"));
        }
    }

    // Best-effort description extraction from watch page metadata without spawning external tools.
    if let Ok(watch_url) = Url::parse(&canonical)
        && let Ok(page_resp) = http_get_safe(&watch_url, "text/html", &[], ctx, policy).await
        && page_resp.status == 200
    {
        let html = String::from_utf8_lossy(&page_resp.body);
        if let Some(desc) = extract_youtube_short_description(&html) {
            out.push_str(&format!("\n## Description\n\n{desc}"));
        }
    }

    Some(SiteFetchOutput {
        final_url: canonical,
        content: out.trim().to_string(),
        source_tag: "youtube-oembed",
    })
}

fn extract_youtube_short_description(html: &str) -> Option<String> {
    let marker = "\"shortDescription\":\"";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let mut escaped = false;
    let mut end = None;
    for (i, b) in rest.bytes().enumerate().take(8192) {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            end = Some(i);
            break;
        }
    }
    let raw_json_str = format!("\"{}\"", &rest[..end?]);
    let decoded: String = serde_json::from_str(&raw_json_str).ok()?;
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

// ===== `llms.txt` discovery & optional SPA reader fallback =====

/// Probes same-origin `llms.txt` for root or `/docs` pages when static HTML is
/// thin or navigation-heavy (inspired by `oh-my-pi`'s `llms.txt` integration).
pub(super) async fn probe_llms_txt(
    final_url: &Url,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<(String, String)> {
    let path = final_url.path();
    let eligible = path == "/" || path.is_empty() || path.starts_with("/docs");
    if !eligible {
        return None;
    }
    let mut candidates = Vec::new();
    if path.starts_with("/docs")
        && let Ok(u) = final_url.join("/docs/llms.txt")
    {
        candidates.push(u);
    }
    if let Ok(u) = final_url.join("/llms.txt") {
        candidates.push(u);
    }

    for candidate in candidates {
        if candidate.origin() != final_url.origin() || ctx.cancelled() {
            continue;
        }
        if let Ok(resp) =
            http_get_safe(&candidate, "text/markdown, text/plain", &[], ctx, policy).await
            && resp.status == 200
            && !resp.body.is_empty()
            && !is_probably_binary(&resp.content_type, &resp.body)
        {
            let ct = resp.content_type.to_ascii_lowercase();
            // Reject HTML 200 catch-all pages pretending to be llms.txt.
            let text = String::from_utf8_lossy(&resp.body);
            let trimmed = text.trim();
            if ct.contains("html")
                || trimmed.starts_with("<!doctype")
                || trimmed.starts_with("<html")
                || trimmed.len() < 80
            {
                continue;
            }
            return Some((candidate.to_string(), trimmed.to_string()));
        }
    }
    None
}

/// Optional external reader fallback for empty JS-only SPA shells (never used
/// for anti-bot/CAPTCHA challenges). Uses Jina Reader (`JINA_API_KEY`) or
/// Firecrawl Scrape (`FIRECRAWL_API_KEY`) only when explicitly configured.
pub(super) async fn try_spa_reader_fallback(
    url: &Url,
    web_cfg: &WebRuntimeConfig,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Option<(&'static str, String)> {
    if !web_cfg.jina_api_key.trim().is_empty()
        && let Ok(jina_url) = Url::parse(&format!("https://r.jina.ai/{url}"))
    {
        let auth = format!("Bearer {}", web_cfg.jina_api_key.trim());
        if let Ok(resp) = http_get_safe(
            &jina_url,
            "text/markdown, text/plain",
            &[("Authorization", auth.as_str())],
            ctx,
            policy,
        )
        .await
            && resp.status == 200
            && !resp.body.is_empty()
        {
            let text = String::from_utf8_lossy(&resp.body).trim().to_string();
            if text.len() >= 120 {
                return Some(("jina-reader", text));
            }
        }
    }

    if !web_cfg.firecrawl_api_key.trim().is_empty()
        && let Ok(fc_url) = Url::parse("https://api.firecrawl.dev/v1/scrape")
    {
        let auth = format!("Bearer {}", web_cfg.firecrawl_api_key.trim());
        let payload = json!({
            "url": url.as_str(),
            "formats": ["markdown"],
            "onlyMainContent": true
        });
        if let Ok(resp) = http_post_json_safe(
            &fc_url,
            &payload,
            &[("Authorization", auth.as_str())],
            ctx,
            policy,
        )
        .await
            && resp.status == 200
            && let Ok(val) = serde_json::from_slice::<Value>(&resp.body)
            && let Some(md) = val
                .get("data")
                .and_then(|d| d.get("markdown"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.len() >= 120)
        {
            return Some(("firecrawl", md.to_string()));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_id_normalizes_all_url_variants() {
        for (raw, expected) in [
            (
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42",
                "dQw4w9WgXcQ",
            ),
            ("https://youtu.be/dQw4w9WgXcQ?si=abc", "dQw4w9WgXcQ"),
            ("https://youtube.com/shorts/dQw4w9WgXcQ", "dQw4w9WgXcQ"),
            ("https://www.youtube.com/embed/dQw4w9WgXcQ", "dQw4w9WgXcQ"),
        ] {
            let u = Url::parse(raw).unwrap();
            assert_eq!(
                extract_youtube_video_id(&u).as_deref(),
                Some(expected),
                "{raw}"
            );
        }
        assert!(
            extract_youtube_video_id(
                &Url::parse("https://youtube.com/results?search_query=rust").unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn arxiv_id_and_atom_parser_work() {
        let u = Url::parse("https://arxiv.org/pdf/2401.12345v2.pdf").unwrap();
        assert_eq!(extract_arxiv_id(&u).as_deref(), Some("2401.12345v2"));

        let atom = r#"<?xml version="1.0" encoding="UTF-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <entry>
            <title>Fast &amp; Clean Agents</title>
            <summary>We build a fast Rust agent.</summary>
            <published>2026-01-15T00:00:00Z</published>
            <author><name>Ada Lovelace</name></author>
            <author><name>Grace Hopper</name></author>
            <category term="cs.AI" />
          </entry>
        </feed>"#;
        let md = parse_arxiv_atom_xml(atom, "2401.12345v2").unwrap();
        assert!(md.contains("# Fast & Clean Agents"));
        assert!(md.contains("Authors: Ada Lovelace, Grace Hopper"));
        assert!(md.contains("Categories: cs.AI"));
        assert!(md.contains("We build a fast Rust agent."));
    }

    #[test]
    fn reddit_and_github_formatters_produce_clean_markdown() {
        let reddit = json!([
            {"data": {"children": [{"data": {
                "title": "Best laptop in Skopje?",
                "subreddit_name_prefixed": "r/mkd",
                "author": "filip",
                "score": 42,
                "num_comments": 5,
                "selftext": "Looking for a ThinkPad."
            }}]}},
            {"data": {"children": [{"kind": "t1", "data": {
                "author": "helper",
                "score": 19,
                "body": "Check Anhoch and DDStore."
            }}]}}
        ]);
        let rmd =
            format_reddit_thread_markdown(&reddit, "https://reddit.com/r/mkd/comments/abc/best/")
                .unwrap();
        assert!(rmd.contains("# Best laptop in Skopje?"));
        assert!(rmd.contains("Check Anhoch and DDStore."));

        let issue = json!({
            "number": 12,
            "title": "Support llms.txt",
            "state": "open",
            "user": {"login": "dev"},
            "created_at": "2026-12-01",
            "labels": [{"name": "enhancement"}],
            "body": "Please probe llms.txt on docs sites."
        });
        let comments = vec![json!({
            "user": {"login": "reviewer"},
            "created_at": "2026-12-02",
            "body": "Shipped!"
        })];
        let gmd = format_github_issue_markdown(
            "acme",
            "utter",
            &issue,
            &comments,
            "https://github.com/acme/utter/issues/12",
        );
        assert!(gmd.contains("# acme/utter #12: Support llms.txt"));
        assert!(gmd.contains("### @reviewer (2026-12-02)\nShipped!"));
    }
}
