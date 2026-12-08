use crate::{Result, config::Config};
use reqwest::Url;
use serde::Deserialize;
use std::{collections::HashSet, time::Duration};

#[derive(Clone, Debug)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub content: String,
    pub domain: String,
    pub engines: Vec<String>,
    pub published: Option<String>,
    pub score: f64,
}

#[derive(Deserialize)]
struct RawResult {
    title: String,
    url: String,
    content: Option<String>,
    engine: Option<String>,
    engines: Option<Vec<String>>,
    #[serde(rename = "publishedDate")]
    published: Option<String>,
    pubdate: Option<String>,
    score: Option<f64>,
}

pub fn endpoint(config: &Config) -> &str {
    config
        .web_search
        .searxng
        .base_url
        .as_deref()
        .or(config.search_url.as_deref())
        .unwrap_or("http://127.0.0.1:8888")
}

pub trait SearchProvider: Clone + Send + Sync + 'static {
    fn results(&self, query: &str) -> impl Future<Output = Result<Vec<SearchResult>>> + Send;
}

#[derive(Clone)]
pub struct Searxng {
    settings: super::settings::Searxng,
    url: Url,
    client: reqwest::Client,
}

impl Searxng {
    pub fn new(config: &Config) -> Result<Self> {
        let mut url = super::http_url(endpoint(config))?;
        if config.web_search.searxng.base_url.is_some() || config.search_url.is_none() {
            let path = url.path().trim_end_matches('/');
            if !path.ends_with("/search") {
                let path = format!("{path}/search");
                url.set_path(&path);
            }
        }
        Ok(Self {
            settings: config.web_search.searxng.clone(),
            url,
            client: reqwest::Client::builder()
                .no_proxy()
                .user_agent("JARVIS/0.1")
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(
                    config.web_search.searxng.timeout_seconds,
                ))
                .build()?,
        })
    }
}

impl SearchProvider for Searxng {
    async fn results(&self, query: &str) -> Result<Vec<SearchResult>> {
        if query.trim().is_empty() || query.chars().count() > 500 {
            return Err("Search needs a query of 1 to 500 characters".into());
        }
        let settings = &self.settings;
        let mut url = self.url.clone();
        let language = settings
            .region
            .as_deref()
            .map(|region| {
                format!(
                    "{}-{region}",
                    settings.language.split('-').next().unwrap_or("auto")
                )
            })
            .unwrap_or_else(|| settings.language.clone());
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("format", "json")
            .append_pair("language", &language)
            .append_pair("safesearch", &settings.safe_search.to_string())
            .append_pair("categories", &settings.categories.join(","));
        if !settings.engines.is_empty() {
            url.query_pairs_mut()
                .append_pair("engines", &settings.engines.join(","));
        }
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        match response.status().as_u16() {
            403 => {
                return Err(
                    "SearXNG denied JSON search. Check search.formats and access settings.".into(),
                );
            }
            429 => return Err("SearXNG rate limited the search".into()),
            _ if !response.status().is_success() => {
                return Err(format!("SearXNG returned HTTP {}", response.status()).into());
            }
            _ => {}
        }
        normalize(
            &super::read_limited(response, 1024 * 1024).await?,
            settings.max_results,
        )
    }
}

fn compact(text: &str, max: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

fn normalize(bytes: &[u8], limit: usize) -> Result<Vec<SearchResult>> {
    #[derive(Deserialize)]
    struct Response {
        results: Vec<serde_json::Value>,
        #[serde(default)]
        unresponsive_engines: serde_json::Value,
    }
    let response: Response = serde_json::from_slice(bytes)?;
    let empty = response.results.is_empty();
    if empty
        && response
            .unresponsive_engines
            .as_array()
            .is_some_and(|engines| !engines.is_empty())
    {
        return Err("SearXNG returned no results and reported upstream engine failures".into());
    }
    let mut seen = HashSet::new();
    let results: Vec<_> = response
        .results
        .into_iter()
        .filter_map(|row| {
            let row: RawResult = serde_json::from_value(row).ok()?;
            let mut url: Url = super::http_url(&row.url).ok()?;
            if !super::content::public_url(&url) || row.url.len() > 2048 {
                return None;
            }
            url.set_fragment(None);
            if !seen.insert(url.to_string()) {
                return None;
            }
            Some(SearchResult {
                title: compact(&row.title, 160),
                content: compact(row.content.as_deref().unwrap_or_default(), 650),
                domain: url.host_str()?.into(),
                url: url.into(),
                engines: row
                    .engines
                    .unwrap_or_else(|| row.engine.into_iter().collect()),
                published: row
                    .published
                    .filter(|date| !date.trim().is_empty())
                    .or_else(|| row.pubdate.filter(|date| !date.trim().is_empty()))
                    .map(|date| compact(&date, 48)),
                score: row.score.unwrap_or_default(),
            })
        })
        .take(limit)
        .collect();
    if results.is_empty() && !empty {
        return Err("SearXNG returned no usable web results".into());
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_deduplicates_and_validates() {
        let raw = br#"{"results":[{"title":" Guide ","url":"https://example.org/a#part","engine":"bing","score":3,"publishedDate":"2026-01-01","pubdate":""},{"title":"copy","url":"https://example.org/a"},{"title":"local","url":"http://127.0.0.1/a"}]}"#;
        let rows = normalize(raw, 8).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Guide");
        assert_eq!(rows[0].url, "https://example.org/a");
        assert_eq!(rows[0].engines, ["bing"]);
        assert!(normalize(b"<html>", 8).is_err());
        assert!(normalize(br#"{"results":[]}"#, 8).unwrap().is_empty());
        assert!(
            normalize(
                br#"{"results":[],"unresponsive_engines":[["google","timeout"]]}"#,
                8
            )
            .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "requires a running SearXNG with JSON enabled"]
    async fn live_searxng() -> Result<()> {
        let mut config = Config::default();
        config.web_search.searxng.base_url = std::env::var("JARVIS_TEST_SEARXNG").ok();
        let results = Searxng::new(&config)?
            .results("Python official documentation")
            .await?;
        assert!(!results.is_empty());
        Ok(())
    }
}
