use crate::{Result, config::Config};
use reqwest::Client;
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::{Child, Command};

pub struct Model {
    child: Option<Child>,
    port: u16,
    key: String,
    client: Client,
}

impl Model {
    pub fn new() -> Result<Self> {
        Ok(Self {
            child: None,
            port: 0,
            key: String::new(),
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(180))
                .build()?,
        })
    }

    pub async fn start(
        &mut self,
        path: &Path,
        layers: u32,
        context: u32,
        threads: u32,
        projector: Option<&Path>,
    ) -> Result<()> {
        if let Some(child) = &mut self.child
            && child.try_wait()?.is_none()
        {
            return Ok(());
        }
        if !path.is_file() {
            return Err(format!(
                "Set the GGUF model path in Settings. File unavailable: {}",
                path.display()
            )
            .into());
        }
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        self.port = listener.local_addr()?.port();
        let mut entropy = [0u8; 32];
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut entropy)?;
        self.key = entropy.iter().map(|byte| format!("{byte:02x}")).collect();
        drop(listener);
        let mut server = Command::new("llama-server");
        if let Some(projector) = projector {
            if !projector.is_file() {
                return Err("Vision projector file unavailable".into());
            }
            server
                .arg("--mmproj")
                .arg(projector)
                .arg("--no-mmproj-offload");
        }
        let mut child = server
            .env("LLAMA_API_KEY", &self.key)
            .args([
                "--host",
                "127.0.0.1",
                "--port",
                &self.port.to_string(),
                "--model",
            ])
            .arg(path)
            .args([
                "--ctx-size",
                &context.to_string(),
                "--n-gpu-layers",
                &layers.to_string(),
                "--threads",
                &threads.to_string(),
                "--parallel",
                "1",
                "--no-webui",
                "--offline",
                "--no-slots",
                "--cache-ram",
                "0",
                "--sleep-idle-seconds",
                "300",
                "--reasoning-format",
                "none",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(status) = child.try_wait()? {
                return Err(
                    format!("llama-server exited with {status}; see daemon diagnostics").into(),
                );
            }
            if self
                .client
                .get(self.url("/health"))
                .bearer_auth(&self.key)
                .timeout(Duration::from_millis(400))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                self.child = Some(child);
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("llama-server did not become ready within 90 seconds".into());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub async fn complete(
        &self,
        messages: &[Value],
        max_tokens: u32,
        schema: Option<Value>,
        mut on_text: impl FnMut(&str),
    ) -> Result<String> {
        let mut request = json!({"messages": messages, "stream": true, "max_tokens": max_tokens,
            "temperature": if schema.is_some() { 0.0 } else { 0.55 }});
        if let Some(schema) = schema {
            request["response_format"] = json!({"type": "json_object", "schema": schema});
        }
        if self.child.is_none() {
            request["chat_template_kwargs"] = json!({"enable_thinking": false});
        }
        let endpoint = self.client.post(self.url("/v1/chat/completions"));
        let endpoint = if self.key.is_empty() {
            endpoint
        } else {
            endpoint.bearer_auth(&self.key)
        };
        let mut response = endpoint.json(&request).send().await?.error_for_status()?;
        let mut buffer = Vec::new();
        let mut answer = String::new();
        while let Some(chunk) = response.chunk().await? {
            buffer.extend_from_slice(&chunk);
            if buffer.len() > 1024 * 1024 {
                return Err("Oversized inference event".into());
            }
            let mut consumed = 0;
            for line in buffer.split_inclusive(|&byte| byte == b'\n') {
                if line.last() != Some(&b'\n') {
                    break;
                }
                consumed += line.len();
                let line = std::str::from_utf8(line)?.trim_end();
                let Some(data) = line.strip_prefix("data: ") else {
                    continue;
                };
                if data == "[DONE]" {
                    return Ok(answer);
                }
                let event: Value = serde_json::from_str(data)?;
                if let Some(error) = event.get("error") {
                    return Err(format!("llama-server: {error}").into());
                }
                if let Some(delta) = event
                    .pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                {
                    answer.push_str(delta);
                    on_text(delta);
                }
            }
            buffer.drain(..consumed);
        }
        Err("Inference stream ended early".into())
    }
}

pub struct Inference {
    pub main: Model,
    pub command: Model,
}

impl Inference {
    pub fn new() -> Result<Self> {
        Ok(Self {
            main: Model::new()?,
            command: Model::new()?,
        })
    }

    pub async fn start_main(&mut self, config: &Config) -> Result<()> {
        let port = config
            .main_server_port
            .map(|port| port.get())
            .or_else(|| config.main_model.as_os_str().is_empty().then_some(8080));
        if let Some(port) = port {
            self.main.port = port;
            self.main.key = std::env::var("JARVIS_MAIN_API_KEY").unwrap_or_default();
            return Ok(());
        }
        self.main
            .start(
                &config.main_model,
                config.gpu_layers,
                config.context_tokens,
                config.threads,
                None,
            )
            .await
    }
}
