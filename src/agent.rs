use crate::{Result, config::Config, mcp, tools::Action};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
pub struct Builtin {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub approval: bool,
    #[serde(skip)]
    arguments: &'static [&'static str],
}

pub const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "system_status",
        title: "System status",
        description: "Read local memory and CPU load.",
        approval: false,
        arguments: &[],
    },
    Builtin {
        name: "list_processes",
        title: "Processes",
        description: "Read currently running processes and resource usage.",
        approval: false,
        arguments: &[],
    },
    Builtin {
        name: "active_window",
        title: "Active window",
        description: "Identify the foreground application.",
        approval: false,
        arguments: &[],
    },
    Builtin {
        name: "read_file",
        title: "Read a file",
        description: "Read a UTF-8 file in the approved workspace. Supply its path.",
        approval: true,
        arguments: &["path"],
    },
    Builtin {
        name: "find_files",
        title: "Find files",
        description: "Find workspace files by glob pattern. Use directory . for the workspace root.",
        approval: true,
        arguments: &["directory", "pattern"],
    },
    Builtin {
        name: "write_file",
        title: "Create a file",
        description: "Create a new text file in the workspace. Supply its path and content.",
        approval: true,
        arguments: &["path", "content"],
    },
    Builtin {
        name: "web_search",
        title: "Web research",
        description: "Search the public web for current information and cite sources. Supply search words in query.",
        approval: true,
        arguments: &["query"],
    },
    Builtin {
        name: "run_terminal",
        title: "Sandboxed terminal",
        description: "Run a shell command in the read-only workspace sandbox. Only use after a direct request to run a command.",
        approval: true,
        arguments: &["command"],
    },
];

pub fn default_tools() -> Vec<String> {
    BUILTINS.iter().map(|tool| tool.name.to_owned()).collect()
}

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|tool| tool.name == name)
}

enum Binding {
    Local(&'static Builtin),
    Mcp { server: String, tool: String },
}

struct Entry {
    name: String,
    binding: Binding,
    definition: Value,
}

pub struct Catalog(Vec<Entry>);

impl Catalog {
    pub async fn new(config: &Config) -> Self {
        let mut entries = Vec::new();
        let mut size = 0;
        for builtin in BUILTINS {
            if !config.agent_tools.iter().any(|name| name == builtin.name) {
                continue;
            }
            let properties = builtin
                .arguments
                .iter()
                .map(|&field| (field.to_owned(), json!({"type":"string"})))
                .collect::<serde_json::Map<_, _>>();
            let definition = definition(
                builtin.name,
                builtin.description,
                json!({
                    "type":"object","properties":properties,"required":builtin.arguments,"additionalProperties":false
                }),
            );
            size += definition.to_string().len();
            entries.push(Entry {
                name: builtin.name.into(),
                binding: Binding::Local(builtin),
                definition,
            });
        }

        let mut discovery = tokio::task::JoinSet::new();
        for (index, connection) in config.mcp_connections.iter().cloned().enumerate() {
            if connection.enabled_tools.is_empty() {
                continue;
            }
            discovery.spawn(async move {
                let list = mcp::discover(&connection).await;
                (index, connection, list)
            });
        }
        let mut discovered = Vec::new();
        while let Some(Ok(entry)) = discovery.join_next().await {
            discovered.push(entry);
        }
        discovered.sort_by_key(|(index, _, _)| *index);
        for (index, connection, result) in discovered {
            let Ok(tools) = result else { continue };
            for (serial, tool) in tools.into_iter().enumerate() {
                if !connection.enabled_tools.contains(&tool.name) {
                    continue;
                }
                let alias = format!("mcp_{index}_{serial}");
                let description =
                    format!("{} on {}. {}", tool.name, connection.name, tool.description);
                let definition = definition(&alias, &description, tool.input_schema);
                size += definition.to_string().len();
                if size > 9000 || entries.len() >= 16 {
                    break;
                }
                entries.push(Entry {
                    name: alias,
                    binding: Binding::Mcp {
                        server: connection.name.clone(),
                        tool: tool.name,
                    },
                    definition,
                });
            }
        }
        Self(entries)
    }

    pub fn definitions(&self) -> Vec<Value> {
        self.0
            .iter()
            .map(|entry| entry.definition.clone())
            .collect()
    }

    pub fn action(&self, name: &str, arguments: Value) -> Result<(String, Action)> {
        let entry = self
            .0
            .iter()
            .find(|entry| entry.name == name)
            .ok_or("The model requested a disabled or unknown tool")?;
        let object = arguments
            .as_object()
            .ok_or("Model tool arguments must be an object")?;
        match &entry.binding {
            Binding::Local(tool) => {
                if object.len() != tool.arguments.len()
                    || !tool.arguments.iter().all(|field| {
                        object
                            .get(*field)
                            .and_then(Value::as_str)
                            .is_some_and(|value| !value.trim().is_empty())
                    })
                {
                    return Err("The model supplied invalid tool arguments".into());
                }
                let argument = |name: &str| arguments[name].as_str().unwrap_or_default().to_owned();
                let action = match tool.name {
                    "system_status" => Action::System,
                    "list_processes" => Action::Processes,
                    "active_window" => Action::ActiveWindow,
                    "read_file" => Action::Read {
                        path: argument("path"),
                    },
                    "find_files" => Action::Find {
                        directory: argument("directory"),
                        pattern: argument("pattern"),
                    },
                    "write_file" => Action::Create {
                        path: argument("path"),
                        content: argument("content"),
                    },
                    "web_search" => Action::Research {
                        query: argument("query"),
                    },
                    "run_terminal" => Action::Execute {
                        program: "/usr/bin/bash".into(),
                        args: vec![
                            "--noprofile".into(),
                            "--norc".into(),
                            "-c".into(),
                            argument("command"),
                        ],
                    },
                    _ => return Err("Unknown built-in tool".into()),
                };
                Ok((tool.title.into(), action))
            }
            Binding::Mcp { server, tool } => Ok((
                format!("{server} · {tool}"),
                Action::Mcp {
                    server: server.clone(),
                    tool: tool.clone(),
                    arguments,
                },
            )),
        }
    }
}

fn definition(name: &str, description: &str, schema: Value) -> Value {
    json!({"type":"function","function":{"name":name,"description":description,"parameters":schema}})
}
