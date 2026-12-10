use crate::{Result, assistant::Assistant, config::Config, research::container::Container};
use serde::{Deserialize, Serialize};
use std::{
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{Mutex, broadcast, mpsc},
};

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Event {
    Text(String),
    Card(String),
    Sources(Vec<SourceLink>),
    Activity { title: String, detail: String },
    ResearchProgress { title: String, detail: String },
    Confirmation { id: u64, description: String },
    Error(String),
    Done,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct SourceLink {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<usize>,
    pub title: String,
    pub url: String,
}

fn directory() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is required")?;
    Ok(PathBuf::from(base).join("jarvis"))
}

fn socket() -> Result<PathBuf> {
    Ok(directory()?.join("assistant.sock"))
}

pub async fn check_socket() -> Result<()> {
    UnixStream::connect(socket()?).await?;
    Ok(())
}

pub async fn connect(input: &str) -> Result<BufReader<UnixStream>> {
    let mut stream = UnixStream::connect(socket()?).await?;
    let mut bytes = serde_json::to_vec(input)?;
    if bytes.len() >= 65536 {
        return Err("Request exceeds the 64 KiB IPC limit".into());
    }
    bytes.push(b'\n');
    stream.write_all(&bytes).await?;
    Ok(BufReader::new(stream))
}

pub async fn next(reader: &mut BufReader<UnixStream>) -> Result<Option<Event>> {
    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(&line)?))
}

pub async fn serve(config: Config) -> Result<()> {
    let directory = directory()?;
    match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let info = std::fs::symlink_metadata(&directory)?;
    let uid = unsafe { libc::geteuid() };
    if !info.is_dir() || info.uid() != uid || info.mode() & 0o077 != 0 {
        return Err("Unsafe JARVIS runtime directory".into());
    }
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("The JARVIS daemon is already running".into());
    }
    let socket = socket()?;
    if let Ok(info) = std::fs::symlink_metadata(&socket) {
        if !info.file_type().is_socket() || info.uid() != uid {
            return Err("Unexpected file at the JARVIS socket path".into());
        }
        std::fs::remove_file(&socket)?;
    }
    let assistant = Arc::new(Mutex::new(Assistant::new(config.clone())?));
    let listener = UnixListener::bind(socket)?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let (container, worker) = Container::start(&config);
    let (interrupt, _) = broadcast::channel(8);
    let limit = Arc::new(tokio::sync::Semaphore::new(16));
    let accept = async {
        loop {
            let (stream, _) = listener.accept().await?;
            if stream.peer_cred()?.uid() != uid {
                continue;
            }
            let Ok(permit) = limit.clone().try_acquire_owned() else {
                continue;
            };
            let assistant = assistant.clone();
            let interrupt = interrupt.clone();
            let container = container.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Err(error) = session(stream, assistant, interrupt, container).await {
                    eprintln!("IPC: {error}");
                }
            });
        }
    };
    let result = tokio::select! {
        result = accept => result,
        result = tokio::signal::ctrl_c() => result.map_err(Into::into),
        _ = terminate.recv() => Ok(()),
    };
    drop(listener);
    container.shutdown(worker).await;
    result
}

pub async fn hold_session() -> Result<BufReader<UnixStream>> {
    let mut reader = connect("/session").await?;
    if !matches!(next(&mut reader).await?, Some(Event::Done)) {
        return Err("JARVIS daemon did not accept the session".into());
    }
    Ok(reader)
}

async fn send(writer: &mut tokio::net::unix::OwnedWriteHalf, event: &Event) -> Result<()> {
    let mut bytes = serde_json::to_vec(event)?;
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(4), writer.write_all(&bytes)).await??;
    Ok(())
}

async fn session(
    stream: UnixStream,
    assistant: Arc<Mutex<Assistant>>,
    interrupt: broadcast::Sender<()>,
    container: Container,
) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader).take(65537);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut line)).await??;
    if line.is_empty() {
        return Ok(());
    }
    if !line.ends_with('\n') || line.len() > 65536 {
        return Err("Invalid request frame".into());
    }
    let input: String = serde_json::from_str(&line)?;
    if input == "/watch" || input == "/session" {
        let _lease = if input == "/session" {
            container.acquire().await
        } else {
            None
        };
        send(&mut writer, &Event::Done).await?;
        let _ = reader.read(&mut [0]).await?;
        return Ok(());
    }
    if input == "/interrupt" {
        let _ = interrupt.send(());
        return send(&mut writer, &Event::Done).await;
    }
    let mut interrupt = interrupt.subscribe();
    let (events, mut queue) = mpsc::unbounded_channel();
    let work = async {
        let _lease = if !input.starts_with('/')
            || ["/web ", "/agent ", "/confirm "]
                .iter()
                .any(|prefix| input.starts_with(prefix))
        {
            container.acquire().await
        } else {
            None
        };
        let mut assistant = assistant.lock().await;
        assistant.handle(input.trim(), &events).await
    };
    tokio::pin!(work);
    let mut extra = [0];
    let outcome = loop {
        tokio::select! {
            _ = reader.read(&mut extra) => return Ok(()),
            _ = interrupt.recv() => break Err("Interrupted".into()),
            result = &mut work => break result,
            Some(event) = queue.recv() => send(&mut writer, &event).await?,
        }
    };
    while let Ok(event) = queue.try_recv() {
        send(&mut writer, &event).await?;
    }
    if let Err(error) = outcome {
        send(&mut writer, &Event::Error(error.to_string())).await?;
    }
    send(&mut writer, &Event::Done).await
}
