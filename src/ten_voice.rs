use crate::{Result, audio, config::Config, ui};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
};

type Audio = (u32, Vec<u8>);
type Reply = oneshot::Sender<Result<Audio>>;
struct Speech {
    id: u64,
    text: String,
    speed: f32,
    reply: Reply,
}
static IDS: AtomicU64 = AtomicU64::new(1);
static BRIDGE: Mutex<Option<(u64, mpsc::Sender<Speech>)>> = Mutex::new(None);

pub fn home() -> Option<PathBuf> {
    std::env::var_os("JARVIS_VOICE_HOME").map(PathBuf::from)
}

pub fn model(config: &Config) -> Option<PathBuf> {
    config.zipformer_model.clone().or_else(|| {
        if config.whisper_model.is_some() {
            return None;
        }
        let candidate = home()?
            .parent()?
            .join("sherpa-onnx-streaming-zipformer-en-20M-2023-02-17");
        candidate.is_dir().then_some(candidate)
    })
}

pub async fn synthesize(text: String, speed: f32) -> Option<Result<Audio>> {
    let sender = BRIDGE.lock().ok()?.as_ref()?.1.clone();
    let (reply, response) = oneshot::channel();
    let id = IDS.fetch_add(1, Ordering::Relaxed);
    if sender
        .send(Speech {
            id,
            text,
            speed,
            reply,
        })
        .await
        .is_err()
    {
        return Some(Err("TEN voice graph stopped".into()));
    }
    Some(
        match tokio::time::timeout(Duration::from_secs(12), response).await {
            Ok(Ok(audio)) => audio,
            Ok(Err(_)) => Err("TEN speech synthesis was cancelled".into()),
            Err(_) => Err("TEN speech synthesis timed out".into()),
        },
    )
}

struct Registration(u64);
impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut bridge) = BRIDGE.lock()
            && bridge.as_ref().is_some_and(|(id, _)| *id == self.0)
        {
            *bridge = None;
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Ready,
    SpeechStarted,
    Partial { text: String },
    Final { text: String },
    Audio { id: u64, rate: u32, samples: String },
    SynthesisError { id: u64, message: String },
    Error { message: String },
}

fn worker(config: &Config, model: &Path) -> Result<Command> {
    let home = home().ok_or("Set JARVIS_VOICE_HOME or start from jarvis.sh")?;
    let app = home.join("ten");
    let packages = app.join("ten_packages/system");
    let binding = packages.join("ten_runtime_python");
    let runtime = home.join(".runtime");
    let lib = runtime.join("lib");
    let site = runtime.join("site");
    let kokoro = config.kokoro_model.clone().or_else(|| {
        let bundle = home.join("models/kokoro-multi-lang-v1_0");
        bundle.is_dir().then_some(bundle)
    });
    let vad = config
        .ten_vad_library
        .clone()
        .unwrap_or_else(|| lib.join("libten_vad.so"));
    if !binding.join("lib/libten_runtime_python.so").is_file() || !site.is_dir() {
        return Err("Install the local TEN voice runtime in voice/.runtime first".into());
    }
    let python = config
        .voice_python
        .clone()
        .or_else(|| std::env::var_os("JARVIS_VOICE_PYTHON").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("python3"));
    let mut command = Command::new(python);
    command
        .current_dir(app)
        .arg("-u")
        .arg("main.py")
        .env(
            "PYTHONPATH",
            std::env::join_paths([site, binding.join("lib"), binding.join("interface")])?,
        )
        .env(
            "LD_LIBRARY_PATH",
            std::env::join_paths([lib, packages.join("ten_runtime/lib")])?,
        )
        .env("JARVIS_ZIPFORMER", std::fs::canonicalize(model)?)
        .env("JARVIS_TEN_VAD", std::fs::canonicalize(vad)?);
    command
        .env_remove("JARVIS_KOKORO_MODEL")
        .env_remove("JARVIS_PIPER_MODEL");
    if let Some(kokoro) = kokoro {
        command
            .env("JARVIS_KOKORO_MODEL", std::fs::canonicalize(kokoro)?)
            .env("JARVIS_KOKORO_VOICE", config.kokoro_voice.to_string())
            .env("JARVIS_KOKORO_THREADS", config.threads.min(6).to_string());
    } else if let Some(piper) = &config.piper_model {
        command.env("JARVIS_PIPER_MODEL", std::fs::canonicalize(piper)?);
    } else {
        return Err(
            "Install the Kokoro voice bundle in voice/models or set kokoro_model in Settings"
                .into(),
        );
    }
    Ok(command)
}

async fn write(input: &mut tokio::process::ChildStdin, packet: serde_json::Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&packet)?;
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(2), input.write_all(&bytes)).await??;
    Ok(())
}

pub async fn listen(config: Config, model: PathBuf, mut stop: oneshot::Receiver<()>) -> Result<()> {
    let SpeechWorker {
        _child,
        mut input,
        mut output,
    } = tokio::select! {
        _ = &mut stop => return Ok(()),
        worker = SpeechWorker::start(&config, &model) => worker?,
    };
    let (sender, mut speech) = mpsc::channel::<Speech>(4);
    let id = IDS.fetch_add(1, Ordering::Relaxed);
    *BRIDGE.lock().map_err(|_| "Voice bridge unavailable")? = Some((id, sender));
    let _registration = Registration(id);
    tokio::spawn(close_speech_only());
    let mut recorder = audio::recorder(&config)?;
    let mic = recorder
        .stdout
        .take()
        .ok_or("Microphone stream unavailable")?;
    let (frames, mut audio_frames) = mpsc::channel(8);
    struct Capture(tokio::task::JoinHandle<()>);
    impl Drop for Capture {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _capture = Capture(tokio::spawn(async move {
        let mut mic = mic;
        loop {
            let mut frame = [0; 512];
            if mic.read_exact(&mut frame).await.is_err() || frames.send(frame).await.is_err() {
                break;
            }
        }
    }));
    let duplex = config.voice_headphones
        || (config.capture_device.is_some() && config.playback_device.is_some());
    let mut turns = audio::VoiceTurns::new(&config.wake_phrase);
    let mut replies: HashMap<u64, Reply> = HashMap::new();
    let mut tick = 0_u32;
    ui::post(12, "on", 0);
    loop {
        tokio::select! {
            biased;
            _ = &mut stop => return Ok(()),
            line = output.next_line() => {
                let line = line?.ok_or("TEN voice graph exited")?;
                if line.len() > 2 * 1024 * 1024 { return Err("TEN voice frame exceeds 2 MiB".into()); }
                match serde_json::from_str(&line)? {
                    Event::SpeechStarted if (duplex || !audio::speaking()) &&
                        (turns.active() || audio::speaking()) => {
                        turns.extend();
                        if ui::interrupt_voice() {
                            replies.clear();
                            write(&mut input, json!({"type": "flush"})).await?;
                            ui::post(9, "Listening", 0);
                        }
                    }
                    Event::Partial { text } if turns.active() || turns.wake(&text) => {
                        ui::post(10, format!("Listening · {text}"), 0);
                    }
                    Event::Final { text } => turns.dispatch(&text),
                    Event::Audio { id, rate, samples } => {
                        if let Some(reply) = replies.remove(&id) {
                            let _ = reply.send(STANDARD.decode(samples).map(|pcm| (rate, pcm)).map_err(Into::into));
                        }
                    }
                    Event::SynthesisError { id, message } => {
                        if let Some(reply) = replies.remove(&id) { let _ = reply.send(Err(message.into())); }
                    }
                    Event::Error { message } => return Err(message.into()),
                    _ => {}
                }
            }
            Some(job) = speech.recv() => {
                replies.retain(|_, reply| !reply.is_closed());
                if !job.reply.is_closed() {
                    write(&mut input, json!({"type": "speak", "id": job.id, "text": job.text, "speed": job.speed})).await?;
                    replies.insert(job.id, job.reply);
                }
            }
            frame = audio_frames.recv() => {
                let frame = frame.ok_or("Microphone capture stopped")?;
                if !duplex && audio::speaking() { continue; }
                tick = tick.wrapping_add(1);
                if tick.is_multiple_of(4) { audio::post_level(&frame); }
                write(&mut input, json!({"type": "pcm", "samples": STANDARD.encode(frame)})).await?;
            }
        }
    }
}

struct SpeechWorker {
    _child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl SpeechWorker {
    async fn start(config: &Config, model: &Path) -> Result<Self> {
        let mut child = worker(config, model)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut instance = Self {
            input: child.stdin.take().ok_or("TEN input unavailable")?,
            output: BufReader::new(child.stdout.take().ok_or("TEN output unavailable")?).lines(),
            _child: child,
        };
        if !matches!(instance.next().await?, Event::Ready) {
            return Err("TEN speech worker did not become ready".into());
        }
        Ok(instance)
    }

    async fn next(&mut self) -> Result<Event> {
        let line = tokio::time::timeout(Duration::from_secs(12), self.output.next_line())
            .await??
            .ok_or("TEN speech worker exited")?;
        if line.len() > 2 * 1024 * 1024 {
            return Err("TEN voice frame exceeds 2 MiB".into());
        }
        Ok(serde_json::from_str(&line)?)
    }
}

static SPEECH_ONLY: tokio::sync::Mutex<Option<SpeechWorker>> = tokio::sync::Mutex::const_new(None);

pub async fn warm_speech_only(config: &Config) -> Result<()> {
    if BRIDGE.lock().is_ok_and(|bridge| bridge.is_some()) {
        return Ok(());
    }
    if let Some(model) = model(config) {
        let mut cache = SPEECH_ONLY.lock().await;
        if cache.is_none() {
            *cache = Some(SpeechWorker::start(config, &model).await?);
        }
    }
    Ok(())
}

pub async fn close_speech_only() {
    SPEECH_ONLY.lock().await.take();
}

pub async fn synthesize_without_capture(text: String, config: &Config) -> Option<Result<Audio>> {
    let model = model(config)?;
    Some(
        async {
            let mut cache = SPEECH_ONLY.lock().await;
            // If interrupted while reading a reply, drop the worker and its partial frame.
            let mut worker = match cache.take() {
                Some(worker) => worker,
                None => SpeechWorker::start(config, &model).await?,
            };
            let id = IDS.fetch_add(1, Ordering::Relaxed);
            write(
                &mut worker.input,
                json!({"type": "speak", "id": id, "text": text, "speed": config.kokoro_speed}),
            )
            .await?;
            match worker.next().await? {
                Event::Audio {
                    id: received,
                    rate,
                    samples,
                } if received == id => {
                    let pcm = STANDARD.decode(samples)?;
                    *cache = Some(worker);
                    Ok((rate, pcm))
                }
                Event::SynthesisError { message, .. } | Event::Error { message } => {
                    Err(message.into())
                }
                _ => Err("Unexpected reply from TEN speech worker".into()),
            }
        }
        .await,
    )
}

pub async fn transcribe(config: &Config, pcm: Vec<u8>) -> Result<String> {
    let model = model(config).ok_or("Local Zipformer speech recognition is unavailable")?;
    let mut worker = SpeechWorker::start(config, &model).await?;
    // Pipe audio and consume events in parallel so a verbose decoder cannot fill stdout.
    let input = &mut worker.input;
    let output = &mut worker.output;
    let feed = async {
        let mut frames = pcm
            .chunks(512)
            .map(|chunk| {
                let mut frame = [0; 512];
                frame[..chunk.len()].copy_from_slice(chunk);
                frame
            })
            .collect::<Vec<_>>();
        frames.extend([[0; 512]; 35]);
        for frame in frames {
            write(
                input,
                json!({"type": "pcm", "samples": STANDARD.encode(frame)}),
            )
            .await?;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    let mut feed = std::pin::pin!(feed);
    let mut fed = false;
    let mut text = String::new();
    let mut partial = String::new();
    loop {
        let wait = if fed {
            Duration::from_millis(800)
        } else {
            Duration::from_secs(12)
        };
        tokio::select! {
            result = &mut feed, if !fed => { result?; fed = true; }
            line = tokio::time::timeout(wait, output.next_line()) => {
                let line = match line {
                    Ok(result) => result?.ok_or("TEN transcription exited")?,
                    Err(_) if fed => break,
                    Err(_) => return Err("TEN transcription timed out".into()),
                };
                match serde_json::from_str(&line)? {
                    Event::Partial { text } => partial = text,
                    Event::Final { text: final_text } => {
                        if !text.is_empty() && !final_text.is_empty() { text.push(' '); }
                        text.push_str(&final_text);
                        partial.clear();
                    }
                    Event::Error { message } => return Err(message.into()),
                    _ => {}
                }
            }
        }
    }
    if !partial.is_empty() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&partial);
    }
    if text.trim().is_empty() {
        return Err("No speech detected".into());
    }
    Ok(text)
}
