# JARVIS

JARVIS is a local AI assistant for Linux. Its browser interface brings together chat, document questions, web research, and tool use. A Rust daemon connects to llama.cpp and manages conversation context, permissions, and local tools over a private Unix socket. The same daemon serves the CLI and the optional GTK4 Wayland capsule.

## Quick start

You need a Rust toolchain with Cargo, a C compiler, `pkg-config`, and development files for GTK4, gtk4-layer-shell, and libxml2. Run the launcher from your desktop session with `XDG_RUNTIME_DIR` set and a default browser configured.

Start `llama-server` with an instruct GGUF model. JARVIS defaults to a server at `127.0.0.1:8080`.

```sh
llama-server -m /absolute/path/to/model.gguf --host 127.0.0.1 --port 8080
```

In another terminal, from the project root:

```sh
cargo build --release --locked
./jarvis.sh
```

The launcher starts or reuses the daemon and opens the browser interface. To open it manually, run `./jarvis.sh gui --print-url`. Keep the printed URL private because it contains the session access token.

| Command | Purpose |
| --- | --- |
| `./jarvis.sh` | Open the browser UI |
| `./jarvis.sh settings` | Open Settings in the browser |
| `./jarvis.sh cli` | Start an interactive terminal prompt |
| `./jarvis.sh both` | Open the browser UI and terminal prompt |
| `./jarvis.sh capsule` | Open the GTK4 Wayland capsule |
| `./jarvis.sh ask "Show system resource usage"` | Send a single prompt |
| `./jarvis.sh status` | Check the daemon |

## Using JARVIS

- **Chat** handles conversation and local questions such as system load, disk space, and directory contents. Use **Attach** to add up to four files, each up to 4 MiB. Text PDFs use `pdftotext`, DOCX uses Python 3, and UTF-8 text files can be attached directly. Scanned PDFs need OCR before upload.
- **Agent** turns requests into local tool actions and falls back to structured model output when native tool calls are unavailable. Terminal approvals show the proposed command. After approval, the terminal runs it in the sandbox and displays its output. Configure available tools in the browser.
- **Research** runs a SearXNG search, reads selected pages, and streams an answer with citations. Configure the endpoint under `web_search.searxng.base_url` and enable JSON responses in SearXNG under `search.formats`. The default endpoint is `http://127.0.0.1:8888`. Search queries go to the configured SearXNG instance.
- **MCP connections** accepts numeric loopback Streamable HTTP endpoints. Discover and enable the tools you want to make available to Agent. For clients that need a stdio server, `./jarvis.sh mcp` exposes the read-only `system_status` and `list_processes` tools.

In Auto mode, the model decides when outside evidence would help and builds queries using the conversation. Requests about live updates, recent outcomes, schedules, postponements or availability trigger a fresh SearXNG search even if the model initially opts to answer directly. Short standalone topic lookups can also trigger a search. When an ordinary answer starts with uncertainty, JARVIS can retry through research. If it finds no usable evidence, it reports that it could not verify the answer online.

### Workspace and approvals

The project launcher sets `JARVIS_WORKSPACE_ROOT` to the project directory by default. Set that variable before starting the daemon or specify `workspace_root` in Settings to use a different directory. Scoped file reads, edits, screenshot exports, terminal commands, and desktop changes require approval. Confirm from the UI or use `./jarvis.sh confirm ID`. Each approval applies to one action and expires after 90 seconds.

Terminal commands require Bubblewrap with unprivileged user namespaces on x86-64. The sandbox mounts the workspace read-only at `/workspace` and blocks ordinary network connections. Approved, standalone `ip link show`, `ip address show`, and `ip route show` commands can query the host through routing netlink. Confirmed file tools can make edits through their own workspace controls. Screen capture is disabled by default. Desktop actions depend on the graphical session and the utilities needed for the requested action.

## Configuration

Open **Settings** in the browser or edit `${XDG_CONFIG_HOME:-~/.config}/jarvis/config.json`. Set `JARVIS_CONFIG` to use another file. Use `target/release/jarvis config` to print effective settings and `./jarvis.sh reload` after a manual edit.

| Setting | Purpose |
| --- | --- |
| `main_server_port` | Use an existing loopback llama.cpp server on this port |
| `main_model` | Use an absolute GGUF path with a JARVIS-managed `llama-server`. Leave `main_server_port` unset for this mode |
| `command_model` | Use a separate GGUF for local command routing |
| `vision_model`, `vision_projector` | Set matching GGUF files for local screen description |
| `web_search.mode` | Choose `auto`, `always`, or `off` for automatic research |
| `web_search.searxng.engines` | Select explicit engines for JARVIS, such as `["brave", "duckduckgo"]`. An empty list uses the instance defaults for the selected categories |
| `web_search.searxng.fallback_engines` | Try these engines if the primary list returns no usable results. For example, `["google"]` uses ordinary Google Search through SearXNG |
| `web_search.searxng.podman_container` | Name an existing Podman container for session-managed search. Set to `null` to manage SearXNG yourself |

Set `JARVIS_MAIN_API_KEY` in the daemon environment if the llama.cpp server requires authentication. Restart the daemon after changing its environment or the SearXNG container startup settings.

## Development

| Path | Contents |
| --- | --- |
| `src/` | Rust daemon, CLI, local tools, and browser API |
| `frontend/` | Browser HTML, CSS, and JavaScript embedded in the Rust binary |
| `native/` | GTK4 capsule and HTML extraction |
| `scripts/` | Smoke checks |
| `packaging/` | systemd user service and desktop launcher |

```sh
cargo fmt --check
cargo clippy --locked -- -D warnings
cargo test --locked
node --check frontend/app.js
```

After building in release mode, run `scripts/smoke-workspace.sh target/release/jarvis` to exercise workspace permissions. Run `scripts/smoke.sh target/release/jarvis /absolute/path/to/model.gguf` for inference and IPC checks.

Frontend changes require rebuilding the binary and starting a fresh JARVIS browser server. The browser server exits when the daemon stops.

### Desktop installation

Install the binary with `cargo install --locked --path . --root ~/.local` and ensure `~/.local/bin` is on your session's PATH. Copy the [user service](packaging/jarvis.service) to `~/.config/systemd/user/` and the [desktop launcher](packaging/local.jarvis.Assistant.desktop) to `~/.local/share/applications/`. Start the daemon in your graphical session before using the desktop launcher. Desktop integrations need the session's Wayland environment and, for Hyprland actions, `HYPRLAND_INSTANCE_SIGNATURE`.

## Local conversation memory

JARVIS stores completed user and assistant turns in SQLite, including timestamps, conversation IDs, and relevant tool evidence or cited web sources. The default database is `${XDG_STATE_HOME:-~/.local/state}/jarvis/memory.sqlite`. A custom `JARVIS_CONFIG` uses a sibling `*.memory.sqlite` for isolation. The database is private to the local user and is plaintext. Full transcripts can contain sensitive text you entered. Credential-like text is excluded from indexing and fact extraction by a best-effort filter.

**New conversation** clears recent prompt context and starts a new scope. The browser and CLI attached to one daemon share the active conversation. Cross-conversation recall is off by default. Enable it if you want explicit recall and relevant personal questions to bring back material from older conversations or previous launches. The complete transcript stays on disk. JARVIS builds answers with a bounded recent window and a few SQLite FTS5 hits. A saved fact contains a user statement and source message ID. Assistant claims remain labelled as assistant text. Current web questions still use SearXNG. Previous web citations and supporting excerpts are stored for provenance, and live research still applies its own freshness and cache rules.

Set the following fields in **Settings → Configuration**. Include only the fields you want to change.

```json
{
  "memory": {
    "enabled": true,
    "cross_conversation": false,
    "recent_tokens": 640,
    "recent_turns": 6,
    "retrieved_tokens": 320,
    "max_hits": 4,
    "relevance": 0.35,
    "native_recall": false,
    "needle_enabled": false,
    "needle_python": null,
    "needle_weights": null,
    "database": null,
    "debug": false
  },
  "kv_cache_type": null
}
```

- `/memory list` shows saved facts and their IDs. Use `/memory search QUERY` to inspect recall, `/memory update ID TEXT` to correct a fact, `/memory delete ID` to remove it from recall, or `/memory clear` to erase the stored transcript and facts. Deleting or replacing an individual fact leaves its original transcript on disk but excludes the superseded exchange from lookup. Clearing stored data does not erase external backups.
- `native_recall` enables one additional scoped search request by a tool-capable main model when an explicit recall question finds nothing. Older or incompatible models continue through deterministic retrieval.
- Debug output goes to the daemon log. It includes controller call counts, hit IDs and scores, lookup time, and context sizes.
- The build requires system SQLite with FTS5. The prompt builder uses the llama.cpp chat template and tokenizer endpoints when available, with a conservative byte budget otherwise. `kv_cache_type` can be `"f16"`, `"q8_0"`, or `"q4_0"` for a JARVIS-managed llama.cpp server. Configure an external server at its own launch. Quantised cache support depends on the backend and model. [llama.cpp server reference](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)

### Enable the optional Needle 3 CPU controller

```sh
uv venv ~/.local/share/jarvis/needle
uv pip install --python ~/.local/share/jarvis/needle/bin/python 'cactus-compute>=4,<5'
```

Set `memory.needle_enabled` to `true` and `memory.needle_python` to the absolute path to that Python executable. The official runtime downloads and caches its engine and weights on first use. Set `memory.needle_weights` to an absolute local Needle 3 `.cact` path if you want a particular archive. JARVIS keeps the worker warm, disables telemetry, and treats tool calls as proposals. Memory and web queries must be grounded in the user's request. Optional extraction runs on a bounded background queue. CPU worker startup, timeouts, and unsupported calls fall back without requiring a GPU model. [Needle 3 model card](https://huggingface.co/Cactus-Compute/needle3) · [Cactus Python API](https://cactuscompute.com/blog/needle-python-docs)

Run `cargo test --locked` and `cargo test --locked fts_benchmark -- --ignored --nocapture` for the retrieval benchmark.

### Measured performance

Compared with the previous JARVIS build (`f26681d`) using the same llama.cpp server, Qwen2.5-0.5B-Instruct Q4_0, four CPU threads, a 2,048-token context and zero GPU-offloaded layers. Both builds received the same 13-turn fixture. Prompt size and time to first streamed token are medians of the last seven turns. RSS was sampled after the fixture. The runs were sequential, so the RSS readings include any allocator state retained by the shared server.

| Measurement | Previous build | SQLite memory + Needle 3 |
| --- | ---: | ---: |
| Input tokens | 516 | 345 |
| Time to first token | 79.0 ms | 66.7 ms |
| Main server CPU time | 4.55 s | 4.29 s |
| JARVIS daemon CPU time | 0.01 s | 0.03 s |
| Main server RSS | 995.4 MiB | 1,049.3 MiB |
| JARVIS daemon RSS | 69.2 MiB | 71.5 MiB |
| Needle worker RSS | — | 95.4 MiB |
| Main server GPU allocation | 124 MiB | 124 MiB |
| Needle worker GPU allocation | — | No allocation observed |

The 401-turn SQLite fixture returned the expected passage first on 60 repeated lookups, with 0.53 ms median and 0.88 ms p95 lookup latency. A separate live turn recalled the configured editor from a previous conversation. These are fixture measurements. They do not measure general recall accuracy or performance with GPU-offloaded models.
