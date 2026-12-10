use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    time::{Instant, timeout},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub name: String,
    pub arguments: Value,
}

struct Worker {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

#[derive(Default)]
struct State {
    worker: Option<Worker>,
    retry_at: Option<Instant>,
}

#[derive(Clone)]
pub struct Needle {
    state: Arc<Mutex<State>>,
    python: PathBuf,
    weights: Option<PathBuf>,
    debug: bool,
}

impl Needle {
    pub fn new(settings: &super::Settings) -> Option<Self> {
        settings.needle_enabled.then(|| Self {
            state: Arc::default(),
            python: settings
                .needle_python
                .clone()
                .unwrap_or_else(|| "python3".into()),
            weights: settings.needle_weights.clone(),
            debug: settings.debug,
        })
    }

    pub fn warm(&self) {
        let needle = self.clone();
        tokio::spawn(async move {
            let mut state = needle.state.lock().await;
            needle.start(&mut state).await;
        });
    }

    async fn start(&self, state: &mut State) {
        if state.worker.is_some() || state.retry_at.is_some_and(|at| at > Instant::now()) {
            return;
        }
        let setup = async {
            let mut command = Command::new(&self.python);
            command
                .args(["-I", "-u", "-c", include_str!("needle.py")])
                .env("CUDA_VISIBLE_DEVICES", "")
                .env("HIP_VISIBLE_DEVICES", "")
                .env("ROCR_VISIBLE_DEVICES", "")
                .env("CACTUS_TELEMETRY", "0")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            if let Some(weights) = &self.weights {
                command.env("JARVIS_NEEDLE_WEIGHTS", weights);
            }
            let mut child = command.spawn().ok()?;
            let stdin = child.stdin.take()?;
            let mut stdout = BufReader::new(child.stdout.take()?);
            let mut line = String::new();
            stdout.read_line(&mut line).await.ok()?;
            if line.trim() != r#"{"ready":true}"# {
                return None;
            }
            Some(Worker {
                _child: child,
                stdin,
                stdout,
            })
        };
        state.worker = timeout(Duration::from_secs(90), setup).await.ok().flatten();
        if state.worker.is_none() {
            state.retry_at = Some(Instant::now() + Duration::from_secs(60));
        }
        if self.debug {
            eprintln!("Memory Needle ready={}", state.worker.is_some());
        }
    }

    pub async fn select(&self, operation: &str, text: &str) -> Vec<Call> {
        let Ok(mut state) = self.state.try_lock() else {
            return Vec::new();
        };
        let Some(mut worker) = state.worker.take() else {
            let should_warm = state.retry_at.is_none_or(|at| at <= Instant::now());
            drop(state);
            if should_warm {
                self.warm();
            }
            return Vec::new();
        };
        let result = timeout(Duration::from_millis(350), async {
            let mut input = json!({"operation":operation,"text":text}).to_string();
            input.push('\n');
            worker.stdin.write_all(input.as_bytes()).await.ok()?;
            let mut line = String::new();
            if worker.stdout.read_line(&mut line).await.ok()? == 0 || line.len() > 8192 {
                return None;
            }
            serde_json::from_str::<Vec<Call>>(&line)
                .ok()
                .filter(|calls| calls.len() <= 2)
        })
        .await
        .ok()
        .flatten();
        if let Some(calls) = result {
            state.worker = Some(worker);
            if self.debug {
                eprintln!("Memory Needle operation={operation} calls={}", calls.len());
            }
            calls
        } else {
            state.retry_at = Some(Instant::now() + Duration::from_secs(60));
            Vec::new()
        }
    }
}
