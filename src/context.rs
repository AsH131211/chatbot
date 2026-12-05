use crate::{
    Result,
    config::Config,
    tools::{command, run},
};
use serde_json::Value;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, task::JoinHandle};

pub async fn active_window() -> Result<Value> {
    Ok(serde_json::from_str(
        &command("hyprctl", &["-j", "activewindow"]).await?,
    )?)
}

fn excluded(config: &Config, window: &Value) -> bool {
    let Some(class) = window["class"].as_str().filter(|class| !class.is_empty()) else {
        return true;
    };
    let class = class.to_lowercase();
    config
        .screen_exclusions
        .iter()
        .any(|item| !item.is_empty() && class.contains(&item.to_lowercase()))
}

#[derive(Clone, Copy)]
struct Region {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

impl Region {
    fn read(window: &Value) -> Result<Self> {
        let coordinate = |key: &str, index: usize| {
            window[key][index]
                .as_i64()
                .filter(|value| (-65536..=65536).contains(value))
                .ok_or("Window geometry unavailable")
        };
        let region = Self {
            x: coordinate("at", 0)?,
            y: coordinate("at", 1)?,
            width: coordinate("size", 0)?,
            height: coordinate("size", 1)?,
        };
        if region.width <= 0 || region.height <= 0 {
            return Err("Empty window geometry".into());
        }
        Ok(region)
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

async fn check_capture(config: &Config, window: &Value, region: Region) -> Result<()> {
    if excluded(config, window) {
        return Err("Screen capture is disabled for this application".into());
    }
    let clients: Vec<Value> = serde_json::from_str(&command("hyprctl", &["-j", "clients"]).await?)?;
    for client in clients {
        if client["mapped"] == true
            && client["hidden"] != true
            && (client["workspace"]["id"] == window["workspace"]["id"] || client["pinned"] == true)
            && excluded(config, &client)
            && Region::read(&client)?.overlaps(region)
        {
            return Err("An excluded application overlaps the capture area".into());
        }
    }
    Ok(())
}

pub async fn capture(config: &Config) -> Result<Vec<u8>> {
    if !config.screen_capture {
        return Err("Enable screen capture in JARVIS Settings first".into());
    }
    let before = active_window().await?;
    let region = Region::read(&before)?;
    check_capture(config, &before, region).await?;
    let geometry = format!(
        "{},{} {}x{}",
        region.x, region.y, region.width, region.height
    );
    let image = run("grim", &["-g", &geometry, "-"], None, 32 * 1024 * 1024).await?;
    let after = active_window().await?;
    if ["address", "class", "at", "size", "workspace"]
        .iter()
        .any(|key| before[key] != after[key])
    {
        return Err("The active window changed during capture".into());
    }
    check_capture(config, &after, region).await?;
    Ok(image)
}

pub type SharedScreen = Arc<Mutex<Option<(u64, String)>>>;

pub async fn screen_text(config: &Config, cache: &SharedScreen) -> Result<String> {
    let image = capture(config).await?;
    let mut hash = DefaultHasher::new();
    image.hash(&mut hash);
    let fingerprint = hash.finish();
    let mut cache = cache.lock().await;
    if let Some((previous, text)) = &*cache
        && *previous == fingerprint
    {
        return Ok(text.clone());
    }
    let result = run("tesseract", &["stdin", "stdout"], Some(image), 32 * 1024).await?;
    let mut text = String::from_utf8_lossy(&result).trim().to_owned();
    if text.is_empty() {
        text = "No text detected in the active window.".into();
    }
    *cache = Some((fingerprint, text.clone()));
    Ok(text)
}

pub struct ScreenMonitor {
    cache: SharedScreen,
    watcher: Option<JoinHandle<()>>,
}

impl ScreenMonitor {
    pub fn new(config: &Config) -> Self {
        let cache = SharedScreen::default();
        let watcher = config
            .screen_poll_seconds
            .filter(|_| config.screen_capture)
            .map(|seconds| {
                let cache = cache.clone();
                let config = config.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(seconds)).await;
                        if screen_text(&config, &cache).await.is_err() {
                            *cache.lock().await = None;
                        }
                    }
                })
            });
        Self { cache, watcher }
    }

    pub fn cache(&self) -> &SharedScreen {
        &self.cache
    }
}

impl Drop for ScreenMonitor {
    fn drop(&mut self) {
        if let Some(watcher) = &self.watcher {
            watcher.abort();
        }
    }
}
