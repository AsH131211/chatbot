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
- **Agent** lets a model with tool-calling support propose a local tool action. Use a compatible llama.cpp model and Jinja chat template. Configure available tools in the browser.
- **Research** runs a SearXNG search, reads selected pages, and streams an answer with citations. Configure the endpoint under `web_search.searxng.base_url` and enable JSON responses in SearXNG under `search.formats`. The default endpoint is `http://127.0.0.1:8888`. Search queries go to the configured SearXNG instance.
- **MCP connections** accepts numeric loopback Streamable HTTP endpoints. Discover and enable the tools you want to make available to Agent. For clients that need a stdio server, `./jarvis.sh mcp` exposes the read-only `system_status` and `list_processes` tools.

### Workspace and approvals

The project launcher sets `JARVIS_WORKSPACE_ROOT` to the project directory by default. Set that variable before starting the daemon or specify `workspace_root` in Settings to use a different directory. Scoped file reads, edits, screenshot exports, terminal commands, and desktop changes require approval. Confirm from the UI or use `./jarvis.sh confirm ID`. Each approval applies to one action and expires after 90 seconds.

Terminal commands require Bubblewrap with unprivileged user namespaces on x86-64. The sandbox mounts the workspace read-only at `/workspace` and blocks network access. Confirmed file tools can make edits through their own workspace controls. Screen capture is disabled by default. Desktop actions depend on the graphical session and the utilities needed for the requested action.

## Configuration

Open **Settings** in the browser or edit `${XDG_CONFIG_HOME:-~/.config}/jarvis/config.json`. Set `JARVIS_CONFIG` to use another file. Use `target/release/jarvis config` to print effective settings and `./jarvis.sh reload` after a manual edit.

| Setting | Purpose |
| --- | --- |
| `main_server_port` | Use an existing loopback llama.cpp server on this port |
| `main_model` | Use an absolute GGUF path with a JARVIS-managed `llama-server`. Leave `main_server_port` unset for this mode |
| `command_model` | Use a separate GGUF for local command routing |
| `vision_model`, `vision_projector` | Set matching GGUF files for local screen description |
| `web_search.mode` | Choose `auto`, `always`, or `off` for automatic research |
| `web_search.searxng.podman_container` | Name an existing Podman container for session-managed search. Set to `null` to manage SearXNG yourself |

Set `JARVIS_MAIN_API_KEY` in the daemon environment if the llama.cpp server requires authentication. Restart the daemon after changing its environment or the SearXNG container startup settings.

### Optional local voice

The browser can dictate into the composer and speak replies using local models. The native capsule also supports wake-word activation. Extract the [Sherpa-ONNX streaming Zipformer 20M bundle](https://k2-fsa.github.io/sherpa/onnx/pretrained_models/online-transducer/zipformer-transducer-models.html) named `sherpa-onnx-streaming-zipformer-en-20M-2023-02-17` into the project root. Then run:

```sh
./scripts/setup-voice.sh
./jarvis.sh
```

The setup script installs the TEN runtime and Kokoro model. It requires `curl`, `unzip`, `uv`, shared-library Python, and the x86-64 TEN VAD runtime dependencies `libc++` and `libc++abi`. Pitch shifting uses FFmpeg with the Rubber Band filter. Use **Dictate** or **Speak replies** in the browser to enable the corresponding feature.

## Development

| Path | Contents |
| --- | --- |
| `src/` | Rust daemon, CLI, local tools, and browser API |
| `frontend/` | Browser HTML, CSS, and JavaScript embedded in the Rust binary |
| `native/` | GTK4 capsule and HTML extraction |
| `voice/ten/` | TEN voice graph and JARVIS voice extension |
| `scripts/` | Voice setup and smoke checks |
| `packaging/` | systemd user service and desktop launcher |

```sh
cargo fmt --check
cargo clippy --locked -- -D warnings
cargo test --locked
node --check frontend/app.js
```

After building in release mode, run `scripts/smoke-workspace.sh target/release/jarvis` to exercise workspace permissions. Run `scripts/smoke.sh target/release/jarvis /absolute/path/to/model.gguf` for inference and IPC checks. With the voice runtime installed, `python3 scripts/smoke-ten.py` checks the voice graph with prepared audio.

Frontend changes require rebuilding the binary and starting a fresh JARVIS browser server. The browser server exits when the daemon stops.

### Desktop installation

Install the binary with `cargo install --locked --path . --root ~/.local` and ensure `~/.local/bin` is on your session's PATH. Copy the [user service](packaging/jarvis.service) to `~/.config/systemd/user/` and the [desktop launcher](packaging/local.jarvis.Assistant.desktop) to `~/.local/share/applications/`. Start the daemon in your graphical session before using the desktop launcher. Desktop integrations need the session's Wayland environment and, for Hyprland actions, `HYPRLAND_INSTANCE_SIGNATURE`.
