use crate::{Result, config::Config};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub async fn run(
    program: &str,
    args: &[&str],
    input: Option<Vec<u8>>,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut command = Command::new(program);
    command.args(args);
    run_command(command, input, limit).await
}

pub async fn run_command(
    mut command: Command,
    input: Option<Vec<u8>>,
    limit: usize,
) -> Result<Vec<u8>> {
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = child.stdout.take().unwrap().take((limit + 1) as u64);
    let mut stderr = child.stderr.take().unwrap().take(4097);
    let mut output = Vec::new();
    let mut diagnostics = Vec::new();
    let status = tokio::time::timeout(Duration::from_secs(20), async {
        let input_task = async {
            if let Some(bytes) = input {
                child.stdin.take().unwrap().write_all(&bytes).await?;
            }
            Ok::<_, std::io::Error>(())
        };
        let (_, _, _) = tokio::try_join!(
            input_task,
            stdout.read_to_end(&mut output),
            stderr.read_to_end(&mut diagnostics)
        )?;
        drop((stdout, stderr));
        child.wait().await
    })
    .await??;
    if !status.success() {
        return Err(format!(
            "{program} exited with {status}. {}",
            String::from_utf8_lossy(&diagnostics).trim()
        )
        .into());
    }
    if output.len() > limit {
        return Err(format!("{program} produced more than {limit} bytes").into());
    }
    Ok(output)
}

// GUI processes may keep inherited pipes open for their entire lifetime.
// Wait for the launcher only, without attaching the new app to our output.
pub async fn launch(program: &str, args: &[&str]) -> Result<()> {
    let status = tokio::time::timeout(
        Duration::from_secs(15),
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await??;
    if !status.success() {
        return Err(format!("{program} could not launch the application ({status})").into());
    }
    Ok(())
}

pub async fn launch_app(desktop_id: &str, uri: Option<&reqwest::Url>) -> Result<()> {
    if !desktop_id.ends_with(".desktop")
        || !desktop_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || desktop_id.starts_with('-')
    {
        return Err("Expected a desktop entry ID such as org.gnome.Nautilus.desktop".into());
    }
    match uri {
        Some(url) => launch("gtk-launch", &[desktop_id, url.as_str()]).await,
        None => launch("gtk-launch", &[desktop_id]).await,
    }
}

pub async fn command(program: &str, args: &[&str]) -> Result<String> {
    let bytes = run(program, args, None, 32 * 1024).await?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

pub async fn processes() -> Result<String> {
    command(
        "/usr/bin/ps",
        &["-eo", "pid,pcpu,pmem,comm", "--sort=-pcpu"],
    )
    .await
    .map(|output| output.lines().take(18).collect::<Vec<_>>().join("\n"))
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    #[serde(skip)]
    WatchWindow(serde_json::Value),
    #[serde(skip)]
    Browser(crate::browser::Request),
    #[serde(skip)]
    Desktop {
        step: crate::desktop::Step,
        identity: Option<serde_json::Value>,
    },
    Conversation,
    System,
    Windows,
    Workspaces,
    Displays,
    Volume,
    Wifi,
    Bluetooth,
    Media,
    Processes,
    ActiveWindow,
    Clipboard,
    Copy {
        text: String,
    },
    Notify {
        title: String,
        message: String,
    },
    Timer {
        seconds: u32,
        label: String,
    },
    WifiRadio {
        enabled: bool,
    },
    BluetoothPower {
        enabled: bool,
    },
    Screen,
    DescribeScreen {
        question: String,
    },
    Screenshot {
        path: String,
    },
    Read {
        path: String,
    },
    Open {
        desktop_id: String,
    },
    Switch {
        workspace: u16,
    },
    SetVolume {
        percent: u8,
    },
    Playback {
        operation: Playback,
    },
    Power {
        operation: Power,
    },
    Execute {
        program: String,
        args: Vec<String>,
    },
    Create {
        path: String,
        content: String,
    },
    Edit {
        path: String,
        old: String,
        new: String,
    },
    Search {
        query: String,
    },
    Research {
        query: String,
    },
    Mcp {
        server: String,
        tool: String,
        arguments: serde_json::Value,
    },
    Github {
        repository: String,
    },
    Youtube {
        id: String,
    },
    Extract {
        url: String,
    },
    Find {
        directory: String,
        pattern: String,
    },
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Playback {
    Play,
    Pause,
    Next,
    Previous,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Power {
    Suspend,
    Reboot,
    Poweroff,
}

impl Action {
    pub fn terminal(command: String) -> Self {
        Self::Execute {
            program: "/usr/bin/bash".into(),
            args: vec!["--noprofile".into(), "--norc".into(), "-c".into(), command],
        }
    }

    pub fn terminal_preview(&self) -> Option<String> {
        let Self::Execute { program, args } = self else {
            return None;
        };
        if let [profile, rc, flag, command] = args.as_slice()
            && program == "/usr/bin/bash"
            && profile == "--noprofile"
            && rc == "--norc"
            && flag == "-c"
        {
            return Some(command.clone());
        }
        Some(
            std::iter::once(program)
                .chain(args)
                .map(|arg| {
                    if !arg.is_empty()
                        && arg
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"_./:-".contains(&byte))
                    {
                        arg.clone()
                    } else {
                        format!("'{}'", arg.replace('\'', "'\\''"))
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    pub fn requires_confirmation(&self) -> bool {
        !matches!(
            self,
            Self::Conversation
                | Self::System
                | Self::Windows
                | Self::Workspaces
                | Self::Displays
                | Self::Volume
                | Self::Wifi
                | Self::Bluetooth
                | Self::Media
                | Self::Processes
                | Self::ActiveWindow
        )
    }

    pub async fn execute(
        self,
        config: &Config,
        screen_cache: &crate::context::SharedScreen,
    ) -> Result<String> {
        match self {
            Self::WatchWindow(_) | Self::Browser(_) => {
                Err("Browser actions require the assistant session".into())
            }
            Self::Desktop { step, identity } => step.execute(identity).await,
            Self::Conversation => Err("No tool selected".into()),
            Self::System => {
                let (available, total) = crate::diagnostics::memory()?;
                let load = std::fs::read_to_string("/proc/loadavg")?;
                let gib = |kib| kib as f64 / 1_048_576.0;
                Ok(format!(
                    "Memory\n{:.1} GiB available / {:.1} GiB total\n\nLoad average\n{}",
                    gib(available),
                    gib(total),
                    load.split_whitespace()
                        .take(3)
                        .collect::<Vec<_>>()
                        .join("  ")
                ))
            }
            Self::Windows => {
                let windows: Vec<serde_json::Value> = serde_json::from_slice(
                    &run("hyprctl", &["-j", "clients"], None, 1024 * 1024).await?,
                )?;
                let rows: Vec<_> = windows
                    .iter()
                    .filter(|w| w["mapped"] == true)
                    .map(|w| {
                        format!(
                            "{} · {} · workspace {}",
                            w["class"].as_str().unwrap_or("App"),
                            w["title"].as_str().unwrap_or("Untitled"),
                            w["workspace"]["name"].as_str().unwrap_or("?")
                        )
                    })
                    .collect();
                Ok(if rows.is_empty() {
                    "No open windows.".into()
                } else {
                    rows.join("\n")
                })
            }
            Self::Workspaces => command("hyprctl", &["-j", "workspaces"]).await,
            Self::Displays => command("hyprctl", &["-j", "monitors"]).await,
            Self::Volume => command("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]).await,
            Self::Wifi => command("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE", "device"]).await,
            Self::Bluetooth => command("bluetoothctl", &["show"]).await,
            Self::Media => {
                command(
                    "playerctl",
                    &["metadata", "--format", "{{artist}} — {{title}}"],
                )
                .await
            }
            Self::Processes => processes().await,
            Self::ActiveWindow => {
                let window = crate::context::active_window().await?;
                Ok(format!(
                    "{}\n{}",
                    window["class"].as_str().unwrap_or(""),
                    window["title"].as_str().unwrap_or("")
                ))
            }
            Self::Copy { text } => {
                run(
                    "wl-copy",
                    &["--type", "text/plain;charset=utf-8"],
                    Some(text.into_bytes()),
                    1024,
                )
                .await?;
                Ok("Copied to the clipboard.".into())
            }
            Self::Notify { title, message } => {
                command(
                    "notify-send",
                    &["--app-name=JARVIS", "--", &title, &message],
                )
                .await?;
                Ok("Notification sent.".into())
            }
            Self::Timer { seconds, label } => {
                if !(1..=86400).contains(&seconds) || label.len() > 160 || label.trim().is_empty() {
                    return Err(
                        "Timers need a label and a delay between 1 second and 24 hours".into(),
                    );
                }
                let confirmation = format!("Timer set for {seconds} seconds.\n{label}");
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(seconds.into())).await;
                    if let Err(error) = command(
                        "notify-send",
                        &["--app-name=JARVIS", "--", "Timer finished", &label],
                    )
                    .await
                    {
                        eprintln!("Timer notification failed: {error}");
                    }
                });
                Ok(confirmation)
            }
            Self::WifiRadio { enabled } => {
                command(
                    "nmcli",
                    &["radio", "wifi", if enabled { "on" } else { "off" }],
                )
                .await?;
                Ok(format!(
                    "Wi-Fi radio {}",
                    if enabled { "enabled" } else { "disabled" }
                ))
            }
            Self::BluetoothPower { enabled } => {
                command(
                    "bluetoothctl",
                    &["power", if enabled { "on" } else { "off" }],
                )
                .await?;
                Ok(format!(
                    "Bluetooth {}",
                    if enabled { "enabled" } else { "disabled" }
                ))
            }
            Self::Clipboard => command("wl-paste", &["--type", "text"]).await,
            Self::Screen => crate::context::screen_text(config, screen_cache).await,
            Self::DescribeScreen { .. } => {
                Err("Vision requires the assistant inference session".into())
            }
            Self::Screenshot { path } => {
                let bytes = crate::context::capture(config).await?;
                crate::files::Workspace::configured(config)?
                    .with_file(std::path::Path::new(&path), |file| {
                        crate::files::create(file, &bytes)
                    })?;
                Ok(format!("Saved PNG to {path:?}"))
            }
            Self::Read { path }
                if path.to_ascii_lowercase().ends_with(".pdf")
                    || path.to_ascii_lowercase().ends_with(".docx") =>
            {
                let name = std::path::Path::new(&path);
                let bytes = crate::files::Workspace::configured(config)?
                    .with_file(name, crate::files::read_document)?;
                Ok(crate::attachments::upload(
                    name.file_name()
                        .and_then(|n| n.to_str())
                        .ok_or("Missing filename")?,
                    bytes,
                )
                .await?
                .text)
            }
            Self::Read { path } => crate::files::Workspace::configured(config)?
                .with_file(std::path::Path::new(&path), crate::files::read_text),
            Self::Open { desktop_id } => {
                launch_app(&desktop_id, None).await?;
                Ok(format!("Opened {desktop_id}"))
            }
            Self::Switch { workspace } if (1..=1000).contains(&workspace) => {
                command(
                    "hyprctl",
                    &["dispatch", "workspace", &workspace.to_string()],
                )
                .await
            }
            Self::SetVolume { percent } if percent <= 100 => {
                command(
                    "wpctl",
                    &["set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{percent}%")],
                )
                .await?;
                Ok(format!("Volume set to {percent}%"))
            }
            Self::Switch { .. } | Self::SetVolume { .. } => {
                Err("Value outside the allowed range".into())
            }
            Self::Playback { operation } => {
                let verb = match operation {
                    Playback::Play => "play",
                    Playback::Pause => "pause",
                    Playback::Next => "next",
                    Playback::Previous => "previous",
                };
                command("playerctl", &[verb]).await?;
                Ok(format!("Media command completed: {verb}"))
            }
            Self::Power { operation } => {
                let verb = match operation {
                    Power::Suspend => "suspend",
                    Power::Reboot => "reboot",
                    Power::Poweroff => "poweroff",
                };
                command("systemctl", &[verb]).await?;
                Ok(format!("Power request submitted: {verb}"))
            }
            Self::Execute { program, args } => {
                let workspace = crate::files::Workspace::configured(config)?;
                let output = crate::terminal::run(
                    workspace.root(),
                    &program,
                    &args.iter().map(String::as_str).collect::<Vec<_>>(),
                )
                .await?;
                if output.is_empty() {
                    Ok("Command completed.".into())
                } else {
                    Ok(output)
                }
            }
            Self::Create { path, content } => {
                crate::files::Workspace::configured(config)?
                    .with_file(std::path::Path::new(&path), |file| {
                        crate::files::create(file, content.as_bytes())
                    })?;
                Ok(format!("Created {path:?}"))
            }
            Self::Edit { path, old, new } => {
                crate::files::Workspace::configured(config)?
                    .with_file(std::path::Path::new(&path), |file| {
                        crate::files::replace(file, &old, &new)
                    })?;
                Ok(format!("Updated {path:?}"))
            }
            Self::Search { query } => crate::research::search(config, &query).await,
            Self::Research { .. } => {
                Err("Research synthesis requires the assistant inference session".into())
            }
            Self::Mcp {
                server,
                tool,
                arguments,
            } => crate::mcp::call(config, &server, &tool, arguments).await,
            Self::Github { repository } => crate::research::github(&repository).await,
            Self::Youtube { id } => crate::research::youtube(&id).await,
            Self::Extract { url } => crate::research::extract(&url).await,
            Self::Find { directory, pattern } => {
                let directory = crate::files::Workspace::configured(config)?
                    .directory(std::path::Path::new(&directory))?;
                let pattern = if pattern.contains('/') && !pattern.starts_with('/') {
                    format!("/workspace/{}", pattern.trim_start_matches("./"))
                } else {
                    pattern
                };
                let mut arguments = vec!["--glob", "--max-results", "60", "--color", "never"];
                if pattern.contains('/') {
                    arguments.push("--full-path");
                }
                arguments.extend(["--", &pattern, "."]);
                let result = crate::terminal::run(&directory, "fd", &arguments).await?;
                if result.is_empty() {
                    Ok("No matching files.".into())
                } else {
                    Ok(result)
                }
            }
        }
    }
}
