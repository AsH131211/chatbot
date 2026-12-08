use crate::{Result, config::Config, tools::Action};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, Write},
    net::IpAddr,
    time::Duration,
};

const VERSION: &str = "2025-11-25";
const MAX_MESSAGE: usize = 256 * 1024;
pub const MAX_CONNECTIONS: usize = 6;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub enabled_tools: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

pub fn endpoint(input: &str) -> Result<Url> {
    let url = Url::parse(input)?;
    let ip = url
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok());
    if !matches!(url.scheme(), "http" | "https")
        || !ip.is_some_and(|ip| ip.is_loopback())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(
            "MCP connections require a numeric loopback URL such as http://127.0.0.1:3001/mcp"
                .into(),
        );
    }
    Ok(url)
}

pub fn validate(connections: &[Connection]) -> Result<()> {
    let mut names = HashSet::new();
    if connections.len() > MAX_CONNECTIONS {
        return Err("Configure up to six MCP connections".into());
    }
    for connection in connections {
        if !valid_name(&connection.name) || !names.insert(connection.name.as_str()) {
            return Err("MCP connection names must be unique and use letters, digits, dots, hyphens or underscores".into());
        }
        if connection.enabled_tools.len() > 12
            || !connection.enabled_tools.iter().all(|name| valid_name(name))
        {
            return Err("Choose up to twelve valid tools per MCP connection".into());
        }
        endpoint(&connection.url)?;
    }
    Ok(())
}

struct Session {
    url: Url,
    client: Client,
    protocol: String,
    session: Option<reqwest::header::HeaderValue>,
    sequence: u64,
}

impl Session {
    async fn initialize(connection: &Connection) -> Result<Self> {
        let mut session = Self {
            url: endpoint(&connection.url)?,
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(8))
                .build()?,
            protocol: VERSION.into(),
            session: None,
            sequence: 0,
        };
        let (headers, result) = session
            .request(
                "initialize",
                json!({
                    "protocolVersion": VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "jarvis", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        let protocol = result["protocolVersion"]
            .as_str()
            .ok_or("MCP server returned no protocol version")?;
        if !matches!(protocol, "2025-11-25" | "2025-06-18" | "2025-03-26") {
            return Err(format!("Unsupported MCP protocol version {protocol}").into());
        }
        if !result["capabilities"]["tools"].is_object() {
            return Err("This MCP server does not expose tools".into());
        }
        session.protocol = protocol.into();
        session.session = headers.get("mcp-session-id").cloned();
        session
            .send(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))
            .await?;
        Ok(session)
    }

    async fn send(&self, message: Value) -> Result<Response> {
        let mut request = self
            .client
            .post(self.url.clone())
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", &self.protocol);
        if let Some(id) = &self.session {
            request = request.header("Mcp-Session-Id", id);
        }
        let response = request.json(&message).send().await?.error_for_status()?;
        if !response.status().is_success() {
            return Err("MCP server redirected the request".into());
        }
        Ok(response)
    }

    async fn close(&self) {
        if let Some(id) = &self.session {
            let _ = self
                .client
                .delete(self.url.clone())
                .header("MCP-Protocol-Version", &self.protocol)
                .header("Mcp-Session-Id", id)
                .timeout(Duration::from_secs(1))
                .send()
                .await;
        }
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<(reqwest::header::HeaderMap, Value)> {
        self.sequence += 1;
        let id = self.sequence;
        let response = self
            .send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        let headers = response.headers().clone();
        let event_stream = headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        let reply = read_response(response, id, event_stream).await?;
        if reply["id"] != id {
            return Err("MCP response ID did not match".into());
        }
        if let Some(error) = reply.get("error") {
            let message = error["message"]
                .as_str()
                .unwrap_or("MCP server returned an error");
            return Err(message.chars().take(300).collect::<String>().into());
        }
        let result = reply.get("result").cloned().ok_or("Missing MCP result")?;
        Ok((headers, result))
    }
}

async fn read_response(mut response: Response, id: u64, events: bool) -> Result<Value> {
    let mut buffer = Vec::new();
    let mut total = 0;
    let mut sse_data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        total += chunk.len();
        if total > MAX_MESSAGE {
            return Err("MCP response exceeds 256 KiB".into());
        }
        buffer.extend_from_slice(&chunk);
        if !events {
            continue;
        }
        let mut used = 0;
        for line in buffer.split_inclusive(|&byte| byte == b'\n') {
            if line.last() != Some(&b'\n') {
                break;
            }
            used += line.len();
            let line = std::str::from_utf8(line)?.trim_end_matches(['\r', '\n']);
            if let Some(payload) = line.strip_prefix("data:") {
                sse_data.extend_from_slice(payload.trim_start().as_bytes());
                sse_data.push(b'\n');
            } else if line.is_empty() && !sse_data.is_empty() {
                let value: Value = serde_json::from_slice(&sse_data)?;
                if value["id"] == id {
                    return Ok(value);
                }
                sse_data.clear();
            }
        }
        buffer.drain(..used);
    }
    if events {
        return Err("MCP stream ended without a response".into());
    }
    Ok(serde_json::from_slice(&buffer)?)
}

pub async fn discover(connection: &Connection) -> Result<Vec<Tool>> {
    let mut session = Session::initialize(connection).await?;
    let mut tools = Vec::<Tool>::new();
    let mut cursor = None;
    for _ in 0..3 {
        let params = match cursor {
            Some(cursor) => json!({"cursor":cursor}),
            None => json!({}),
        };
        let (_, result) = session.request("tools/list", params).await?;
        let items = result["tools"]
            .as_array()
            .ok_or("MCP tools/list returned no tool list")?;
        for value in items {
            let Ok(mut tool) = serde_json::from_value::<Tool>(value.clone()) else {
                continue;
            };
            if valid_name(&tool.name)
                && tool.input_schema.is_object()
                && tool.input_schema.to_string().len() <= 3500
            {
                tool.description = tool.description.chars().take(180).collect();
                tools.push(tool);
            }
        }
        cursor = result["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() || tools.len() >= 60 {
            break;
        }
    }
    tools.truncate(60);
    session.close().await;
    Ok(tools)
}

pub async fn call(config: &Config, server: &str, tool: &str, arguments: Value) -> Result<String> {
    let connection = config
        .mcp_connections
        .iter()
        .find(|entry| entry.name == server)
        .ok_or("This MCP connection is unavailable")?;
    if !connection.enabled_tools.iter().any(|name| name == tool) {
        return Err("This MCP tool is disabled".into());
    }
    if !arguments.is_object() || arguments.to_string().len() > 8192 {
        return Err("MCP tool arguments must be an object below 8 KiB".into());
    }
    let mut session = Session::initialize(connection).await?;
    let result = session
        .request("tools/call", json!({"name":tool, "arguments":arguments}))
        .await;
    session.close().await;
    let (_, reply) = result?;
    let texts = reply["content"]
        .as_array()
        .map(|content| {
            content
                .iter()
                .filter(|item| item["type"] == "text")
                .filter_map(|item| item["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let text = reply
        .get("structuredContent")
        .map_or(texts, Value::to_string);
    if reply["isError"] == true {
        return Err(text.chars().take(500).collect::<String>().into());
    }
    if text.is_empty() {
        return Ok("The MCP tool returned no text.".into());
    }
    Ok(text.chars().take(12_000).collect())
}

pub async fn serve_stdio() -> Result<()> {
    let config = crate::config::load()?;
    let cache = crate::context::SharedScreen::default();
    let mut output = std::io::stdout().lock();
    let mut initialized = false;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.len() > MAX_MESSAGE {
            return Err("MCP request exceeds 256 KiB".into());
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(_) => {
                writeln!(output, "{}", rpc_error(Value::Null, -32700, "Invalid JSON"))?;
                output.flush()?;
                continue;
            }
        };
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let method = request["method"].as_str().unwrap_or_default();
        let response = match method {
            "initialize" => {
                initialized = true;
                let protocol = request["params"]["protocolVersion"]
                    .as_str()
                    .filter(|version| {
                        matches!(*version, "2025-11-25" | "2025-06-18" | "2025-03-26")
                    })
                    .unwrap_or(VERSION);
                rpc_result(
                    id,
                    json!({"protocolVersion":protocol,"capabilities":{"tools":{}},"serverInfo":{"name":"jarvis","version":env!("CARGO_PKG_VERSION")}}),
                )
            }
            "ping" => rpc_result(id, json!({})),
            _ if !initialized => rpc_error(id, -32002, "Initialize first"),
            "tools/list" => rpc_result(
                id,
                json!({"tools":[
                    {"name":"system_status","description":"Read JARVIS machine memory usage and system load","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true}},
                    {"name":"list_processes","description":"Read the running process summary","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true}}
                ]}),
            ),
            "tools/call" => {
                let args = &request["params"]["arguments"];
                let selected = match request["params"]["name"].as_str() {
                    Some("system_status") => Some(Action::System),
                    Some("list_processes") => Some(Action::Processes),
                    _ => None,
                };
                if !args.is_null() && args.as_object().is_none_or(|args| !args.is_empty()) {
                    rpc_error(id, -32602, "This tool takes no arguments")
                } else if let Some(action) = selected {
                    let result = action.execute(&config, &cache).await;
                    let failed = result.is_err();
                    let text = result.unwrap_or_else(|error| error.to_string());
                    rpc_result(
                        id,
                        json!({"content":[{"type":"text","text":text}],"isError":failed}),
                    )
                } else {
                    rpc_error(id, -32602, "Unknown tool")
                }
            }
            _ => rpc_error(id, -32601, "Unknown method"),
        };
        writeln!(output, "{response}")?;
        output.flush()?;
    }
    Ok(())
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoints_cannot_escape_loopback() -> Result<()> {
        assert_eq!(endpoint("http://127.0.0.1:3001/mcp")?.port(), Some(3001));
        assert!(endpoint("http://[::1]/mcp").is_ok());
        assert!(endpoint("http://localhost/mcp").is_err());
        assert!(endpoint("http://127.0.0.1@example.com/mcp").is_err());
        assert!(endpoint("http://127.0.0.1/mcp?token=secret").is_err());
        Ok(())
    }
}
