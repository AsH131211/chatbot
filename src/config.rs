use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub main_model: PathBuf,
    pub workspace_root: Option<PathBuf>,
    pub main_server_port: Option<std::num::NonZeroU16>,
    pub command_model: Option<PathBuf>,
    pub agent_tools: Vec<String>,
    pub mcp_connections: Vec<crate::mcp::Connection>,
    pub vision_model: Option<PathBuf>,
    pub vision_projector: Option<PathBuf>,
    pub gpu_layers: u32,
    pub context_tokens: u32,
    pub threads: u32,
    pub memory: crate::memory::Settings,
    pub kv_cache_type: Option<crate::inference::KvType>,
    pub web_search: crate::research::settings::Settings,
    pub search_url: Option<String>,
    pub system_notifications: bool,
    pub screen_capture: bool,
    pub screen_poll_seconds: Option<u64>,
    pub screen_exclusions: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            main_model: PathBuf::new(),
            workspace_root: None,
            main_server_port: None,
            command_model: None,
            agent_tools: crate::agent::default_tools(),
            mcp_connections: Vec::new(),
            vision_model: None,
            vision_projector: None,
            gpu_layers: 0,
            context_tokens: 2048,
            threads: 6,
            memory: Default::default(),
            kv_cache_type: None,
            web_search: Default::default(),
            search_url: None,
            system_notifications: false,
            screen_capture: false,
            screen_poll_seconds: None,
            screen_exclusions: vec!["keepass".into(), "bitwarden".into(), "1password".into()],
        }
    }
}

pub fn path() -> PathBuf {
    if let Some(path) = std::env::var_os("JARVIS_CONFIG") {
        return path.into();
    }
    let root = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    root.join("jarvis/config.json")
}

pub fn load() -> crate::Result<Config> {
    match fs::read(path()) {
        Ok(bytes) => decode(&bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(error.into()),
    }
}

fn decode(input: &[u8]) -> crate::Result<Config> {
    let mut value: serde_json::Value = serde_json::from_slice(input)?;
    if let Some(fields) = value.as_object_mut() {
        // Accept settings from releases that included speech and dictation.
        for key in [
            "voice",
            "voice_headphones",
            "voice_python",
            "zipformer_model",
            "whisper_model",
            "ten_vad_library",
            "capture_device",
            "playback_device",
            "kokoro_model",
            "kokoro_voice",
            "kokoro_speed",
            "voice_pitch_semitones",
            "piper_model",
            "wake_phrase",
        ] {
            fields.remove(key);
        }
    }
    validate(serde_json::from_value(value)?)
}

fn validate(settings: Config) -> crate::Result<Config> {
    settings.web_search.validate()?;
    settings.memory.validate()?;
    crate::mcp::validate(&settings.mcp_connections)?;
    if settings.agent_tools.len() > 12
        || !settings
            .agent_tools
            .iter()
            .all(|name| crate::agent::is_builtin(name))
    {
        return Err("Agent tool selection contains an unknown local tool".into());
    }
    if !(512..=65536).contains(&settings.context_tokens) || !(1..=64).contains(&settings.threads) {
        return Err("Invalid context size or thread count".into());
    }
    if settings.vision_model.is_some() != settings.vision_projector.is_some() {
        return Err("Vision requires both the GGUF model and its matching projector".into());
    }
    if settings
        .screen_poll_seconds
        .is_some_and(|seconds| !(5..=300).contains(&seconds))
    {
        return Err("Screen polling interval must be between 5 and 300 seconds".into());
    }
    Ok(settings)
}

pub fn save(input: &str) -> crate::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let settings = decode(input.as_bytes())?;
    let path = path();
    let parent = path
        .parent()
        .ok_or("Configuration requires a parent directory")?;
    fs::create_dir_all(parent)?;
    let candidate = parent.join(format!(".jarvis-config-{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&candidate)?;
    let result = (|| -> crate::Result<()> {
        file.write_all(&serde_json::to_vec_pretty(&settings)?)?;
        file.sync_all()?;
        fs::rename(&candidate, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(candidate);
    }
    result
}
