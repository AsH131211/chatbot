use crate::{Result, config::Config};
use reqwest::Client;
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::{Child, Command};

pub enum AgentResponse {
    Answer(String),
    Call { name: String, arguments: Value },
}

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

    pub async fn select_tool(&self, task: &str, tools: Vec<Value>) -> Result<AgentResponse> {
        self.select_tool_with(&[
            json!({"role":"system","content":"You are JARVIS, a local assistant with tools. Use an available tool when the user explicitly asks to inspect live state, work with a file, research the web, call a connected tool, or run a command. Select at most one tool. Answer conversational questions directly. Every tool is executed by JARVIS after policy checks. Never invent tool outputs."}),
            json!({"role":"user","content":task}),
        ], tools, 350).await
    }

    pub async fn select_tool_with(
        &self,
        messages: &[Value],
        tools: Vec<Value>,
        max_tokens: u32,
    ) -> Result<AgentResponse> {
        let request = json!({
            "messages": messages,
            "tools":tools, "tool_choice":"auto", "parallel_tool_calls":false,
            "chat_template_kwargs":{"enable_thinking":false}, "stream":false, "temperature":0,
            "max_tokens":max_tokens, "cache_prompt":false
        });
        let response = self.chat_request().json(&request).send().await?;
        if !response.status().is_success() {
            return Err(format!("Agent mode needs a tool-capable llama.cpp chat template. The model returned HTTP {}.", response.status()).into());
        }
        let reply: Value = response.json().await?;
        let message = &reply["choices"][0]["message"];
        if let Some(calls) = message["tool_calls"]
            .as_array()
            .filter(|calls| !calls.is_empty())
        {
            if calls.len() != 1 {
                return Err("Choose one tool per Agent request".into());
            }
            let function = &calls[0]["function"];
            let name = function["name"]
                .as_str()
                .ok_or("The model returned a tool without a name")?;
            let arguments = function
                .get("arguments")
                .ok_or("The model returned a tool without arguments")?;
            let arguments: Value = if let Some(arguments) = arguments.as_str() {
                if arguments.len() > 8192 {
                    return Err("Model tool arguments exceed 8 KiB".into());
                }
                serde_json::from_str(arguments)?
            } else {
                arguments.clone()
            };
            return Ok(AgentResponse::Call {
                name: name.into(),
                arguments,
            });
        }
        let text = message["content"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .ok_or("The model returned no Agent answer")?;
        Ok(AgentResponse::Answer(text.into()))
    }

    fn chat_request(&self) -> reqwest::RequestBuilder {
        let request = self.client.post(self.url("/v1/chat/completions"));
        if self.key.is_empty() {
            request
        } else {
            request.bearer_auth(&self.key)
        }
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
        request["chat_template_kwargs"] = json!({"enable_thinking": false});
        let endpoint = self.chat_request();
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
