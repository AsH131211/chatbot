pub mod context;
mod needle;
mod storage;

use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Instant,
};
use tokio::sync::mpsc;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub database: Option<PathBuf>,
    pub cross_conversation: bool,
    pub needle_enabled: bool,
    pub needle_python: Option<PathBuf>,
    pub needle_weights: Option<PathBuf>,
    pub recent_tokens: usize,
    pub recent_turns: usize,
    pub retrieved_tokens: usize,
    pub max_hits: usize,
    pub relevance: f64,
    pub native_recall: bool,
    pub debug: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            database: None,
            cross_conversation: false,
            needle_enabled: false,
            needle_python: None,
            needle_weights: None,
            recent_tokens: 640,
            recent_turns: 6,
            retrieved_tokens: 320,
            max_hits: 4,
            relevance: 0.35,
            native_recall: false,
            debug: false,
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        if self.recent_tokens > 4096
            || self.recent_turns > 24
            || self.retrieved_tokens > 2048
            || self.max_hits > 12
            || !(0.1..=1.0).contains(&self.relevance)
            || self.database.as_ref().is_some_and(|p| !p.is_absolute())
        {
            return Err("Invalid memory limits or database path".into());
        }
        Ok(())
    }
}

pub struct Memory {
    settings: Settings,
    path: PathBuf,
    conversation: String,
    needle: Option<needle::Needle>,
    extract: Option<mpsc::Sender<(i64, String)>>,
}

fn database_path(settings: &Settings) -> Option<PathBuf> {
    settings.database.clone().or_else(|| {
        if let Some(path) = std::env::var_os("JARVIS_CONFIG") {
            let path = PathBuf::from(path);
            return Some(path.with_extension("memory.sqlite"));
        }
        if cfg!(test) {
            return None;
        }
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })
            .map(|path| path.join("jarvis/memory.sqlite"))
    })
}

fn prepare(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .ok_or("Memory database needs a parent directory")?;
    if !parent.exists() {
        fs::create_dir_all(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let info = file.metadata()?;
    if !info.is_file()
        || info.uid() != unsafe { libc::geteuid() }
        || info.nlink() != 1
        || info.mode() & 0o077 != 0
    {
        return Err("Memory database must be a private user-owned file".into());
    }
    storage::initialise(&storage::open(path)?)
}

fn conversation_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl Memory {
    pub fn start(settings: &Settings) -> Option<Self> {
        match Self::open(settings) {
            Ok(memory) => memory,
            Err(error) => {
                eprintln!("Memory unavailable: {error}");
                None
            }
        }
    }

    fn open(settings: &Settings) -> Result<Option<Self>> {
        let Some(path) = database_path(settings).filter(|_| settings.enabled) else {
            return Ok(None);
        };
        prepare(&path)?;
        let needle = needle::Needle::new(settings);
        let extract = needle.as_ref().map(|needle| {
            needle.warm();
            let needle = needle.clone();
            let path = path.clone();
            let (tx, mut rx) = mpsc::channel::<(i64, String)>(16);
            tokio::spawn(async move {
                while let Some((id, user)) = rx.recv().await {
                    for call in needle.select("extract", &user).await {
                        let Some((category, slot)) = validated_fact(call, &user) else {
                            continue;
                        };
                        let path = path.clone();
                        let _ = tokio::task::spawn_blocking(move || -> Result<()> {
                            let mut db = storage::open(&path)?;
                            let tx = db.transaction()?;
                            storage::save_fact(&tx, id, &category, &slot)?;
                            tx.commit()?;
                            Ok(())
                        })
                        .await;
                        break;
                    }
                }
            });
            tx
        });
        Ok(Some(Self {
            settings: settings.clone(),
            path,
            conversation: conversation_id()?,
            needle,
            extract,
        }))
    }

    pub fn reset(&mut self) -> Result<()> {
        self.conversation = conversation_id()?;
        Ok(())
    }

    async fn database<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut rusqlite::Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || work(&mut storage::open(&path)?)).await?
    }

    pub async fn save(&self, input: &str, answer: &str, metadata: Option<&str>) -> Result<()> {
        let user = input.to_owned();
        let answer = answer.to_owned();
        let metadata = metadata.map(str::to_owned);
        let scope = self.conversation.clone();
        let original = user.clone();
        let id = self
            .database(move |db| {
                let fact = durable(&user);
                storage::save_turn(
                    db,
                    &scope,
                    &user,
                    &answer,
                    metadata.as_deref(),
                    fact.as_ref()
                        .map(|(category, slot)| (*category, slot.as_str())),
                )
            })
            .await?;
        if durable(&original).is_none()
            && explicit_fact(&original)
            && let Some(extract) = &self.extract
        {
            let _ = extract.try_send((id, original));
        }
        Ok(())
    }

    pub async fn prepare(&self, input: &str, recent_turns: usize) -> Recall {
        let mut recall = Recall::default();
        if !recall_intent(input) && !crate::research::needs_current_information(input) {
            return recall;
        }
        if sensitive(input) {
            return recall;
        }
        let mut query = input.to_owned();
        if let Some(needle) = &self.needle {
            for call in needle.select("route", prefix(input, 1000)).await {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Args {
                    query: String,
                }
                let Ok(args) = serde_json::from_value::<Args>(call.arguments) else {
                    continue;
                };
                if !grounded(&args.query, input, 140) {
                    continue;
                }
                match call.name.as_str() {
                    "search_memory" if recall_intent(input) => query = args.query,
                    "search_web" if crate::research::needs_current_information(input) => {
                        recall.web_query = Some(args.query)
                    }
                    _ => {}
                }
            }
        }
        if recall_intent(input) {
            recall.hits = self.search(&query, recent_turns).await.unwrap_or_default();
        }
        recall
    }

    pub async fn additional(
        &self,
        model: &crate::inference::Model,
        input: &str,
        turns: usize,
    ) -> Vec<storage::Hit> {
        if !self.settings.native_recall
            || !recall_intent(input)
            || sensitive(input)
            || input.len() > 600
        {
            return Vec::new();
        }
        let tools = vec![serde_json::json!({"type":"function","function":{
            "name":"search_memory",
            "description":"Recall a prior statement or established detail.",
            "parameters":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"],"additionalProperties":false}
        }})];
        let messages = [
            serde_json::json!({"role":"system","content":"Use search_memory only when this request needs previous conversation details. Copy search terms from the request."}),
            serde_json::json!({"role":"user","content":input}),
        ];
        let call = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            model.select_tool_with(&messages, tools, 80),
        )
        .await;
        if let Ok(Ok(crate::inference::AgentResponse::Call { name, arguments })) = call
            && name == "search_memory"
            && arguments.as_object().is_some_and(|args| args.len() == 1)
            && let Some(query) = arguments["query"].as_str()
            && grounded(query, input, 140)
            && words(query) != words(input)
        {
            return self.search(query, turns).await.unwrap_or_default();
        }
        Vec::new()
    }

    pub async fn local(&self, input: &str) -> Option<crate::local_inspection::Inspection> {
        let needle = self.needle.as_ref()?;
        for call in needle.select("route", prefix(input, 480)).await {
            if call.name == "inspect_local" {
                return crate::local_inspection::from_args(call.arguments, input);
            }
        }
        None
    }

    pub async fn search(&self, query: &str, recent_turns: usize) -> Result<Vec<storage::Hit>> {
        if sensitive(query) || self.settings.max_hits == 0 || self.settings.retrieved_tokens == 0 {
            return Ok(Vec::new());
        }
        let words = words(query);
        if words.is_empty() {
            let lower = query.to_lowercase();
            if self.settings.cross_conversation
                && ["last time", "last conversation", "previous conversation"]
                    .iter()
                    .any(|marker| lower.contains(marker))
            {
                let scope = self.conversation.clone();
                let mut hits = self
                    .database(move |db| storage::previous_conversation(db, &scope))
                    .await?;
                hits.truncate(self.settings.max_hits);
                return Ok(hits);
            }
            return Ok(Vec::new());
        }
        let expr = words
            .iter()
            .map(|word| format!("\"{word}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        let settings = self.settings.clone();
        let scope = self.conversation.clone();
        let start = Instant::now();
        let hits = self
            .database(move |db| {
                storage::search(db, &expr, &scope, &settings, recent_turns * 2, &words)
            })
            .await?;
        if self.settings.debug {
            eprintln!(
                "Memory search elapsed_ms={} hits={:?}",
                start.elapsed().as_millis(),
                hits.iter()
                    .map(|hit| (hit.id, hit.score))
                    .collect::<Vec<_>>()
            );
        }
        Ok(hits)
    }

    pub fn for_management(settings: &Settings) -> Result<Self> {
        let mut settings = settings.clone();
        settings.enabled = true;
        settings.needle_enabled = false;
        if database_path(&settings).is_none_or(|path| !path.is_file()) {
            return Err("No persistent memory database exists".into());
        }
        Self::open(&settings)?.ok_or_else(|| "Persistent memory is unavailable".into())
    }

    pub async fn manage(&mut self, command: &str) -> Result<String> {
        match command {
            "list" => {
                let facts = self.database(|db| storage::list(db)).await?;
                Ok(if facts.is_empty() {
                    "No saved facts.".into()
                } else {
                    facts
                        .into_iter()
                        .map(|fact| format!("{} · {} · {}", fact.id, fact.category, fact.content))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            }
            "clear" => {
                self.database(|db| {
                    db.execute("DELETE FROM conversations", [])?;
                    db.execute_batch(
                        "INSERT INTO message_search(message_search) VALUES('optimize');
                        INSERT INTO fact_search(fact_search) VALUES('optimize');
                        VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
                    )?;
                    Ok(())
                })
                .await?;
                self.reset()?;
                Ok("All stored conversations and facts cleared.".into())
            }
            command if command.starts_with("update ") => {
                let (id, content) = command[7..]
                    .trim()
                    .split_once(' ')
                    .ok_or("Supply a memory ID and its replacement")?;
                let id = id.parse::<i64>()?;
                let content = content.trim().to_owned();
                if id < 1
                    || content.is_empty()
                    || content.len() > 420
                    || sensitive(&content)
                    || content.chars().any(char::is_control)
                {
                    return Err("A replacement must be a short, non-sensitive statement".into());
                }
                if !self
                    .database(move |db| storage::update(db, id, &content))
                    .await?
                {
                    return Err("Saved memory ID not found".into());
                }
                Ok(format!("Memory {id} updated."))
            }
            command if command.starts_with("search ") => {
                let hits = self.search(command[7..].trim(), 0).await?;
                Ok(if hits.is_empty() {
                    "No relevant memories.".into()
                } else {
                    context::notes(&hits, self.settings.retrieved_tokens).join("\n")
                })
            }
            command if command.starts_with("delete ") => {
                let id = command[7..].trim().parse::<i64>()?;
                if id < 1 {
                    return Err("Enter a valid memory ID".into());
                }
                let found = self.database(move |db| storage::delete(db, id)).await?;
                if !found {
                    return Err("Saved memory ID not found".into());
                }
                Ok(format!("Memory {id} deleted."))
            }
            _ => Err("Use /memory list, search QUERY, update ID TEXT, delete ID, or clear".into()),
        }
    }
}

#[derive(Default)]
pub struct Recall {
    pub hits: Vec<storage::Hit>,
    pub web_query: Option<String>,
}

pub fn prefix(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(text.len().min(limit))]
}

fn sensitive(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "password",
        "passphrase",
        "api key",
        "api_key",
        "secret",
        "bearer ",
        "credential",
        "private key",
        "recovery phrase",
        "sk-",
        "ghp_",
        "github_pat_",
        "akia",
        "access token",
    ]
    .iter()
    .any(|secret| text.contains(secret))
}

fn words(text: &str) -> Vec<String> {
    terms(text).take(12).collect()
}

fn terms(text: &str) -> impl Iterator<Item = String> + '_ {
    let mut seen = HashSet::new();
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| (2..=45).contains(&word.len()))
        .map(str::to_lowercase)
        .map(|word| match word.as_str() {
            "prefers" | "preferred" | "preference" | "preferences" => "prefer".into(),
            _ => word,
        })
        .filter(|word| {
            ![
                "and",
                "are",
                "can",
                "could",
                "did",
                "for",
                "from",
                "have",
                "how",
                "its",
                "me",
                "my",
                "of",
                "please",
                "recall",
                "remember",
                "said",
                "tell",
                "that",
                "the",
                "this",
                "to",
                "was",
                "were",
                "what",
                "when",
                "which",
                "with",
                "would",
                "you",
                "your",
                "previous",
                "conversation",
                "last",
                "time",
                "do",
                "in",
                "is",
                "it",
                "our",
                "we",
                "about",
                "again",
                "discuss",
                "discussed",
                "talked",
                "say",
            ]
            .contains(&word.as_str())
        })
        .filter(move |word| seen.insert(word.clone()))
}

fn recall_intent(input: &str) -> bool {
    let lower = input.to_lowercase();
    !explicit_fact(input)
        && [
            "remember",
            "recall",
            "previous",
            "last time",
            "we discussed",
            "we decided",
            "you said",
            "did i",
            "did we",
            "my ",
            "our ",
            "again",
            "earlier",
        ]
        .iter()
        .any(|word| lower.contains(word))
}

fn explicit_fact(input: &str) -> bool {
    input.len() <= 420
        && !input.contains(['?', '\n', '\r'])
        && !sensitive(input)
        && [
            "i prefer ",
            "my ",
            "our project ",
            "we decided ",
            "i use ",
            "remember that ",
        ]
        .iter()
        .any(|prefix| input.trim().to_lowercase().starts_with(prefix))
}

fn durable(input: &str) -> Option<(&'static str, String)> {
    if !explicit_fact(input) {
        return None;
    }
    let lower = input.trim().trim_end_matches('.').to_lowercase();
    if [
        "currently",
        "right now",
        " today",
        " this week",
        "battery",
        "temperature",
        "usage",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
    {
        return None;
    }
    if let Some(value) = lower.strip_prefix("i prefer ") {
        let slot = match value {
            "dark mode" | "light mode" | "dark themes" | "light themes" => "theme",
            "tabs" | "spaces" => "indentation",
            _ => "",
        };
        if !slot.is_empty() {
            return Some(("preference", slot.into()));
        }
    }
    if let Some(rest) = lower
        .strip_prefix("my ")
        .or_else(|| lower.strip_prefix("our project "))
    {
        let (subject, value) = rest
            .split_once(" is ")
            .or_else(|| rest.split_once(" are "))?;
        let terms = words(subject);
        if terms.is_empty() || terms.len() > 5 || value.is_empty() {
            return None;
        }
        let category = if subject.contains("prefer")
            || subject.contains("favorite")
            || subject.contains("favourite")
        {
            "preference"
        } else if subject.contains("project") || lower.starts_with("our project ") {
            "project"
        } else {
            "fact"
        };
        return Some((category, terms.join(" ")));
    }
    if let Some(rest) = lower.strip_prefix("i prefer ")
        && let Some((subject, value)) = rest
            .split_once(" to be ")
            .or_else(|| rest.split_once(" for ").map(|(v, s)| (s, v)))
        && !value.is_empty()
        && !words(subject).is_empty()
    {
        return Some(("preference", words(subject).join(" ")));
    }
    if let Some(rest) = lower.strip_prefix("we decided ")
        && let Some((subject, value)) = rest.split_once(':')
        && !value.is_empty()
        && !words(subject).is_empty()
    {
        return Some(("decision", words(subject).join(" ")));
    }
    None
}

fn grounded(value: &str, source: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && !sensitive(value)
        && !value.chars().any(char::is_control)
        && words(value).iter().all(|word| words(source).contains(word))
        && !words(value).is_empty()
}

fn validated_fact(call: needle::Call, source: &str) -> Option<(String, String)> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Args {
        category: String,
        subject: String,
    }
    if call.name != "save_memory" || !explicit_fact(source) {
        return None;
    }
    let args: Args = serde_json::from_value(call.arguments).ok()?;
    if !["preference", "project", "configuration", "decision", "fact"]
        .contains(&args.category.as_str())
        || !grounded(&args.subject, source, 60)
    {
        return None;
    }
    Some((args.category, words(&args.subject).join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDatabase(PathBuf);
    impl TestDatabase {
        fn new() -> Result<Self> {
            let path = std::env::temp_dir().join(format!("jarvis-memory-{}", conversation_id()?));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
        fn settings(&self, cross_conversation: bool) -> Settings {
            Settings {
                database: Some(self.0.join("memory.sqlite")),
                cross_conversation,
                ..Settings::default()
            }
        }
    }
    impl Drop for TestDatabase {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn memory_persists_and_replaces_facts_with_explicit_scope() -> Result<()> {
        let db = TestDatabase::new()?;
        let first = Memory::open(&db.settings(false))?.unwrap();
        first
            .save(
                "My preferred editor is Emacs.",
                "I'll remember Emacs.",
                None,
            )
            .await?;
        first
            .save(
                "My preferred editor is Neovim.",
                "I'll remember Neovim.",
                None,
            )
            .await?;
        first
            .save("My API key is sk-example.", "Keep it private.", None)
            .await?;
        first
            .save(
                "How do I build Polaris?",
                "Run make polaris-release.",
                Some("fixture tool result"),
            )
            .await?;
        drop(first);

        let private = Memory::open(&db.settings(false))?.unwrap();
        assert!(
            private
                .prepare("What editor did I prefer?", 0)
                .await
                .hits
                .is_empty()
        );
        let mut shared = Memory::open(&db.settings(true))?.unwrap();
        assert!(
            shared
                .prepare("Write a poem about editors.", 0)
                .await
                .hits
                .is_empty()
        );
        let hits = shared.prepare("What editor did I prefer?", 0).await.hits;
        assert!(!hits.is_empty());
        assert!(hits[0].content.contains("Neovim"));
        assert!(hits.iter().all(|hit| !hit.content.contains("Emacs")));
        assert!(
            shared
                .search("Polaris release", 0)
                .await?
                .iter()
                .any(|hit| hit.role == "assistant")
        );
        assert!(shared.search("API key", 0).await?.is_empty());
        let id = hits[0].id;
        shared
            .manage(&format!("update {id} My preferred editor is Helix."))
            .await?;
        assert!(
            shared.search("editor", 0).await?[0]
                .content
                .contains("Helix")
        );
        shared.manage(&format!("delete {id}")).await?;
        assert!(shared.search("editor", 0).await?.is_empty());
        shared.manage("clear").await?;
        assert!(shared.search("Polaris", 0).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn needle_start_failure_uses_deterministic_memory() -> Result<()> {
        let db = TestDatabase::new()?;
        let mut settings = db.settings(true);
        settings.needle_enabled = true;
        settings.needle_python = Some(db.0.join("missing-python"));
        let memory = Memory::open(&settings)?.unwrap();
        memory
            .save("My favourite language is Rust.", "Got it.", None)
            .await?;
        assert!(
            !memory
                .prepare("What is my favourite language?", 0)
                .await
                .hits
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "explicit backend benchmark"]
    async fn fts_benchmark() -> Result<()> {
        let db = TestDatabase::new()?;
        let memory = Memory::open(&db.settings(true))?.unwrap();
        for i in 0..400 {
            memory
                .save(
                    &format!("Question about module number {i}"),
                    &format!("Module {i} has dedicated build instructions."),
                    None,
                )
                .await?;
        }
        memory
            .save(
                "Where is the Vesper configuration?",
                "The Vesper configuration lives in the ocean profile.",
                None,
            )
            .await?;
        let mut elapsed = Vec::new();
        let mut correct = 0;
        for _ in 0..60 {
            let start = Instant::now();
            let hits = memory.search("Vesper ocean profile", 0).await?;
            elapsed.push(start.elapsed().as_micros());
            correct += usize::from(hits.first().is_some_and(|hit| hit.role == "assistant"));
        }
        elapsed.sort_unstable();
        println!(
            "401 turns, {correct}/60 top-hit recall, p50 {} µs, p95 {} µs",
            elapsed[30], elapsed[57]
        );
        assert_eq!(correct, 60);
        Ok(())
    }
}
