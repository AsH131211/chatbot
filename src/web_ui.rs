use crate::{
    Result,
    attachments::{self, Attachment, FileQuestion},
    ipc::{self, Event},
};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{Mutex, mpsc},
};
use tokio_stream::wrappers::ReceiverStream;

const MAX_STORED: usize = 12;
const PAGE: &str = include_str!("../frontend/index.html");
const CSS: &str = include_str!("../frontend/app.css");
const JS: &str = include_str!("../frontend/app.js");

#[derive(Serialize, Deserialize)]
struct Address {
    port: u16,
    token: String,
}

impl Address {
    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn url(&self, settings: bool) -> String {
        let query = if settings { "?settings" } else { "" };
        format!("{}/{query}#{}", self.origin(), self.token)
    }
}

struct Session {
    address: Address,
    files: Mutex<BTreeMap<u64, Attachment>>,
    sequence: AtomicU64,
}
type WebState = Arc<Session>;

fn directory() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is required")?)
            .join("jarvis"),
    )
}

pub async fn launch(print_only: bool, settings: bool) -> Result<()> {
    ipc::check_socket()
        .await
        .map_err(|error| format!("Start JARVIS with ./jarvis.sh. {error}"))?;
    let directory = directory()?;
    let address_file = directory.join("browser.json");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(350))
        .build()?;
    let mut child_started = false;
    for _ in 0..45 {
        if let Some(address) = fs::read(&address_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Address>(&bytes).ok())
            && client
                .get(format!("{}/api/status", address.origin()))
                .bearer_auth(&address.token)
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
        {
            let url = address.url(settings);
            if print_only {
                println!("{url}");
            } else {
                std::process::Command::new("xdg-open")
                    .arg(url)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
            }
            return Ok(());
        }
        if !child_started {
            let log = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(directory.join("browser.log"))?;
            std::process::Command::new(std::env::current_exe()?)
                .arg("webui-serve")
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()?;
            child_started = true;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    Err(format!(
        "Browser UI did not start. See {}",
        directory.join("browser.log").display()
    )
    .into())
}

pub async fn serve() -> Result<()> {
    let directory = directory()?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("browser.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(());
    }
    let mut daemon = ipc::connect("/watch").await?;
    if !matches!(ipc::next(&mut daemon).await?, Some(Event::Done)) {
        return Err("JARVIS daemon did not accept the browser lifetime connection".into());
    }
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let mut entropy = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut entropy)?;
    let session = Arc::new(Session {
        address: Address {
            port: listener.local_addr()?.port(),
            token: entropy.iter().map(|byte| format!("{byte:02x}")).collect(),
        },
        files: Mutex::new(BTreeMap::new()),
        sequence: AtomicU64::new(1),
    });
    let path = directory.join("browser.json");
    let candidate = directory.join(format!(".browser-{}.json", std::process::id()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&candidate)?;
    file.write_all(&serde_json::to_vec(&session.address)?)?;
    fs::rename(&candidate, &path)?;

    let app = Router::new()
        .route(
            "/",
            get(|| async { ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], PAGE) }),
        )
        .route(
            "/app.css",
            get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], CSS) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    JS,
                )
            }),
        )
        .route("/api/status", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/session", get(hold_session))
        .route("/api/chat", post(chat))
        .route("/api/confirm", post(confirm))
        .route("/api/cancel", post(|| stream("/cancel".into())))
        .route("/api/reset", post(|| stream("/forget".into())))
        .route("/api/uploads", get(list).post(upload))
        .route("/api/uploads/:id", axum::routing::delete(remove))
        .route("/api/settings", get(settings).put(save_settings))
        .route("/api/tools", get(|| async { Json(crate::agent::BUILTINS) }))
        .route("/api/mcp/discover", post(discover_mcp))
        .route("/api/speech", post(speech))
        .route("/api/transcribe", post(transcribe))
        .layer(DefaultBodyLimit::max(attachments::MAX_UPLOAD))
        .layer(middleware::from_fn_with_state(session.clone(), guard))
        .with_state(session);
    let server = axum::serve(listener, app);
    let result = tokio::select! {
        result = server.into_future() => result,
        _ = ipc::next(&mut daemon) => Ok(()),
        _ = tokio::signal::ctrl_c() => Ok(()),
    };
    let _ = fs::remove_file(path);
    result?;
    Ok(())
}

async fn guard(State(state): State<WebState>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = format!("127.0.0.1:{}", state.address.port);
    if headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        != Some(&host)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin.as_bytes() != state.address.origin().as_bytes())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.uri().path().starts_with("/api/") && !authorized(headers, &state.address.token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; media-src 'self' blob:; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(self), geolocation=()"),
    );
    response
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let Some(candidate) = headers
        .get(header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "))
    else {
        return false;
    };
    candidate.len() == token.len()
        && candidate
            .bytes()
            .zip(token.bytes())
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn error(status: StatusCode, message: impl ToString) -> Response {
    (
        status,
        Json(serde_json::json!({"error": message.to_string()})),
    )
        .into_response()
}

#[derive(Deserialize)]
struct Upload {
    name: String,
}

#[derive(Serialize)]
struct FileInfo {
    id: u64,
    name: String,
    characters: usize,
}

fn info(id: u64, file: &Attachment) -> FileInfo {
    FileInfo {
        id,
        name: file.name.clone(),
        characters: file.text.chars().count(),
    }
}

async fn upload(
    State(state): State<WebState>,
    Query(query): Query<Upload>,
    body: Bytes,
) -> Response {
    let file = match attachments::upload(&query.name, body.to_vec()).await {
        Ok(file) => file,
        Err(problem) => return error(StatusCode::UNPROCESSABLE_ENTITY, problem),
    };
    let mut files = state.files.lock().await;
    if files.len() >= MAX_STORED {
        return error(
            StatusCode::CONFLICT,
            "Remove an attachment before adding another",
        );
    }
    let id = state.sequence.fetch_add(1, Ordering::Relaxed);
    let details = info(id, &file);
    files.insert(id, file);
    (StatusCode::CREATED, Json(details)).into_response()
}

async fn list(State(state): State<WebState>) -> Json<Vec<FileInfo>> {
    Json(
        state
            .files
            .lock()
            .await
            .iter()
            .map(|(&id, file)| info(id, file))
            .collect(),
    )
}

async fn remove(State(state): State<WebState>, Path(id): Path<u64>) -> StatusCode {
    if state.files.lock().await.remove(&id).is_some() {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

#[derive(Deserialize)]
struct Chat {
    message: String,
    #[serde(default)]
    attachments: Vec<u64>,
}

async fn chat(State(state): State<WebState>, Json(input): Json<Chat>) -> Response {
    let message = input.message.trim();
    if message.is_empty() || message.len() > 8192 {
        return error(StatusCode::BAD_REQUEST, "Enter a message of up to 8 KiB");
    }
    if input.attachments.is_empty() {
        return stream(message.into()).await;
    }
    if message.starts_with('/')
        || input.attachments.len() > attachments::MAX_SELECTION
        || message.len() > 4000
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Ask a question with up to four attached files. Detach files before running commands.",
        );
    }
    let (files, missing) = {
        let available = state.files.lock().await;
        let mut files = Vec::new();
        let mut missing = false;
        for id in input.attachments {
            if let Some(file) = available.get(&id) {
                files.push(Attachment {
                    name: file.name.clone(),
                    text: attachments::excerpt(&file.text, message),
                });
            } else {
                missing = true;
            }
        }
        (files, missing)
    };
    if missing {
        return error(
            StatusCode::NOT_FOUND,
            "A selected attachment was removed. Refresh the files and retry.",
        );
    }
    match serde_json::to_string(&FileQuestion {
        question: message.into(),
        files,
    }) {
        Ok(input) if input.len() < 48_000 => stream(format!("/ask-files {input}")).await,
        _ => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Select fewer attachments for this request",
        ),
    }
}

#[derive(Deserialize)]
struct Confirmation {
    id: u64,
}
async fn confirm(Json(input): Json<Confirmation>) -> Response {
    stream(format!("/confirm {}", input.id)).await
}

async fn hold_session() -> Response {
    let mut daemon = match ipc::hold_session().await {
        Ok(daemon) => daemon,
        Err(problem) => return error(StatusCode::SERVICE_UNAVAILABLE, problem),
    };
    let (send, receive) = mpsc::channel::<std::result::Result<Bytes, std::io::Error>>(1);
    tokio::spawn(async move {
        let mut heartbeat = tokio::time::interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                _ = send.closed() => break,
                _ = ipc::next(&mut daemon) => break,
                _ = heartbeat.tick() => {
                    if send.send(Ok(Bytes::from_static(b"\n"))).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        Body::from_stream(ReceiverStream::new(receive)),
    )
        .into_response()
}

async fn stream(input: String) -> Response {
    let mut reader = match ipc::connect(&input).await {
        Ok(reader) => reader,
        Err(_) => {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "JARVIS daemon is unavailable",
            );
        }
    };
    let (send, receive) = mpsc::channel::<std::result::Result<Bytes, std::io::Error>>(8);
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                _ = send.closed() => return,
                result = ipc::next(&mut reader) => match result {
                    Ok(Some(event)) => event,
                    _ => Event::Error("The JARVIS connection closed early".into()),
                },
            };
            let finished = matches!(event, Event::Done);
            let failed = matches!(event, Event::Error(ref message) if message == "The JARVIS connection closed early");
            let Ok(mut line) = serde_json::to_vec(&event) else {
                return;
            };
            line.push(b'\n');
            if send.send(Ok(Bytes::from(line))).await.is_err() || finished || failed {
                return;
            }
        }
    });
    (
        [(header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8")],
        Body::from_stream(ReceiverStream::new(receive)),
    )
        .into_response()
}

async fn discover_mcp(Json(connection): Json<crate::mcp::Connection>) -> Response {
    if let Err(problem) = crate::mcp::validate(std::slice::from_ref(&connection)) {
        return error(StatusCode::BAD_REQUEST, problem);
    }
    match crate::mcp::discover(&connection).await {
        Ok(tools) => Json(tools).into_response(),
        Err(problem) => error(StatusCode::BAD_GATEWAY, problem),
    }
}

async fn settings() -> Response {
    match crate::config::load() {
        Ok(config) => Json(config).into_response(),
        Err(problem) => error(StatusCode::INTERNAL_SERVER_ERROR, problem),
    }
}

async fn save_settings(Json(data): Json<serde_json::Value>) -> Response {
    match crate::config::save(&data.to_string()) {
        Ok(()) => {
            crate::ten_voice::close_speech_only().await;
            stream("/reload".into()).await
        }
        Err(problem) => error(StatusCode::BAD_REQUEST, problem),
    }
}

#[derive(Deserialize)]
struct Speech {
    text: String,
}
async fn speech(Json(input): Json<Speech>) -> Response {
    if input.text.trim().is_empty() || input.text.chars().count() > 360 {
        return error(
            StatusCode::BAD_REQUEST,
            "Send between 1 and 360 characters of speech",
        );
    }
    let result = async {
        let config = crate::config::load()?;
        let (rate, pcm) = crate::ten_voice::synthesize_without_capture(input.text, &config)
            .await
            .ok_or("Local TEN voice models are unavailable")??;
        let pcm = crate::audio::shift_pitch(rate, pcm, config.voice_pitch_semitones).await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(crate::audio::encode_wav(rate, pcm))
    }
    .await;
    match result {
        Ok(wav) => ([(header::CONTENT_TYPE, "audio/wav")], wav).into_response(),
        Err(problem) => error(StatusCode::SERVICE_UNAVAILABLE, problem),
    }
}

async fn transcribe(body: Bytes) -> Response {
    if body.is_empty() || body.len() > 1024 * 1024 {
        return error(StatusCode::BAD_REQUEST, "Record up to 15 seconds of speech");
    }
    let format = if body.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        "matroska"
    } else if body.starts_with(b"OggS") {
        "ogg"
    } else if body.starts_with(b"RIFF") && body.get(8..12) == Some(b"WAVE") {
        "wav"
    } else if body.get(4..8) == Some(b"ftyp") {
        "mov"
    } else {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Unsupported microphone recording format",
        );
    };
    let result = async {
        let pcm = crate::tools::run(
            "ffmpeg",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-protocol_whitelist",
                "pipe",
                "-f",
                format,
                "-i",
                "pipe:0",
                "-t",
                "15",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-f",
                "s16le",
                "pipe:1",
            ],
            Some(body.to_vec()),
            480_000,
        )
        .await?;
        crate::ten_voice::transcribe(&crate::config::load()?, pcm).await
    }
    .await;
    match result {
        Ok(text) => Json(serde_json::json!({"text": text})).into_response(),
        Err(problem) => error(StatusCode::UNPROCESSABLE_ENTITY, problem),
    }
}
