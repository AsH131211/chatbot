mod assistant;
mod audio;
mod config;
mod context;
mod diagnostics;
mod files;
mod inference;
mod ipc;
mod permissions;
mod research;
mod tools;
mod ui;

use std::io::Write;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn main() {
    if let Err(error) = run() {
        eprintln!("JARVIS: {}", terminal_text(&error.to_string()));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("ui");
    if matches!(mode, "ui" | "settings") {
        return ui::run(mode == "settings");
    }
    if mode == "check-vad" && args.len() == 3 {
        return audio::check_vad(
            std::path::Path::new(&args[1]),
            std::path::Path::new(&args[2]),
        );
    }
    if mode == "config" {
        println!("{}", serde_json::to_string_pretty(&config::load()?)?);
        return Ok(());
    }
    if mode == "--help" {
        println!(
            "jarvis [ui|settings|serve|status|config|ask TEXT|tool JSON|confirm ID|interrupt|cancel|forget|reload|check-vad LIB PCM]"
        );
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        if mode == "status" {
            ipc::check_socket().await?;
            println!("JARVIS daemon is running");
            return Ok(());
        }
        if mode == "serve" {
            let assistant = assistant::Assistant::new(config::load()?)?;
            let mut terminate =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            return tokio::select! {
                result = ipc::serve(assistant) => result,
                result = tokio::signal::ctrl_c() => Ok(result?),
                _ = terminate.recv() => Ok(()),
            };
        }
        let rest = args[1..].join(" ");
        let input = match mode {
            "ask" if !rest.is_empty() => rest,
            "tool" | "confirm" if !rest.is_empty() => format!("/{mode} {rest}"),
            "interrupt" | "cancel" | "forget" | "reload" => format!("/{mode}"),
            _ => return Err("Run jarvis --help for usage".into()),
        };
        let mut reader = ipc::connect(&input).await?;
        let mut failure = None;
        while let Some(event) = ipc::next(&mut reader).await? {
            match event {
                ipc::Event::Text(text) => {
                    print!("{}", terminal_text(&text));
                    std::io::stdout().flush()?;
                }
                ipc::Event::Card(text) => println!("{}", terminal_text(&text)),
                ipc::Event::Confirmation { id, description } => {
                    println!(
                        "{}\nConfirm with: jarvis confirm {id}",
                        terminal_text(&description)
                    )
                }
                ipc::Event::Error(error) => failure = Some(error),
                ipc::Event::Done => {
                    println!();
                    return failure.map_or(Ok(()), |error| Err(error.into()));
                }
            }
        }
        Err("Assistant connection closed without completing the request".into())
    })
}

fn terminal_text(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        .collect()
}
