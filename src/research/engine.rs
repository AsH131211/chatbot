use super::{
    content::{self, Page},
    decision::{self, Action},
    provider::{SearchProvider, SearchResult, Searxng},
    settings::Mode,
};
use crate::{
    config::Config,
    inference::Model,
    ipc::{Event, SourceLink},
};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};
use tokio::{
    sync::mpsc::UnboundedSender,
    time::{Instant, timeout_at},
};

#[derive(Clone)]
pub struct Source {
    row: SearchResult,
    page: Option<Page>,
}

struct Cache<T> {
    entries: HashMap<String, (Instant, T)>,
}

impl<T: Clone> Cache<T> {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn get(&self, key: &str, seconds: u64) -> Option<T> {
        self.entries
            .get(key)
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(seconds))
            .map(|(_, value)| value.clone())
    }

    fn put(&mut self, key: String, value: T) {
        if self.entries.len() >= 128
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (at, _))| at)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, (Instant::now(), value));
    }
}

pub struct Research {
    searches: Cache<Vec<SearchResult>>,
    pages: Cache<Page>,
    previous: Option<(Instant, String, Vec<Source>)>,
}

struct SearchRun<'a> {
    input: &'a str,
    queries: Vec<String>,
    fresh: bool,
    deadline: Instant,
}

pub enum Outcome {
    Skip,
    Failed,
    Found(Vec<Source>),
}

impl Default for Research {
    fn default() -> Self {
        Self {
            searches: Cache::new(),
            pages: Cache::new(),
            previous: None,
        }
    }
}

fn activity(events: &UnboundedSender<Event>, title: &str, detail: &str) {
    let _ = events.send(Event::ResearchProgress {
        title: title.into(),
        detail: detail.into(),
    });
}

impl Research {
    pub async fn run(
        &mut self,
        config: &Config,
        model: &Model,
        input: &str,
        history: &VecDeque<(String, String)>,
        request: (bool, Option<&str>),
        events: &UnboundedSender<Event>,
    ) -> Outcome {
        let (forced, needle_query) = request;
        let settings = &config.web_search;
        if !forced && (!settings.enabled || settings.mode == Mode::Off || decision::trivial(input))
        {
            return Outcome::Skip;
        }
        if !settings.enabled || input.trim().is_empty() {
            return Outcome::Failed;
        }
        let limits = &settings.research;
        let deadline = Instant::now() + Duration::from_secs(limits.max_total_seconds);
        let current = decision::current(input);
        let must_search =
            forced || current || decision::standalone_topic(input, !history.is_empty());
        let previous = self.previous.as_ref().filter(|(at, _, _)| {
            settings.cache.enabled
                && at.elapsed()
                    < Duration::from_secs(
                        settings
                            .cache
                            .search_ttl_seconds
                            .min(settings.cache.page_ttl_seconds)
                            .min(300),
                    )
        });
        let planner_context = json!({
            "request": prefix(input, 950),
            "recent_user_questions": history.iter().rev().take(3)
                .map(|(question, _)| prefix(question, 160)).collect::<Vec<_>>(),
            "recent_answer_context_untrusted": history.back().map(|(_, answer)| prefix(answer, 220)),
            "prior_research_question": previous.map(|(_, question, _)| prefix(question, 160))
        });
        if must_search {
            activity(events, "Preparing web search", "Choosing search queries");
        }
        let plan_deadline = deadline
            .min(Instant::now() + Duration::from_secs(limits.max_total_seconds.div_ceil(3).min(8)));
        let plan = timeout_at(
            plan_deadline,
            decision::plan(
                model,
                planner_context,
                must_search,
                settings.mode == Mode::Always,
                settings.native_tool_calling,
                limits.max_queries_per_round,
            ),
        )
        .await
        .ok()
        .and_then(|result| result.ok());
        let fresh = current || plan.as_ref().is_some_and(|plan| plan.fresh);
        if !must_search && !fresh {
            match plan.as_ref().map(|plan| &plan.action) {
                Some(Action::Reuse) if let Some((_, _, sources)) = previous => {
                    activity(
                        events,
                        "Preparing answer",
                        "Using recent evidence from this conversation",
                    );
                    return Outcome::Found(sources.clone());
                }
                Some(Action::Answer) => return Outcome::Skip,
                None if settings.mode != Mode::Always => return Outcome::Skip,
                None if !input.trim_end().ends_with('?') => return Outcome::Skip,
                _ => {}
            }
        }
        let queries = plan
            .filter(|plan| plan.action == Action::Search)
            .map(|plan| plan.queries)
            .or_else(|| {
                let queries = decision::clean_queries(
                    needle_query.into_iter().map(str::to_owned).collect(),
                    1,
                );
                (!queries.is_empty()).then_some(queries)
            })
            .unwrap_or_else(|| {
                decision::fallback(input, history.back().map(|(question, _)| question.as_str()))
            });
        activity(events, "Searching the web", "Looking for relevant sources");
        let Ok(mut provider) = Searxng::new(config) else {
            return Outcome::Failed;
        };
        if decision::google_requested(input) {
            provider.prefer_google();
        }
        let sources = self
            .collect(
                &provider,
                config,
                model,
                events,
                SearchRun {
                    input,
                    queries,
                    fresh,
                    deadline,
                },
            )
            .await;
        if sources.is_empty() {
            return Outcome::Failed;
        }
        if settings.cache.enabled {
            self.previous = Some((
                Instant::now(),
                prefix(input, 480).to_owned(),
                sources.clone(),
            ));
        }
        activity(
            events,
            "Preparing answer",
            "Synthesising the available evidence",
        );
        Outcome::Found(sources)
    }

    async fn collect(
        &mut self,
        provider: &impl SearchProvider,
        config: &Config,
        model: &Model,
        events: &UnboundedSender<Event>,
        run: SearchRun<'_>,
    ) -> Vec<Source> {
        let SearchRun {
            input,
            mut queries,
            fresh,
            deadline,
        } = run;
        let limits = &config.web_search.research;
        let cache = &config.web_search.cache;
        let mut sources: Vec<Source> = Vec::new();
        let mut used = Vec::new();
        let mut urls = HashSet::new();
        let mut fetched = HashSet::new();
        for round in 0..limits.max_search_rounds {
            let mut searches = tokio::task::JoinSet::new();
            let mut batches = vec![Vec::new(); queries.len()];
            for (index, query) in queries.into_iter().enumerate() {
                if Instant::now() >= deadline {
                    break;
                }
                let key = query.to_lowercase();
                if used.contains(&key) {
                    continue;
                }
                used.push(key.clone());
                let cached = (cache.enabled && !fresh)
                    .then(|| self.searches.get(&key, cache.search_ttl_seconds))
                    .flatten();
                if let Some(rows) = cached {
                    batches[index] = rows;
                } else {
                    let provider = provider.clone();
                    searches.spawn(async move { (index, key, provider.results(&query).await) });
                }
            }
            while let Ok(Some(result)) = timeout_at(deadline, searches.join_next()).await {
                match result {
                    Ok((index, key, Ok(rows))) if !rows.is_empty() => {
                        if cache.enabled {
                            self.searches.put(key, rows.clone());
                        }
                        batches[index] = rows;
                    }
                    Ok((_, _, result)) => {
                        if let Err(error) = result {
                            eprintln!("Web search failed: {error}");
                        }
                    }
                    Err(error) => eprintln!("Web search task failed: {error}"),
                }
            }
            drop(searches);
            for row in batches.into_iter().flatten() {
                if urls.insert(row.url.clone()) {
                    sources.push(Source { row, page: None });
                }
            }
            if limits.enable_source_ranking {
                rank(&mut sources, input, &used, fresh);
            }
            if !sources.is_empty()
                && fetched.len() < limits.max_pages_to_fetch
                && Instant::now() < deadline
            {
                activity(events, "Reading sources", "Extracting relevant pages");
                let remaining = limits.max_pages_to_fetch - fetched.len();
                // Reserve some page attempts for refined searches.
                let attempts =
                    if limits.enable_query_refinement && round + 1 < limits.max_search_rounds {
                        remaining.div_ceil(2)
                    } else {
                        remaining
                    };
                let mut domains = HashSet::new();
                let mut candidates = sources
                    .iter_mut()
                    .filter(|source| !fetched.contains(&source.row.url))
                    .collect::<Vec<_>>();
                if limits.enable_source_ranking {
                    candidates
                        .sort_by_cached_key(|source| !domains.insert(source.row.domain.clone()));
                }
                let mut reads = tokio::task::JoinSet::new();
                for source in candidates.into_iter().take(attempts) {
                    let url = source.row.url.clone();
                    fetched.insert(url.clone());
                    if let Some(page) = (cache.enabled && !fresh)
                        .then(|| self.pages.get(&url, cache.page_ttl_seconds))
                        .flatten()
                    {
                        source.page = Some(page);
                    } else {
                        reads.spawn(async move { (url.clone(), content::fetch(&url).await) });
                    }
                }
                while let Ok(Some(result)) = timeout_at(deadline, reads.join_next()).await {
                    if let Ok((url, Ok(page))) = result {
                        if cache.enabled {
                            self.pages.put(url.clone(), page.clone());
                        }
                        if let Some(source) =
                            sources.iter_mut().find(|source| source.row.url == url)
                        {
                            source.page = Some(page);
                        }
                    }
                }
            }
            activity(
                events,
                "Verifying information",
                "Checking coverage and source agreement",
            );
            if !limits.enable_query_refinement
                || round + 1 == limits.max_search_rounds
                || Instant::now() >= deadline
            {
                break;
            }
            let excerpts = evidence(
                &sources,
                input,
                (config.context_tokens as usize / 3).min(limits.max_context_tokens),
            );
            queries = timeout_at(
                deadline.min(Instant::now() + Duration::from_secs(5)),
                decision::refine(
                    model,
                    prefix(input, 750),
                    &used,
                    &excerpts,
                    limits.max_queries_per_round,
                ),
            )
            .await
            .ok()
            .and_then(|result| result.ok())
            .unwrap_or_default();
            queries.retain(|query| !used.contains(&query.to_lowercase()));
            if queries.is_empty() {
                break;
            }
            activity(
                events,
                "Refining web search",
                "Looking for missing facts and independent sources",
            );
        }
        if limits.enable_source_ranking {
            rank(&mut sources, input, &used, fresh);
        }
        let mut canonical = HashSet::new();
        let mut texts = HashSet::new();
        sources.retain(|source| {
            let text = source
                .page
                .as_ref()
                .map(|page| page.text.as_str())
                .unwrap_or(&source.row.content);
            let url = source
                .page
                .as_ref()
                .map(|page| page.url.as_str())
                .unwrap_or(&source.row.url);
            !text.is_empty()
                && canonical.insert(url.to_owned())
                && texts.insert(
                    text.split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase(),
                )
        });
        sources.truncate(8.min((config.context_tokens as usize / 270).max(1)));
        sources
    }
}

fn rank(sources: &mut [Source], question: &str, queries: &[String], fresh: bool) {
    let preferred = queries
        .iter()
        .flat_map(|query| query.split_whitespace())
        .filter_map(|term| term.strip_prefix("site:"))
        .filter(|domain| domain.contains('.'))
        .collect::<Vec<_>>();
    let preferred_domain = |domain: &str| {
        preferred.iter().position(|wanted| {
            domain == *wanted
                || domain
                    .strip_suffix(wanted)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
    };
    let terms: HashSet<_> = std::iter::once(question)
        .chain(queries.iter().map(String::as_str))
        .flat_map(|text| text.split(|c: char| !c.is_alphanumeric()))
        .filter(|word| word.len() >= 4)
        .map(str::to_lowercase)
        .collect();
    let score = |source: &Source| {
        let row = &source.row;
        let text = format!("{} {} {}", row.title, row.domain, row.content).to_lowercase();
        let primary_hint = row.domain.starts_with("docs.")
            || row.domain.ends_with(".gov")
            || row.url.contains("/releases")
            || row.url.contains("/changelog");
        let relevance = terms
            .iter()
            .filter(|term| text.contains(term.as_str()))
            .count() as f64;
        relevance
            + row.score.clamp(0.0, 10.0) / 5.0
            + f64::from(primary_hint) * 1.5
            + f64::from(preferred_domain(&row.domain).is_some()) * 4.0
            + row.engines.len().min(3) as f64 / 6.0
            + f64::from(source.page.is_some()) * 1.5
    };
    sources.sort_by_cached_key(|source| {
        let quality = (score(source) * 100.0).round() as i64;
        let date = fresh.then(|| {
            source
                .row
                .published
                .as_deref()
                .and_then(|date| date.get(..10))
                .filter(|date| {
                    date.as_bytes().get(4) == Some(&b'-') && date.as_bytes().get(7) == Some(&b'-')
                })
                .unwrap_or_default()
                .to_owned()
        });
        std::cmp::Reverse((quality, date))
    });
    if preferred.len() > 1 {
        let mut represented = HashSet::new();
        sources.sort_by_cached_key(|source| {
            !preferred_domain(&source.row.domain).is_some_and(|domain| represented.insert(domain))
        });
    }
}

pub fn prefix(text: &str, bytes: usize) -> &str {
    let end = text.floor_char_boundary(bytes.min(text.len()));
    &text[..end]
}

pub fn evidence(sources: &[Source], question: &str, budget: usize) -> String {
    // Budget encoded bytes conservatively, including JSON framing and escaping.
    let mut remaining = budget.saturating_sub(2);
    let mut rows = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let row = &source.row;
        let text = source
            .page
            .as_ref()
            .map(|page| page.text.as_str())
            .unwrap_or(&row.content);
        let title = source
            .page
            .as_ref()
            .and_then(|page| page.title.as_deref())
            .unwrap_or(&row.title);
        let excerpt = relevant_excerpt(text, &format!("{question} {title}"));
        let mut record = json!({
            "id": index + 1, "title": prefix(title, 85),
            "domain": prefix(&row.domain, 55), "published": row.published,
            "kind": if source.page.is_some() { "page" } else { "snippet" },
            "excerpt": ""
        });
        let overhead = record.to_string().len() + 1;
        if remaining < overhead + 48 {
            break;
        }
        let share = (remaining / (sources.len() - index).min(3)).max(overhead + 48);
        let mut end = (share - overhead).min(excerpt.len());
        loop {
            record["excerpt"] = json!(prefix(excerpt, end));
            if record.to_string().len() < share {
                break;
            }
            end /= 2;
        }
        let record = record.to_string();
        remaining -= record.len() + 1;
        rows.push(record);
    }
    format!("[{}]", rows.join(","))
}

fn relevant_excerpt<'a>(text: &'a str, question: &str) -> &'a str {
    let terms = question
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| term.len() >= 4)
        .map(str::to_lowercase)
        .collect::<HashSet<_>>();
    let mut start = 0;
    let mut best = (0, 0);
    for line in text.split_inclusive('\n') {
        let lower = line.to_lowercase();
        let score = terms
            .iter()
            .filter(|term| lower.contains(term.as_str()))
            .count();
        if line.trim().len() >= 48 && score > best.0 {
            best = (score, start);
        }
        start += line.len();
    }
    &text[best.1..]
}

pub fn citations(sources: &[Source], ids: &HashSet<usize>) -> Vec<SourceLink> {
    sources
        .iter()
        .enumerate()
        .filter(|(index, _)| ids.contains(&(index + 1)))
        .map(|(index, source)| SourceLink {
            id: Some(index + 1),
            title: source.row.title.clone(),
            url: source
                .page
                .as_ref()
                .map(|page| page.url.clone())
                .unwrap_or_else(|| source.row.url.clone()),
        })
        .collect()
}

#[derive(Default)]
pub struct CitationStream {
    pending: String,
    ticks: usize,
    code_ticks: usize,
    pub used: HashSet<usize>,
}

impl CitationStream {
    pub fn push(&mut self, delta: &str, count: usize) -> String {
        let mut text = String::new();
        for ch in delta.chars() {
            if ch == '`' {
                text.push_str(&self.pending);
                self.pending.clear();
                self.ticks += 1;
                text.push(ch);
                continue;
            }
            if self.ticks > 0 {
                if self.code_ticks == self.ticks {
                    self.code_ticks = 0;
                } else if self.code_ticks == 0 {
                    self.code_ticks = self.ticks;
                }
                self.ticks = 0;
            }
            if self.code_ticks != 0 {
                text.push(ch);
            } else if self.pending.is_empty() {
                if ch == '[' {
                    self.pending.push(ch);
                } else {
                    text.push(ch);
                }
            } else if ch == ']' {
                match self.pending[1..].parse::<usize>() {
                    Ok(id) if (1..=count).contains(&id) => {
                        self.used.insert(id);
                        text.push_str(&format!("[{id}]"));
                    }
                    Err(_) => {
                        text.push_str(&self.pending);
                        text.push(']');
                    }
                    _ => {}
                }
                self.pending.clear();
            } else if ch.is_ascii_digit() && self.pending.len() < 8 {
                self.pending.push(ch);
            } else {
                text.push_str(&self.pending);
                self.pending.clear();
                if ch == '[' {
                    self.pending.push(ch);
                } else {
                    text.push(ch);
                }
            }
        }
        text
    }

    pub fn finish(&self) -> &str {
        if self.pending == "[" { "[" } else { "" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_stream_across_chunks_without_touching_code() {
        let mut citations = CitationStream::default();
        assert_eq!(citations.push("A fact [", 2), "A fact ");
        assert_eq!(
            citations.push("2], [9]. `items[0]`", 2),
            "[2], . `items[0]`"
        );
        assert_eq!(citations.used, HashSet::from([2]));
    }

    #[test]
    fn excerpts_prefer_relevant_page_text_and_fit_encoded_budget() {
        let page = Page {
            title: None,
            url: "https://example.com/docs".into(),
            text: "Navigation\nWelcome\nThe renderer now supports independent \"frame scheduling\" for each monitor.".into(),
        };
        let source = Source {
            row: SearchResult {
                title: "Renderer documentation".into(),
                url: page.url.clone(),
                content: "A search snippet".into(),
                domain: "example.com".into(),
                engines: Vec::new(),
                published: None,
                score: 0.0,
            },
            page: Some(page),
        };
        let data = evidence(
            &[source],
            "How does the renderer handle frame scheduling?",
            200,
        );
        assert!(data.len() <= 200);
        assert!(data.contains("independent"));
        assert!(!data.contains("Navigation"));
        assert!(!data.contains("search snippet"));
    }
}
