use crate::{Result, config::Config, files::Workspace, inference::Model};
use serde::Deserialize;
use serde_json::json;
use std::{os::fd::AsRawFd, path::Path, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    List,
    Space,
    WorkingDirectory,
    Graphics,
    Memory,
    Cpu,
    Processes,
    Uptime,
    WifiAdapter,
    Skip,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inspection {
    operation: Operation,
    path: Option<String>,
    #[serde(default)]
    hidden: bool,
}

pub fn direct(input: &str) -> Option<Inspection> {
    let input = input.trim().trim_end_matches('?');
    let lower = input.to_ascii_lowercase();
    let normalized = lower.trim_end_matches(['.', '!']);
    let (operation, path, hidden) = if let Some(operation) = system_request(normalized) {
        (operation, None, false)
    } else {
        list_request(input, normalized)?
    };
    let inspection = Inspection {
        operation,
        path,
        hidden,
    };
    inspection.valid_for(input).then_some(inspection)
}

fn list_request(input: &str, lower: &str) -> Option<(Operation, Option<String>, bool)> {
    if matches!(lower, "ls -a" | "ls -la" | "ls -al") {
        return Some((Operation::List, None, true));
    }
    let (phrase, path) = if let Some((index, _)) = lower.match_indices(" in ").next() {
        (&lower[..index], Some(input[index + 4..].trim()))
    } else if lower.starts_with("ls ") {
        ("ls", Some(input[3..].trim()))
    } else {
        (lower, None)
    };
    let hidden = phrase.contains("hidden") || phrase.contains("dotfiles");
    let phrase = phrase
        .trim_end_matches(" also")
        .trim_end_matches(" as well")
        .trim_end_matches(" too");
    let supported = matches!(
        phrase,
        "ls" | "list files"
            | "list my files"
            | "list the files"
            | "list workspace files"
            | "show files"
            | "show my files"
            | "show the files"
            | "list hidden files"
            | "list my hidden files"
            | "list the hidden files"
            | "show hidden files"
            | "show my hidden files"
            | "show the hidden files"
            | "include hidden files"
            | "also include hidden files"
            | "also list hidden files"
            | "also show hidden files"
            | "list dotfiles"
            | "show dotfiles"
            | "list all files including hidden files"
            | "list all files including hidden"
            | "list my home directory"
            | "list my home folder"
    );
    if !supported {
        return None;
    }
    let path = match path {
        Some(path)
            if path != unquote(path) || !path.contains(char::is_whitespace) || home_alias(path) =>
        {
            Some(unquote(path).to_owned())
        }
        Some(_) => return None,
        None if matches!(phrase, "list my home directory" | "list my home folder") => {
            Some("home/".into())
        }
        None => None,
    };
    Some((Operation::List, path, hidden))
}

fn system_request(input: &str) -> Option<Operation> {
    if wifi_adapter_request(input) {
        return Some(Operation::WifiAdapter);
    }
    let input = [
        "show me ", "show ", "check ", "display ", "what is ", "what's ",
    ]
    .into_iter()
    .find_map(|prefix| input.strip_prefix(prefix))
    .unwrap_or(input);
    let input = input
        .trim_end_matches(" right now")
        .trim_end_matches(" now");
    let input = ["my ", "the ", "current "]
        .into_iter()
        .find_map(|prefix| input.strip_prefix(prefix))
        .unwrap_or(input);
    Some(match input {
        "pwd" | "working directory" | "current working directory" => Operation::WorkingDirectory,
        "disk usage"
        | "disk space"
        | "free disk space"
        | "storage usage"
        | "df"
        | "how much disk space is free"
        | "how much disk space do i have" => Operation::Space,
        "vram"
        | "vram usage"
        | "gpu memory"
        | "gpu memory usage"
        | "gpu usage"
        | "gpu utilisation"
        | "gpu utilization"
        | "graphics memory usage"
        | "nvidia-smi" => Operation::Graphics,
        "ram usage" | "memory usage" | "available ram" | "free memory" | "free -h" => {
            Operation::Memory
        }
        "cpu usage" | "cpu load" | "processor usage" => Operation::Cpu,
        "running processes" | "top processes" | "process list" => Operation::Processes,
        "uptime" | "system uptime" | "how long has my computer been running" => Operation::Uptime,
        _ => return None,
    })
}

fn wifi_adapter_request(input: &str) -> bool {
    let input = input.replace("wi-fi", "wifi");
    let subject = [
        "which is ",
        "what is ",
        "what's ",
        "which ",
        "what ",
        "show me ",
        "show ",
        "identify ",
    ]
    .iter()
    .find_map(|prefix| input.strip_prefix(prefix))
    .unwrap_or(&input);
    let subject = subject
        .strip_prefix("my ")
        .or_else(|| subject.strip_prefix("the "))
        .unwrap_or(subject);
    let subject = [
        " in my system",
        " on this computer",
        " do i have",
        " am i using",
    ]
    .iter()
    .find_map(|suffix| subject.strip_suffix(suffix))
    .unwrap_or(subject);
    matches!(
        subject,
        "wifi adapter"
            | "wifi card"
            | "wifi chipset"
            | "wireless adapter"
            | "wireless card"
            | "wireless network adapter"
    )
}

pub fn candidate(input: &str) -> bool {
    let input = input.trim().to_ascii_lowercase();
    input.len() <= 480
        && !input.contains(['\n', '\r'])
        && [
            "list ",
            "show ",
            "display ",
            "what ",
            "which ",
            "can you ",
            "could you ",
            "how much ",
        ]
        .iter()
        .any(|prefix| input.starts_with(prefix))
        && [
            "files",
            "folders",
            "directory",
            "workspace",
            "disk space",
            "free space",
            "vram",
            "gpu",
            "ram",
            "cpu",
            "memory",
            "processes",
            "uptime",
        ]
        .iter()
        .any(|term| input.contains(term))
}

impl Inspection {
    fn valid_for(&self, input: &str) -> bool {
        if matches!(self.operation, Operation::Skip) {
            return false;
        }
        if self.hidden
            && !matches!(
                input.trim().to_ascii_lowercase().as_str(),
                "ls -a" | "ls -la" | "ls -al"
            )
            && !["hidden", "dotfiles"]
                .iter()
                .any(|term| input.to_ascii_lowercase().contains(term))
        {
            return false;
        }
        let Some(path) = self.path.as_deref() else {
            return !input.contains('/')
                && !input.contains('~')
                && !input
                    .to_ascii_lowercase()
                    .split_whitespace()
                    .any(|word| word == "home");
        };
        if path.is_empty()
            || path.len() > 350
            || path.chars().any(char::is_control)
            || path.starts_with('-')
            || path.contains([';', '|', '&', '>', '<', '`', '$'])
        {
            return false;
        }
        if home_alias(path) {
            let lower = input.to_ascii_lowercase();
            return lower
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word == "home")
                || lower
                    .split_whitespace()
                    .any(|word| matches!(word, "~" | "~/"));
        }
        // The model may select a literal path the user supplied, never invent one.
        input.match_indices(path).any(|(index, _)| {
            let boundary = |ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | '?');
            input[..index].chars().next_back().is_none_or(boundary)
                && input[index + path.len()..]
                    .chars()
                    .next()
                    .is_none_or(boundary)
        })
    }

    fn is_listing(&self) -> bool {
        matches!(self.operation, Operation::List)
    }

    pub fn listing_target(&self, previous: Option<&str>) -> Option<String> {
        self.is_listing().then(|| self.target(previous).to_owned())
    }

    fn target<'a>(&'a self, previous: Option<&'a str>) -> &'a str {
        self.path
            .as_deref()
            .or_else(|| {
                (self.hidden && matches!(self.operation, Operation::List))
                    .then_some(previous)
                    .flatten()
            })
            .unwrap_or(".")
    }

    pub async fn execute(&self, config: &Config, previous: Option<&str>) -> Result<String> {
        match self.operation {
            Operation::Graphics => return crate::diagnostics::graphics().await,
            Operation::Memory => return crate::diagnostics::memory_usage(),
            Operation::Cpu => return crate::diagnostics::cpu_usage().await,
            Operation::Processes => return crate::tools::processes().await,
            Operation::Uptime => return crate::tools::command("/usr/bin/uptime", &["-p"]).await,
            Operation::WifiAdapter => return crate::diagnostics::wifi_adapters().await,
            Operation::Skip => return Err("No local inspection requested".into()),
            _ => {}
        }
        let path = self.target(previous);
        let path = if path.eq_ignore_ascii_case("workspace") {
            "."
        } else {
            path
        };
        let (root, relative) = if home_alias(path) {
            (Workspace::home()?, Path::new("."))
        } else if let Some(relative) = path
            .strip_prefix("~/")
            .or_else(|| path.strip_prefix("home/"))
        {
            (Workspace::home()?, Path::new(relative))
        } else if path == ".config" || path.starts_with(".config/") {
            (Workspace::home()?, Path::new(path))
        } else if Path::new(path).is_absolute()
            && let Ok(home) = Workspace::home()
            && Path::new(path).starts_with(home.path())
        {
            (home, Path::new(path))
        } else {
            (Workspace::configured(config)?, Path::new(path))
        };
        let directory = root.directory(relative)?;
        let (program, arguments): (&str, &[&str]) = match self.operation {
            Operation::List if self.hidden => (
                "/usr/bin/ls",
                &["-1A", "--quoting-style=shell-escape", "--", "."],
            ),
            Operation::List => (
                "/usr/bin/ls",
                &["-1", "--quoting-style=shell-escape", "--", "."],
            ),
            Operation::Space => ("/usr/bin/df", &["-h", "--", "."]),
            Operation::WorkingDirectory => ("/usr/bin/pwd", &["-P"]),
            _ => unreachable!("directory operation was handled above"),
        };
        let mut command = tokio::process::Command::new(program);
        command.args(arguments).env_clear().env("LC_ALL", "C.UTF-8");
        let fd = directory.as_raw_fd();
        // Select the validated directory through its open descriptor.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(fd) == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            });
        }
        let output = crate::tools::run_command(command, None, 32 * 1024).await?;
        let output = String::from_utf8_lossy(&output).trim_end().to_owned();
        Ok(if output.is_empty() {
            "No entries found.".into()
        } else {
            output
        })
    }
}

fn unquote(path: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|quote| path.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(path)
}

fn home_alias(path: &str) -> bool {
    matches!(
        path.to_ascii_lowercase().as_str(),
        "home" | "home/" | "my home" | "my home folder" | "my home directory" | "~" | "~/"
    )
}

pub fn from_args(args: serde_json::Value, input: &str) -> Option<Inspection> {
    let inspection: Inspection = serde_json::from_value(args).ok()?;
    inspection.valid_for(input).then_some(inspection)
}

pub async fn plan(model: &Model, input: &str) -> Option<Inspection> {
    let schema = json!({"type":"object","properties":{
        "operation":{"enum":["list","space","working_directory","graphics","memory","cpu","processes","uptime","skip"]},
        "path":{"type":"string"},"hidden":{"type":"boolean"}
    },"required":["operation"],"additionalProperties":false});
    let messages = [
        json!({"role":"system","content":"Route explicit local read-only requests. Use list for listing files and folders in one directory, space for free disk space, working_directory for pwd, graphics for local GPU or VRAM usage, memory for RAM, cpu for CPU usage, processes for running processes, uptime for system uptime, and skip for everything else including explanations, compound requests and modifications. Use path home for my home, otherwise copy a literal path from the request without quotes. Omit path only when the workspace is implicit. Set hidden only if the user requests hidden entries or dotfiles. Never produce shell commands."}),
        json!({"role":"user","content":input}),
    ];
    let answer = tokio::time::timeout(
        Duration::from_secs(6),
        model.complete(&messages, 80, Some(schema), |_| {}),
    )
    .await
    .ok()?
    .ok()?;
    from_args(serde_json::from_str(&answer).ok()?, input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_hidden_followups_and_local_metrics_without_a_model() {
        let hidden = direct("list hidden files also").unwrap();
        assert!(hidden.hidden);
        assert_eq!(
            hidden.listing_target(Some("home/")).as_deref(),
            Some("home/")
        );
        let explicit = direct("list hidden files in ~/Downloads").unwrap();
        assert_eq!(
            explicit.listing_target(Some("home/")).as_deref(),
            Some("~/Downloads")
        );
        assert!(direct("ls -a").unwrap().hidden);
        for (request, expected) in [
            ("show my vram usage", Operation::Graphics),
            ("show CPU usage", Operation::Cpu),
            ("show my RAM usage", Operation::Memory),
            ("how much disk space do i have", Operation::Space),
            ("show system uptime", Operation::Uptime),
            ("show top processes", Operation::Processes),
            (
                "which is my wifi adapter in my system?",
                Operation::WifiAdapter,
            ),
            ("What Wi-Fi chipset do I have?", Operation::WifiAdapter),
        ] {
            assert_eq!(
                std::mem::discriminant(&direct(request).unwrap().operation),
                std::mem::discriminant(&expected),
                "{request}"
            );
        }
    }

    #[test]
    fn validates_literal_paths_and_does_not_accept_shell_syntax() {
        assert!(direct("list my files in home/").is_some());
        assert!(direct(r#"list my files in "~/Folder with spaces""#).is_some());
        assert!(direct("list my files in ~/ && rm -rf /").is_none());
        assert!(direct("ls --help").is_none());
        assert!(direct("which Wi-Fi adapter should I buy?").is_none());
        assert!(direct("disable my wifi adapter").is_none());
        let plan = Inspection {
            operation: Operation::List,
            path: Some("Downloads".into()),
            hidden: false,
        };
        assert!(plan.valid_for("Can you show me the files in Downloads?"));
        assert!(!plan.valid_for("Can you show me the files in Documents?"));
        assert!(!plan.valid_for("Can you show me the files in ~/Downloads?"));
    }
}
