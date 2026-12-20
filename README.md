# JARVIS

A native, text-only Linux desktop assistant. The same prompt handles questions, browser navigation, local research, files and desktop actions. The GTK4 window talks to a Rust daemon over a private Unix socket. It uses a local llama.cpp model for conversation, summaries and planning.

## Quick start

Build with Cargo, a C compiler, pkg-config, GTK4, gtk4-layer-shell, libxml2 and SQLite with FTS5. Start from a graphical session with `XDG_RUNTIME_DIR` set.

```sh
cargo build --release --locked
./jarvis.sh
```

Use an existing llama.cpp server on `127.0.0.1:8080` or set `main_model` in Settings. Direct actions such as opening an app, searching in your preferred browser and reading a page work without a model. To run an external model server, use `llama-server -m /absolute/path/to/model.gguf --host 127.0.0.1 --port 8080`.

On a compositor with layer-shell support the assistant floats at the lower right. Click the glowing orb to collapse or expand it. Enter submits a request. Escape stops ongoing work, dismisses a pending action, or collapses an idle panel. Ctrl+Q quits the window. The daemon stays available to the CLI. Use the gear for settings.

| Try typing | What happens |
| --- | --- |
| Open browser | Opens your preferred browser |
| Search for Rust programming language | Searches DuckDuckGo and reads the results |
| Open the first result and summarize it | Shows the resolved URL for approval and summarizes the rendered page |
| Open example.org then read this page | Navigates to the site, then reads the same tab again |
| List installed apps | Lists visible launchers with desktop IDs |
| Find apps calculator | Filters launcher names and IDs |
| Open Terminal | Launches the preferred terminal emulator |
| Run ls -la | Previews the literal command and returns its sandbox output |
| Open Downloads | Opens the standard Downloads folder in the default file manager |
| Open system settings | Launches Ryoku Hub when installed |
| Close Calculator | Requests a normal window close after approval |
| List open windows | Shows window titles, classes and workspaces |
| Copy to clipboard Project Alpha | Previews a clipboard replacement |
| Open Calculator then click 7 in Calculator | Launches the app and presses an accessible button |
| List controls in Calculator | Lists available button and field names |
| Fill Search in Editor with Salt and Pepper | Replaces the named field's contents |
| Set volume to 35% then mute | Proposes two system changes |
| Remind me to stretch in ten minutes | Uses the model to plan a local notification timer |
| Read file notes.pdf | Extracts text from a workspace document |
| What is on my screen? | Describes the foreground window if vision is configured |

Use `./jarvis.sh ask "Open browser"` for one command, `./jarvis.sh cli` for a terminal prompt, `./jarvis.sh settings` for the native settings window and `./jarvis.sh status` to check the daemon.

### Browser controls

JARVIS looks up your preferred browser for each request and names it in the approval prompt. With a native installation of Brave, Chromium, Chrome, Edge or Vivaldi, JARVIS controls a dedicated private tab through a local pipe. The browser profile lives under the private runtime directory. Your regular tabs, cookies and saved logins stay separate. Closing the dedicated window ends the session.

Other browsers and packaged wrappers open through their desktop launcher. In that case JARVIS fetches a separate public copy of the requested URL. “Read this page” fetches the last URL JARVIS opened. These browsers do not provide live tab text or numbered links, and JavaScript-only pages may be unreadable.

Use “Search for …” for DuckDuckGo or “Google …” for Google. Explicit browser searches send the query to that service. “Visit https://example.org/” navigates and returns visible text and numbered links. “Open result 2”, “read this page” and “summarize it” refer to the JARVIS tab. Some sites require manual interaction or block automation. Read the page again after it finishes loading. The assistant treats page text as untrusted evidence. It never uses page content as executable code.

Automatic web research for ordinary questions uses the configured SearXNG instance, independently of the browser. Enable JSON responses in SearXNG and configure `web_search.searxng.base_url` if it is outside the default loopback address on port 8888.

### Applications and terminal commands

On Ryoku, JARVIS looks up **Ryoku Settings → Default Apps** for the browser, terminal, file manager and text editor. It matches the preferred commands to installed desktop entries and follows the Ryoku shortcuts for Kitty and Neovim when those roles are unset and available. Otherwise JARVIS uses GIO file and web handlers and checks `xdg-terminals.list` for a terminal. Preferences are read at request time. Explicit names such as “Open Chromium” and “Open GNOME Terminal” still launch those apps.

Try “Open my terminal”, “Open my file manager”, “Open text editor”, “Open PDF reader”, “Open image viewer”, “Open video player” or “Open mail client”. Media and document roles follow your system’s file associations. “Open Downloads” opens that folder in the selected file manager.

“Minimize Calculator”, “Toggle maximize for Calculator” and “Close Calculator” work when the app exposes the corresponding AT-SPI window action. Close requests go through the app, so a save dialog may appear.

Use `terminal: pwd && ls -la` for a literal command or pipeline. The terminal instruction consumes the rest of the line, so put it last in a sequence. “Open Terminal and run pwd” launches a terminal and proposes a separate sandbox command. Output appears in JARVIS. Commands never type into an existing shell. For a task described in prose, try “Use the terminal to count Rust files in src”. Review the generated command before approving. Disable `run_terminal` in `agent_tools` to remove natural-language terminal access.

### Desktop integration

App lookup uses Python 3 with PyGObject and GIO. Launch uses `gtk-launch`. Named controls require AT-SPI 2 and an application that exposes its controls. JARVIS checks the exact target again after approval. It rejects missing or ambiguous controls and password widgets. Avoid entering secrets. System controls use `wpctl`, `brightnessctl`, `playerctl`, `bluetoothctl`, `nmcli` and Hyprland's `hyprctl`. Timers use `notify-send`, require the daemon to stay running and last up to 24 hours. PDF extraction requires `pdftotext`, DOCX extraction uses Python 3.

Screen access is off by default. Set `screen_capture` to true, `vision_model` and `vision_projector` to matching GGUF paths, and review `screen_exclusions`. “Watch my screen” streams the foreground window's screen region using `wf-recorder` on Hyprland. It samples a frame per second without audio, keeps only the latest changed frame for local vision inference and stops if focus or geometry changes. Overlays within the region can be visible. Captions can take several seconds. Press Escape or the square Stop button to stop. One-off descriptions use `grim`, and “read my screen” uses `tesseract` for OCR.

### Workspace and approvals

The project launcher sets `JARVIS_WORKSPACE_ROOT` to the project directory by default. Set that variable before starting the daemon or specify `workspace_root` in Settings to use a different directory. Scoped file reads, edits, screenshot exports, terminal commands, and desktop changes require approval. Confirm from the UI or use `./jarvis.sh confirm ID`. Each approval applies to one action and expires after 90 seconds. For up to 12 steps, separate actions with “then”. Review each proposal, especially model-generated actions. Dismiss or use `./jarvis.sh cancel` to discard the remaining steps. Completed actions are not undone.

Terminal commands require Bubblewrap with unprivileged user namespaces on x86-64. The sandbox mounts the workspace read-only at `/workspace` and blocks ordinary network connections. Approved, standalone `ip link show`, `ip address show`, and `ip route show` commands can query the host through routing netlink. Confirmed file tools can make edits through their own workspace controls. Screen capture is disabled by default. Desktop actions depend on the graphical session and the utilities needed for the requested action.

## Configuration

Open **Settings** with the gear or edit `${XDG_CONFIG_HOME:-~/.config}/jarvis/config.json`. Set `JARVIS_CONFIG` to use another file. Use `target/release/jarvis config` to print effective settings and `./jarvis.sh reload` after a manual edit.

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
| `src/` | Rust daemon, CLI, local tools and browser controller |
| `native/` | GTK4 floating window and HTML extraction |
| `scripts/` | Desktop integration and smoke checks |
| `packaging/` | systemd user service and desktop launcher |

```sh
cargo fmt --check
cargo clippy --locked -- -D warnings
cargo test --locked
/usr/bin/python3 -I scripts/test_desktop.py
cargo test --locked chromium_reads_rendered_content_and_links -- --ignored
```

After building in release mode, run `scripts/smoke-workspace.sh target/release/jarvis` to exercise workspace permissions. Run `scripts/smoke.sh target/release/jarvis /absolute/path/to/model.gguf` for inference and IPC checks.

### Desktop installation

Install the binary with `cargo install --locked --path . --root ~/.local` and ensure `~/.local/bin` is on your session's PATH. Copy the [user service](packaging/jarvis.service) to `~/.config/systemd/user/` and the [desktop launcher](packaging/local.jarvis.Assistant.desktop) to `~/.local/share/applications/`. Start the daemon in your graphical session before using the desktop launcher. Desktop integrations need the session's Wayland environment and, for Hyprland actions, `HYPRLAND_INSTANCE_SIGNATURE`.

## Local conversation memory

JARVIS stores completed user and assistant turns in SQLite, including timestamps, conversation IDs, and relevant tool evidence or cited web sources. The default database is `${XDG_STATE_HOME:-~/.local/state}/jarvis/memory.sqlite`. A custom `JARVIS_CONFIG` uses a sibling `*.memory.sqlite` for isolation. The database is private to the local user and is plaintext. Full transcripts can contain sensitive text you entered. Credential-like text is excluded from indexing and fact extraction by a best-effort filter.

`/forget` clears recent prompt context and starts a new scope. The native window and CLI attached to one daemon share the active conversation. Cross-conversation recall is off by default. Enable it if you want explicit recall and relevant personal questions to bring back material from older conversations or previous launches. The complete transcript stays on disk. JARVIS builds answers with a bounded recent window and a few SQLite FTS5 hits. A saved fact contains a user statement and source message ID. Assistant claims remain labelled as assistant text. Current web questions still use SearXNG. Previous web citations and supporting excerpts are stored for provenance, and live research still applies its own freshness and cache rules.

Set the following fields in **Settings**. Include only the fields you want to change.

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
