mod agent;
mod assistant;
mod attachments;
mod audio;
mod config;
mod context;
mod diagnostics;
mod files;
mod inference;
mod ipc;
mod local_inspection;
mod mcp;
mod permissions;
mod research;
mod ten_voice;
mod terminal;
mod tools;
mod ui;
mod web_ui;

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
    if mode == "capsule" {
        return ui::run(false);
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
            "jarvis [ui|capsule|settings|serve|status|config|ask TEXT|agent TASK|web QUERY|terminal COMMAND|tool JSON|confirm ID|interrupt|cancel|forget|reload|check-vad LIB PCM|check-speech TEXT|mcp]"
        );
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        if mode == "mcp" {
            return mcp::serve_stdio().await;
        }
        if matches!(mode, "ui" | "settings") {
            return web_ui::launch(
                args.get(1).is_some_and(|arg| arg == "--print-url"),
                mode == "settings",
            )
            .await;
        }
        if mode == "webui-serve" {
            return web_ui::serve().await;
        }
        if mode == "check-speech" {
            let text = args[1..].join(" ");
            if text.is_empty() {
                return Err("Supply text to synthesize".into());
            }
            let config = config::load()?;
            let (rate, pcm) = ten_voice::synthesize_without_capture(text, &config)
                .await
                .ok_or("TEN speech models are unavailable")??;
            let pcm = audio::shift_pitch(rate, pcm, config.voice_pitch_semitones).await?;
            println!(
                "Generated {:.2} seconds of mono speech at {rate} Hz",
                pcm.len() as f64 / (2.0 * f64::from(rate))
            );
            return Ok(());
        }
        if mode == "status" {
            ipc::check_socket().await?;
            println!("JARVIS daemon is running");
            return Ok(());
        }
        if mode == "serve" {
            return ipc::serve(config::load()?).await;
        }
        if mode == "session" {
            let mut reader = ipc::hold_session().await?;
            ipc::next(&mut reader).await?;
            return Ok(());
        }
        let rest = args[1..].join(" ");
        let input = match mode {
            "ask" if !rest.is_empty() => rest,
            "tool" | "confirm" | "terminal" | "web" | "agent" if !rest.is_empty() => {
                format!("/{mode} {rest}")
            }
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
                ipc::Event::Sources(sources) => {
                    println!("\n\nSources");
                    for (index, source) in sources.into_iter().enumerate() {
                        println!(
                            "[{}] {}\n{}\n",
                            source.id.unwrap_or(index + 1),
                            terminal_text(&source.title),
                            source.url
                        );
                    }
                }
                ipc::Event::Card(text) => println!("{}", terminal_text(&text)),
                ipc::Event::Activity { title, detail } => {
                    eprintln!("{} · {}", terminal_text(&title), terminal_text(&detail))
                }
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
