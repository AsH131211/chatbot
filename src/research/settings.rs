use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Auto,
    Always,
    Off,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub provider: String,
    pub mode: Mode,
    pub native_tool_calling: bool,
    pub searxng: Searxng,
    pub research: Limits,
    pub cache: CacheSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: "searxng".into(),
            mode: Mode::Auto,
            native_tool_calling: false,
            searxng: Searxng::default(),
            research: Limits::default(),
            cache: CacheSettings::default(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Searxng {
    pub podman_container: Option<String>,
    pub base_url: Option<String>,
    pub timeout_seconds: u64,
    pub max_results: usize,
    pub language: String,
    pub region: Option<String>,
    pub safe_search: u8,
    pub categories: Vec<String>,
    pub engines: Vec<String>,
    pub fallback_engines: Vec<String>,
}

impl Default for Searxng {
    fn default() -> Self {
        Self {
            podman_container: Some("searxng".into()),
            base_url: None,
            timeout_seconds: 8,
            max_results: 8,
            language: "auto".into(),
            region: None,
            safe_search: 1,
            categories: vec!["general".into()],
            engines: Vec::new(),
            fallback_engines: Vec::new(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_search_rounds: usize,
    pub max_queries_per_round: usize,
    pub max_pages_to_fetch: usize,
    pub max_total_seconds: u64,
    pub max_context_tokens: usize,
    pub enable_query_refinement: bool,
    pub enable_source_ranking: bool,
    pub enable_citations: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_search_rounds: 2,
            max_queries_per_round: 3,
            max_pages_to_fetch: 5,
            max_total_seconds: 30,
            max_context_tokens: 900,
            enable_query_refinement: true,
            enable_source_ranking: true,
            enable_citations: true,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheSettings {
    pub enabled: bool,
    pub search_ttl_seconds: u64,
    pub page_ttl_seconds: u64,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            search_ttl_seconds: 900,
            page_ttl_seconds: 3600,
        }
    }
}

impl Settings {
    pub fn validate(&self) -> crate::Result<()> {
        let s = &self.searxng;
        let r = &self.research;
        if self.provider != "searxng"
            || !(1..=30).contains(&s.timeout_seconds)
            || !(1..=30).contains(&s.max_results)
            || s.safe_search > 2
            || !(1..=5).contains(&r.max_search_rounds)
            || !(1..=5).contains(&r.max_queries_per_round)
            || r.max_pages_to_fetch > 15
            || !(1..=120).contains(&r.max_total_seconds)
            || !(128..=8192).contains(&r.max_context_tokens)
        {
            return Err("Invalid web_search provider or limits".into());
        }
        if s.podman_container.as_deref().is_some_and(|name| {
            name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        }) {
            return Err("Invalid SearXNG Podman container name".into());
        }
        if let Some(url) = &s.base_url {
            super::http_url(url)?;
        }
        if s.region.as_deref().is_some_and(|region| {
            region.len() != 2
                || !region.bytes().all(|byte| byte.is_ascii_alphabetic())
                || matches!(s.language.as_str(), "auto" | "all" | "")
        }) {
            return Err(
                "SearXNG region requires a two-letter region and an explicit language".into(),
            );
        }
        Ok(())
    }
}
