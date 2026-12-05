use crate::{Result, config::Config};
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize)]
struct SearchResult {
    title: String,
    url: String,
    #[serde(default)]
    content: String,
}

pub async fn search(config: &Config, query: &str) -> Result<String> {
    let mut url = reqwest::Url::parse(
        config
            .search_url
            .as_deref()
            .ok_or("Set a SearXNG search endpoint in Settings")?,
    )?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("Search requires an HTTP(S) endpoint".into());
    }
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("format", "json");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()?;
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err("Search response exceeds 1 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    #[derive(Deserialize)]
    struct Results {
        results: Vec<SearchResult>,
    }
    let results: Results = serde_json::from_slice(&bytes)?;
    let cards = results
        .results
        .into_iter()
        .filter(|item| {
            reqwest::Url::parse(&item.url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        })
        .take(6)
        .enumerate()
        .map(|(index, item)| {
            format!(
                "[{}] {}\n{}\n{}",
                index + 1,
                item.title,
                item.url,
                item.content.chars().take(420).collect::<String>()
            )
        })
        .collect::<Vec<_>>();
    if cards.is_empty() {
        Ok("No results.".into())
    } else {
        Ok(cards.join("\n\n"))
    }
}

pub async fn extract(input_url: &str) -> Result<String> {
    let url = reqwest::Url::parse(input_url)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Page extraction needs an HTTP(S) URL without embedded credentials".into());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let mut response = client.get(url.clone()).send().await?.error_for_status()?;
    if !response.status().is_success() {
        return Err("The page redirected. Supply its final URL.".into());
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let html = content_type.starts_with("text/html");
    if !html && !content_type.starts_with("text/plain") {
        return Err("The URL must serve HTML or plain text".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("Page exceeds 2 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let text = if html {
        tokio::task::spawn_blocking(move || -> Result<_> {
            use std::ffi::{CStr, c_char, c_int, c_void};
            unsafe extern "C" {
                fn article_text(bytes: *const c_char, length: c_int) -> *mut c_char;
                fn g_free(pointer: *mut c_void);
            }
            let pointer = unsafe { article_text(bytes.as_ptr().cast(), bytes.len() as c_int) };
            if pointer.is_null() {
                return Err("Unable to parse the page".into());
            }
            let result = unsafe { CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned();
            unsafe { g_free(pointer.cast()) };
            Ok(result)
        })
        .await??
    } else {
        String::from_utf8_lossy(&bytes)
            .chars()
            .take(12000)
            .collect()
    };
    if text.trim().is_empty() {
        return Err("No readable text found".into());
    }
    Ok(format!("{url}\n\n{}", text.trim()))
}

pub async fn github(repository: &str) -> Result<String> {
    let valid = |part: &str| {
        !part.is_empty()
            && !matches!(part, "." | "..")
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    let (owner, name) = repository
        .split_once('/')
        .filter(|(owner, name)| valid(owner) && valid(name))
        .ok_or("Use the public repository's owner/name")?;
    let client = reqwest::Client::builder()
        .user_agent("JARVIS/0.1")
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut response = client
        .get(format!("https://api.github.com/repos/{owner}/{name}"))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()?;
    if !response.status().is_success() {
        return Err("GitHub redirected to a different repository".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err("GitHub response exceeds 256 KiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let repo: serde_json::Value = serde_json::from_slice(&bytes)?;
    let field = |name| repo[name].as_str().unwrap_or("Unavailable");
    Ok(format!(
        "{}\n{}\n\n{}\n\nDefault branch: {}\nStars: {}\nOpen issues and pull requests: {}\nLast push: {}\nArchived: {}",
        field("full_name"),
        field("html_url"),
        field("description"),
        field("default_branch"),
        repo["stargazers_count"],
        repo["open_issues_count"],
        field("pushed_at"),
        repo["archived"]
    ))
}

pub async fn youtube(id: &str) -> Result<String> {
    if id.len() != 11
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
    {
        return Err("Supply an 11-character YouTube video ID".into());
    }
    let url = format!("https://www.youtube.com/watch?v={id}");
    let data = crate::tools::run(
        "yt-dlp",
        &[
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-playlist",
            "--skip-download",
            "--dump-single-json",
            "--no-warnings",
            "--",
            &url,
        ],
        None,
        2 * 1024 * 1024,
    )
    .await?;
    let video: serde_json::Value = serde_json::from_slice(&data)?;
    let field = |name| video[name].as_str().unwrap_or("Unavailable");
    let description: String = field("description").chars().take(1800).collect();
    Ok(format!(
        "{}\n{url}\n\nChannel: {}\nViews: {}\nDuration: {} seconds\n\n{}",
        field("title"),
        field("channel"),
        video["view_count"],
        video["duration"],
        description
    ))
}
