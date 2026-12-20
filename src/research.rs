use crate::{Result, config::Config};
use reqwest::Url;
use std::time::Duration;

pub mod container;
mod content;
pub(crate) use content::public_url;
mod decision;
mod engine;
mod provider;
pub mod settings;

pub use decision::{
    SEARCH_MARKER, current as needs_current_information, may_verify, uncertain_answer, utc_date,
};
pub use engine::{CitationStream, Outcome, Research, citations, evidence, prefix};
pub use provider::endpoint as provider;
use provider::{SearchProvider, Searxng};

fn http_url(input: &str) -> Result<Url> {
    let url = Url::parse(input)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Expected an HTTP(S) URL without credentials".into());
    }
    Ok(url)
}

async fn read_limited(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        if bytes.len() + chunk.len() > limit {
            return Err("Web response exceeds its size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub async fn extract(input_url: &str) -> Result<String> {
    let page = content::fetch(input_url).await?;
    Ok(format!("{}\n\n{}", page.url, page.text))
}

pub async fn search(config: &Config, query: &str) -> Result<String> {
    if !config.web_search.enabled {
        return Err("Web search is disabled".into());
    }
    let results = Searxng::new(config)?.results(query).await?;
    if results.is_empty() {
        return Ok("No results.".into());
    }
    Ok(results
        .iter()
        .enumerate()
        .map(|(index, item)| {
            format!(
                "[{}] {}\n{}\n{}",
                index + 1,
                item.title,
                item.url,
                item.content
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n"))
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
