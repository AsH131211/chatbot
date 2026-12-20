//! Control the preferred browser over a private pipe when it supports CDP.
//! Page data never supplies code or commands. Only the fixed DOM reader runs.
use crate::Result;
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{os::fd::AsRawFd, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::{Child, Command},
    time::{sleep, timeout},
};

#[derive(Clone, Debug)]
pub enum Task {
    Open,
    Visit { url: Url, summarize: bool },
    Read { summarize: bool },
    Follow { index: usize, summarize: bool },
}

fn destination(input: &str) -> Result<Url> {
    let url = if input.contains("://") {
        Url::parse(input)?
    } else {
        Url::parse(&format!("https://{input}"))?
    };
    if !crate::research::public_url(&url)
        || !url.username().is_empty()
        || url.password().is_some()
        || input.len() > 4096
        || input.chars().any(char::is_whitespace)
    {
        return Err("Use a public HTTP or HTTPS address without credentials.".into());
    }
    Ok(url)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Target {
    name: String,
    id: String,
    program: String,
}

impl Target {
    async fn preferred() -> Result<Self> {
        let app = crate::desktop::bridge(&json!({"op":"browser"})).await?;
        Ok(serde_json::from_str(&app)?)
    }

    // Only pass debugging flags to known direct browser executables. Desktop
    // wrappers (including Flatpak) must be launched through their desktop ID.
    fn pipe_program(&self) -> Option<&str> {
        let name = std::path::Path::new(&self.program).file_name()?.to_str()?;
        matches!(
            name,
            "brave"
                | "brave-browser"
                | "brave-browser-stable"
                | "chromium"
                | "chromium-browser"
                | "google-chrome"
                | "google-chrome-stable"
                | "vivaldi"
                | "vivaldi-stable"
                | "microsoft-edge"
                | "microsoft-edge-stable"
        )
        .then_some(&self.program)
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    target: Target,
    // None opens the browser, Some(url) navigates. Read only reuses the last page.
    url: Option<Url>,
    read_only: bool,
    pub summarize: bool,
}

impl Request {
    pub fn name(&self) -> &str {
        &self.target.name
    }

    pub fn preview(&self) -> String {
        let name = self.name();
        let read = if self.summarize {
            "Read and summarize"
        } else {
            "Read"
        };
        match (self.target.pipe_program(), self.read_only, &self.url) {
            (Some(_), true, _) => {
                format!("{read} the current page in the private JARVIS {name} tab.")
            }
            (Some(_), false, Some(url)) => {
                format!("{read} this page in a private {name} tab:\n{url}")
            }
            (Some(_), false, None) => format!("Open a private {name} window for JARVIS."),
            (None, true, Some(url)) => {
                format!("{read} the last public URL separately from {name}:\n{url}")
            }
            (None, false, Some(url)) => {
                format!("Open in {name}. {read} a separate public copy:\n{url}")
            }
            (None, _, None) => format!("Open {name}."),
        }
    }
}

impl Task {
    pub fn search(query: &str, summarize: bool) -> Result<Self> {
        if query.trim().is_empty() || query.len() > 1500 {
            return Err("Enter a search query of up to 1,500 bytes.".into());
        }
        let url = Url::parse_with_params("https://duckduckgo.com/", [("q", query.trim())])?;
        Ok(Self::Visit { url, summarize })
    }

    pub fn visit(value: &str, summarize: bool) -> Result<Self> {
        Ok(Self::Visit {
            url: destination(value)?,
            summarize,
        })
    }
}

// Match explicit browser instructions before generic application launch or research.
// Preserve the user's spelling in URLs, paths and search terms.
pub fn parse(input: &str) -> Option<Result<Task>> {
    let mut text = input.trim();
    let mut lower = text.to_ascii_lowercase();
    for prefix in [
        "please ",
        "can you ",
        "could you ",
        "open my browser and ",
        "open my preferred browser and ",
        "open my default browser and ",
        "open the browser and ",
        "open a browser and ",
        "open browser and ",
        "open browser then ",
        "in the browser, ",
        "in browser ",
    ] {
        if lower.starts_with(prefix) {
            text = text[prefix.len()..].trim();
            lower = text.to_ascii_lowercase();
        }
    }
    let mut summarize = false;
    for suffix in [
        " and summarize the results",
        " and summarise the results",
        " and summarize it",
        " and summarise it",
        " and summarize",
        " and summarise",
        " and fetch the content",
        " and fetch content",
        " and read it",
        " in my browser",
        " in my preferred browser",
        " in the browser",
        " in browser",
    ] {
        if lower.ends_with(suffix) {
            summarize |= suffix.contains("summari");
            text = text[..text.len() - suffix.len()].trim();
            lower = text.to_ascii_lowercase();
        }
    }
    match lower.trim_end_matches(['.', '!']) {
        "open browser"
        | "open the browser"
        | "open a browser"
        | "launch browser"
        | "open my browser"
        | "open my preferred browser"
        | "open preferred browser"
        | "open default browser"
        | "open my default browser"
        | "open web browser"
        | "browser" => return Some(Ok(Task::Open)),
        "read page"
        | "read this page"
        | "read the page"
        | "read the current page"
        | "read current page"
        | "fetch content"
        | "fetch the content"
        | "fetch page content"
        | "fetch its content"
        | "show results" => return Some(Ok(Task::Read { summarize })),
        "summarize it"
        | "summarise it"
        | "summarize this page"
        | "summarize the page"
        | "summarize page"
        | "summarize the results"
        | "summarise this page"
        | "summarize current page" => return Some(Ok(Task::Read { summarize: true })),
        _ => {}
    }
    for prefix in [
        "search the browser for ",
        "search on the browser for ",
        "search on browser for ",
        "search the internet for ",
        "search in my browser for ",
        "search in my preferred browser for ",
        "search in the browser for ",
        "search in browser for ",
        "search in browser ",
        "search the web for ",
        "search for ",
        "search ",
        "look up ",
        "google ",
    ] {
        if lower.starts_with(prefix) {
            let query = text[prefix.len()..].trim();
            let mut result = Task::search(query, summarize);
            if prefix == "google "
                && let Ok(Task::Visit { url, .. }) = &mut result
            {
                *url =
                    Url::parse_with_params("https://www.google.com/search", [("q", query)]).ok()?;
            }
            return Some(result);
        }
    }
    for prefix in [
        "open ",
        "visit ",
        "go to ",
        "browse ",
        "fetch content from ",
        "fetch ",
        "read ",
        "summarize ",
        "summarise ",
    ] {
        let Some(rest) = lower.strip_prefix(prefix) else {
            continue;
        };
        let name = rest.trim_start_matches("the ");
        if let Some(rank) = name
            .strip_suffix(" result")
            .or_else(|| name.strip_suffix(" link"))
            .or_else(|| name.strip_prefix("result "))
            .or_else(|| name.strip_prefix("link "))
        {
            let index = match rank {
                "first" => 1,
                "second" => 2,
                "third" => 3,
                "fourth" => 4,
                "fifth" => 5,
                _ => rank.parse().ok()?,
            };
            return Some(Ok(Task::Follow {
                index,
                summarize: summarize || prefix.starts_with("summari"),
            }));
        }
        if prefix == "read " && !rest.contains("://") {
            continue;
        }
        if rest.contains("://")
            || (rest.contains('.')
                && !rest.contains(' ')
                && !rest.ends_with(".desktop")
                && !rest.ends_with('.'))
        {
            return Some(Task::visit(
                text[prefix.len()..].trim(),
                summarize || prefix.starts_with("summari"),
            ));
        }
    }
    None
}

#[derive(Deserialize)]
struct Page {
    title: String,
    url: String,
    text: String,
    links: Vec<(String, String)>,
}

#[derive(Default)]
pub struct Browser {
    target: Option<Target>,
    tab: Option<Tab>,
    last_url: Option<Url>,
    links: Vec<(String, Url)>,
}

impl Browser {
    pub async fn prepare(&self, task: Task) -> Result<Request> {
        self.resolve(task, Target::preferred().await?)
    }

    fn resolve(&self, task: Task, target: Target) -> Result<Request> {
        let (url, read_only, summarize) = match task {
            Task::Open => (None, false, false),
            Task::Visit { url, summarize } => (Some(url), false, summarize),
            Task::Follow { index, summarize } => {
                let (_, url) = index
                    .checked_sub(1)
                    .and_then(|i| self.links.get(i))
                    .ok_or("Read a page first and choose one of its numbered links.")?;
                (Some(url.clone()), false, summarize)
            }
            Task::Read { summarize } => {
                if self.target.as_ref() != Some(&target)
                    || (self.tab.is_none() && self.last_url.is_none())
                {
                    return Err("Open a page with JARVIS in your preferred browser first.".into());
                }
                (self.last_url.clone(), true, summarize)
            }
        };
        Ok(Request {
            target,
            url,
            read_only,
            summarize,
        })
    }

    pub async fn run(&mut self, request: Request) -> Result<String> {
        if Target::preferred().await? != request.target {
            return Err("Your preferred browser changed after preview. Please try again.".into());
        }
        timeout(Duration::from_secs(40), self.perform(request))
            .await
            .map_err(|_| "The browser timed out. Try reading the page again.")?
    }

    async fn perform(&mut self, request: Request) -> Result<String> {
        let Request {
            target,
            url,
            read_only,
            ..
        } = request;
        if self.target.as_ref() != Some(&target) {
            *self = Self {
                target: Some(target.clone()),
                ..Self::default()
            };
        }
        let Some(program) = target.pipe_program() else {
            if !read_only {
                crate::tools::launch_app(&target.id, url.as_ref()).await?;
                self.last_url = url.clone();
                self.links.clear();
            }
            let Some(url) = url else {
                return Ok(format!("Opened {}.", target.name));
            };
            // Never attach to a personal profile or inspect a different browser.
            let text = crate::research::extract(url.as_str())
                .await
                .map_err(|e| format!("Could not read a separate public copy of {url}: {e}"))?;
            return Ok(format!(
                "Public copy fetched separately from {}.\n{text}",
                target.name
            ));
        };
        if let Some(tab) = self.tab.as_mut()
            && tab.child.try_wait()?.is_some()
        {
            self.tab = None;
            self.links.clear();
        }
        if self.tab.is_none() {
            if read_only {
                return Err("Open a page in the JARVIS browser first.".into());
            }
            let root = PathBuf::from(
                std::env::var_os("XDG_RUNTIME_DIR").ok_or("Missing desktop runtime")?,
            )
            .join("jarvis")
            .join(
                std::path::Path::new(program)
                    .file_name()
                    .ok_or("Missing browser program")?,
            );
            self.tab = Some(Tab::start(program, root, false).await?);
        }
        let tab = self.tab.as_mut().unwrap();
        tab.call("Page.bringToFront", json!({})).await?;
        if !read_only && url.is_none() {
            return Ok(format!("Opened the private JARVIS {} window.", target.name));
        }
        self.links.clear();
        if let Some(url) = url {
            tab.navigate(url.as_str()).await?;
        }
        let page = tab.read().await?;
        destination(&page.url)?;
        let mut output = format!("{}\n{}\n", page.title, page.url);
        for (label, href) in page.links {
            if let Ok(url) = destination(&href)
                && !self.links.iter().any(|(_, u)| u == &url)
            {
                self.links.push((label, url));
                if self.links.len() == 10 {
                    break;
                }
            }
        }
        for (i, (label, _)) in self.links.iter().enumerate() {
            output.push_str(&format!("\n[{}] {}", i + 1, label));
        }
        output.push_str("\n\n");
        output.push_str(&page.text);
        Ok(output)
    }
}

struct Tab {
    child: Child,
    pipe: BufReader<UnixStream>,
    id: u64,
    session: Option<String>,
}

impl Tab {
    async fn start(program: &str, profile: PathBuf, headless: bool) -> Result<Self> {
        let (stream, child) = UnixStream::pair()?;
        let child = child.into_std()?;
        child.set_nonblocking(false)?;
        // Duplicate above the reserved descriptors so dup2 cannot clobber its input.
        let fd = child.as_raw_fd();
        let mut command = Command::new(program);
        command
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--remote-debugging-pipe",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--incognito",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if headless {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .kill_on_drop(true);
        if headless {
            command.arg("--headless");
        } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            command.arg("--ozone-platform=wayland");
        }
        command.arg("about:blank");
        // SAFETY: child is alive through spawn. Only async-signal-safe syscalls
        // run after fork. Chromium reads CDP on fd 3 and writes on fd 4.
        unsafe {
            command.pre_exec(move || {
                let copy = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5);
                if copy < 0 || libc::dup2(copy, 3) < 0 || libc::dup2(copy, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let process = command
            .spawn()
            .map_err(|e| format!("Could not start {program}: {e}"))?;
        drop(child);
        let mut tab = Self {
            child: process,
            pipe: BufReader::new(stream),
            id: 0,
            session: None,
        };
        let mut target = None;
        for _ in 0..40 {
            let list = tab.call("Target.getTargets", json!({})).await?;
            target = list["targetInfos"]
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| item["type"] == "page" && item["url"] == "about:blank")
                })
                .map(|item| item["targetId"].clone());
            if target.is_some() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let attached = tab
            .call(
                "Target.attachToTarget",
                json!({"targetId":target.ok_or("The browser did not create its tab")?,"flatten":true}),
            )
            .await?;
        tab.session = Some(
            attached["sessionId"]
                .as_str()
                .ok_or("Unable to attach to the browser")?
                .into(),
        );
        tab.call("Page.enable", json!({})).await?;
        tab.call("Page.setLifecycleEventsEnabled", json!({"enabled":true}))
            .await?;
        Ok(tab)
    }

    async fn receive(&mut self) -> Result<Value> {
        let mut bytes = Vec::new();
        (&mut self.pipe)
            .take(2 * 1024 * 1024)
            .read_until(0, &mut bytes)
            .await?;
        if bytes.pop() != Some(0) {
            return Err("The browser connection closed or exceeded its limit.".into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let mut packet = json!({"id":self.id,"method":method,"params":params});
        if let Some(session) = &self.session {
            packet["sessionId"] = json!(session);
        }
        let mut bytes = serde_json::to_vec(&packet)?;
        bytes.push(0);
        self.pipe.get_mut().write_all(&bytes).await?;
        loop {
            let mut response = self.receive().await?;
            if response["id"] == self.id {
                if let Some(error) = response.get("error") {
                    return Err(format!("Browser: {}", error["message"]).into());
                }
                return Ok(response["result"].take());
            }
        }
    }

    async fn navigate(&mut self, url: &str) -> Result<()> {
        let result = self.call("Page.navigate", json!({"url":url})).await?;
        if let Some(error) = result.get("errorText") {
            return Err(format!("Navigation failed: {error}").into());
        }
        if let Some(loader) = result.get("loaderId") {
            loop {
                let event = self.receive().await?;
                if event["method"] == "Page.lifecycleEvent"
                    && event["params"]["loaderId"] == *loader
                    && event["params"]["name"] == "DOMContentLoaded"
                {
                    break;
                }
            }
        }
        Ok(())
    }

    async fn read(&mut self) -> Result<Page> {
        // Read in an isolated world so sites cannot replace DOM accessors in
        // our script. The model and user never supply JavaScript.
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        let world = self
            .call(
                "Page.createIsolatedWorld",
                json!({"frameId":tree["frameTree"]["frame"]["id"],"worldName":"jarvis-reader"}),
            )
            .await?;
        let script = r#"(() => {
            const main = document.querySelector('main, article, [role=main]') || document.body;
            const search = location.search.includes('q=') &&
              (location.hostname === 'duckduckgo.com' || location.hostname === 'www.google.com');
            // Search menus often render before results. Never offer their links as results.
            const links = search
              ? document.querySelectorAll('a[data-testid="result-title-a"], a.result__a, a:has(h3)')
              : main.querySelectorAll('a[href]');
            return {title: document.title.slice(0,250), url:location.href, search,
              text: main.innerText.trim().slice(0,18000),
              links: Array.from(links).filter(a=>a.innerText.trim() && a.getClientRects().length && /^https?:/.test(a.href))
                .slice(0,30).map(a=>[a.innerText.trim().replace(/\s+/g,' ').slice(0,120), a.href.slice(0,4097)])};
        })()"#;
        for attempt in 0..24 {
            sleep(Duration::from_millis(250)).await;
            let mut result=self.call("Runtime.evaluate",json!({"expression":script,"contextId":world["executionContextId"],"returnByValue":true})).await?;
            let search = result["result"]["value"]["search"] == true;
            let page: Page = serde_json::from_value(result["result"]["value"].take())
                .map_err(|_| "Page changed while reading. Try reading it again.")?;
            if attempt == 23 || (!page.text.is_empty() && (!search || !page.links.is_empty())) {
                return Ok(page);
            }
        }
        unreachable!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_pipe_browsers_preview_the_separate_public_fetch() -> Result<()> {
        let target = Target {
            name: "Firefox".into(),
            id: "firefox.desktop".into(),
            program: "/usr/bin/firefox".into(),
        };
        let mut browser = Browser::default();
        let task = parse("Search in my browser for Rust & GTK").unwrap()?;
        let request = browser.resolve(task, target.clone())?;
        assert!(request.preview().contains("Firefox"));
        assert!(request.preview().contains("separate public copy"));
        assert!(request.preview().contains("Rust+%26+GTK"));
        let read = Task::Read { summarize: true };
        assert!(browser.resolve(read.clone(), target.clone()).is_err());
        browser.target = Some(target.clone());
        browser.last_url = request.url;
        let reread = browser.resolve(read, target)?;
        assert!(reread.read_only && reread.summarize);
        assert!(reread.preview().contains("Rust+%26+GTK"));
        Ok(())
    }

    #[test]
    fn understands_browser_workflows_and_preserves_arguments() -> Result<()> {
        let Some(Ok(Task::Visit {
            url,
            summarize: true,
        })) = parse("Open the browser and search for Rust & GTK and summarize the results")
        else {
            panic!()
        };
        assert_eq!(url.query_pairs().next().unwrap().1, "Rust & GTK");
        assert!(matches!(parse("Open browser"), Some(Ok(Task::Open))));
        assert!(matches!(
            parse("read this page"),
            Some(Ok(Task::Read { .. }))
        ));
        assert!(parse("open Calculator").is_none());
        assert!(parse("how do I search the browser?").is_none());
        assert!(parse("read file notes.txt").is_none());
        assert!(parse("fetch http://127.0.0.1/private").unwrap().is_err());
        assert!(parse("open file:///etc/passwd").unwrap().is_err());
        assert!(Task::visit("https://a:b@example.com", false).is_err());
        let mut browser = Browser::default();
        browser
            .links
            .push(("Docs".into(), Url::parse("https://example.org/MixedCase")?));
        let target = Target {
            name: "Brave".into(),
            id: "brave-browser.desktop".into(),
            program: "brave".into(),
        };
        let link = browser.resolve(parse("open the first result").unwrap()?, target.clone())?;
        assert!(link.preview().contains("Brave"));
        assert!(parse("open Chromium").is_none());
        assert!(matches!(
            parse("open my preferred browser"),
            Some(Ok(Task::Open))
        ));
        assert!(link.preview().contains("example.org/MixedCase"));
        assert!(
            browser
                .resolve(parse("open result 2").unwrap()?, target)
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "starts the preferred headless Chromium-family browser with an isolated disposable profile"]
    async fn chromium_reads_rendered_content_and_links() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("jarvis-chrome-test-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let result = timeout(Duration::from_secs(20),async {
            let target = Target::preferred().await?;
            let program = target.pipe_program().ok_or("Default browser does not support private pipes")?;
            let mut tab=Tab::start(program,dir.clone(),true).await?;
            tab.navigate("data:text/html,<title>Demo</title><main><a href='https://example.org/path'>Article</a><script>document.write('dynamic text')</script></main>").await?;
            let page=tab.read().await?;
            assert!(page.text.contains("dynamic text"));
            assert_eq!(page.links[0].1,"https://example.org/path");
            assert_eq!(page.title,"Demo");
            tab.navigate("data:text/html,<main>Another page</main>").await?;
            assert_eq!(tab.read().await?.text,"Another page");
            tab.child.kill().await?;
            Ok::<_,Box<dyn std::error::Error+Send+Sync>>(())
        }).await;
        let _ = std::fs::remove_dir_all(dir);
        result?
    }
}
