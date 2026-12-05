# JARVIS

JARVIS is a local desktop assistant for Wayland. It runs a Rust daemon for inference, permissions, tools and session memory, with a native GTK4 layer-shell capsule and a separate settings window. The CLI and capsule use the same private Unix socket and conversation. The application is independent of Quickshell.

## Build and run on CachyOS

Build dependencies are Rust, a C compiler, pkg-config, GTK4, gtk4-layer-shell and libxml2. Use a recent llama.cpp `llama-server` build for the local model. The optional features below specify their runtime dependencies.

```sh
cargo build --release --locked
target/release/jarvis settings
```

With no model path configured, JARVIS uses a running llama.cpp server at `127.0.0.1:8080`. Set `main_server_port` to select another local port, and set `JARVIS_MAIN_API_KEY` in the daemon environment if required. For a server managed by JARVIS, leave `main_server_port` unset and set `main_model` to an absolute GGUF path. On the development machine, the existing Meta Llama 3.1 8B Instruct Q4_K_M model ran with `gpu_layers: 0`, `threads: 6` and `context_tokens: 2048`.

```sh
target/release/jarvis serve
```

Use `./jarvis.sh` to start or reuse the daemon, open the capsule, and get a CLI prompt in the current terminal. Use `./jarvis.sh gui` for the capsule alone, `./jarvis.sh cli` for the terminal prompt, or `./jarvis.sh ask 'show system stats'` for a single request. Both interfaces share the same session. The launcher writes daemon and background capsule logs to `${XDG_STATE_HOME:-~/.local/state}/jarvis/`.

You can also run the binary directly to open the capsule or submit a request.

```sh
target/release/jarvis ui
target/release/jarvis ask 'Give me a short description of how memory works.'
target/release/jarvis tool '{"action":"system"}'
```

Enter sends a request, Escape hides the capsule, Ctrl+Q or **Quit JARVIS** in Settings closes the GUI, and the square button interrupts the current capsule request or playback. The GUI closes when its connected daemon exits. `jarvis ui` reactivates the running capsule. In **Ryoku Hub → Keybinds**, bind your chosen shortcut to `jarvis ui` using the installed binary path if needed. There is no shortcut registered by default.

`jarvis config` prints effective settings. The settings file is `${XDG_CONFIG_HOME:-~/.config}/jarvis/config.json`. Set `JARVIS_CONFIG` to override it. The settings window validates JSON and applies updates to the running daemon. The CLI can reload changes with `jarvis reload`.

For installation under `~/.local/bin`, use `cargo install --locked --path . --root ~/.local`. The [user service](packaging/jarvis.service) and [desktop entry](packaging/local.jarvis.Assistant.desktop) can be installed in `~/.config/systemd/user/` and `~/.local/share/applications/` respectively. The daemon needs the graphical session's `WAYLAND_DISPLAY` and `HYPRLAND_INSTANCE_SIGNATURE` for desktop actions. Launching `jarvis serve` from a terminal in the session inherits them.

## Models and resource limits

- **Main model.** Use an instruct GGUF with an embedded chat template. `gpu_layers` controls llama.cpp offload. On the RTX 3050 4 GB, start with a smaller 2–4B Q4 model or partial offload and verify headroom with `llama-server --list-devices` and `nvidia-smi`. Use a CUDA-enabled build to enable GPU acceleration.
- **Command model.** Set `command_model` to a small instruct GGUF for CPU-only structured routing. Qwen2.5 0.5B Instruct Q4_0 is a candidate that uses the same llama.cpp process contract. Cactus Needle is substantially smaller and has a dedicated structured-output runtime. The current Needle 3 distribution uses its own engine and `.cact` weights. JARVIS uses one inference backend for both GGUF roles. [Qwen GGUF releases](https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/tree/main) · [Cactus runtime documentation](https://github.com/cactus-compute/cactus/blob/main/llms.txt)
- **Vision.** Set `vision_model` and `vision_projector` to matching local GGUF files. A small llama.cpp-supported multimodal model such as SmolVLM 256M is a candidate for basic description. Vision starts on demand on CPU and releases the model when the request ends. [llama.cpp multimodal support](https://github.com/ggml-org/llama.cpp/blob/master/docs/multimodal.md)
- Main and command servers start lazily, share no GPU allocations, and use llama.cpp’s idle sleep after five minutes. The router falls back to conversation for unrecognised output and uses a bounded tool set. Session history is held in memory. `jarvis forget` clears history, drops the model processes and discards cached OCR.

## Local voice

Enable `voice` in Settings or click the microphone to enable it for the session. Set `ten_vad_library` to the native TEN VAD library and `whisper_model` to an English whisper.cpp model such as `ggml-base.en.bin`. The runtime needs `pw-cat`, `whisper-cli`, `paplay`, and the shared libraries used by the chosen TEN VAD build. The x86-64 TEN release tested here links libc++ and libc++abi.

Set `piper_model` to the path of a local Piper voice, with its companion JSON file beside it. JARVIS suggests the British male `en_GB-alan-medium` voice. It uses eSpeak NG when a Piper model is absent. [Piper voice catalogue](https://huggingface.co/rhasspy/piper-voices/blob/main/voices.json)

The wake phrase is detected from locally transcribed VAD segments. Say **JARVIS** followed by the request, or say the phrase and then speak the request after the capsule opens. Follow-ups stay active for 20 seconds after each recognised utterance. Captions appear when Whisper finishes a segment. Responses stream as text and the voice uses sentence-sized chunks.

For speaker playback with voice interruption, provide `capture_device` and `playback_device` for a matched PipeWire WebRTC echo-cancel source and sink. The capture source can include upstream noise suppression. With the default devices, JARVIS suppresses microphone interpretation during its own speech. Capture and playback stay local. [PipeWire echo cancellation](https://docs.pipewire.org/page_module_echo_cancel.html) · [TEN VAD](https://github.com/TEN-framework/ten-vad) · [whisper.cpp](https://github.com/ggml-org/whisper.cpp)

## Tools and permissions

Exact read-only requests such as “show system resource usage”, “list displays”, and “what is the current volume?” run locally without loading or calling a model. Other typed or spoken prompts can use the command model for supported simple operations. Every tool is also available through `jarvis tool '<JSON>'` and through `/tool <JSON>` in the capsule.

| Tool | Example payload |
| --- | --- |
| Desktop state | `{"action":"windows"}`, `{"action":"active_window"}`, `{"action":"workspaces"}`, `{"action":"displays"}` |
| System state | `{"action":"system"}`, `{"action":"processes"}`, `{"action":"volume"}`, `{"action":"wifi"}`, `{"action":"bluetooth"}`, `{"action":"media"}` |
| Desktop controls | `{"action":"open","desktop_id":"org.gnome.Nautilus.desktop"}`, `{"action":"switch","workspace":2}`, `{"action":"set_volume","percent":30}` |
| Connectivity and power | `{"action":"wifi_radio","enabled":true}`, `{"action":"bluetooth_power","enabled":true}`, `{"action":"power","operation":"suspend"}` |
| Media and clipboard | `{"action":"playback","operation":"pause"}`, `{"action":"clipboard"}`, `{"action":"copy","text":"Draft"}` |
| Process execution | `{"action":"execute","program":"pacman","args":["-Q","gtk4"]}` |
| Files | `{"action":"find","directory":"/home/me","pattern":"*.md"}`, `{"action":"read","path":"/tmp/notes.txt"}`, `{"action":"create","path":"/tmp/notes.txt","content":"Draft"}`, `{"action":"edit","path":"/tmp/notes.txt","old":"Draft","new":"Final"}` |
| Notifications and timers | `{"action":"notify","title":"JARVIS","message":"Build complete"}`, `{"action":"timer","seconds":300,"label":"Check the build"}` |
| Screen | `{"action":"screen"}`, `{"action":"screenshot","path":"/tmp/window.png"}`, `{"action":"describe_screen","question":"What is shown?"}` |
| Web | `{"action":"search","query":"llama.cpp documentation"}`, `{"action":"extract","url":"https://example.com/"}`, `{"action":"research","query":"What changed in GTK 4.24?"}` |
| GitHub and YouTube | `{"action":"github","repository":"ggml-org/llama.cpp"}`, `{"action":"youtube","id":"dQw4w9WgXcQ"}` |

System mutations, process execution, file access, clipboard access, capture and network requests require a one-use approval bound to the displayed action. Approvals expire after 90 seconds. Use the capsule buttons, `jarvis confirm ID`, or `jarvis cancel`. The daemon runs with the current user's privileges. Package management and process signals can be issued as explicit commands through the approval flow. The process tool runs an argument vector, with a bounded output size and deadline.

Screen capture is off until `screen_capture` is enabled. Capture is cropped to the active window's visible screen region. `screen_exclusions` blocks matching application classes and overlapping excluded windows on the same workspace. Set `screen_poll_seconds` between 5 and 300 to enable background OCR with change detection. The daemon keeps its latest OCR result in RAM. Explicit screen requests recheck the active application and frame before displaying the result or using a local vision model. A requested screenshot can save a private PNG to a new file. The cropped image can include compositor overlays.

`system_notifications` enables suggestions when system RAM or root filesystem space runs low. Timers and reminders are session-scoped. Notifications use `notify-send`. Other tools use `hyprctl`, `gtk-launch`, `wpctl`, `nmcli`, `bluetoothctl`, `playerctl`, `wl-copy`, `wl-paste`, `fd`, `grim`, `tesseract` and `yt-dlp` as required by the selected operation.

Set `search_url` to a SearXNG search endpoint that supports JSON to enable search and research. Search sends the approved query to that endpoint. Research passes the returned excerpts to the local model, asks for numbered citations, and includes the source URLs. Page extraction reads the HTML returned by the supplied URL. GitHub looks up public repository metadata, and YouTube retrieves video metadata via yt-dlp. [SearXNG search API](https://docs.searxng.org/dev/search_api.html)

## Verification

```sh
cargo fmt --check
cargo clippy --locked -- -D warnings
scripts/smoke.sh target/release/jarvis /absolute/path/to/model.gguf
scripts/smoke.sh target/release/jarvis /absolute/path/to/model.gguf /absolute/path/to/router.gguf
```

The smoke script uses a fresh IPC directory, edits a disposable file through confirmation, checks that a confirmation is single-use, and times real inference and a follow-up. With a command model it also checks read-only routing and whether a volume change produces a confirmation request. `jarvis check-vad LIB INPUT.pcm` measures native TEN inference on 16 kHz mono signed 16-bit PCM.

On CachyOS with the Ryzen 7 7435HS, the 8B Q4_K_M model and six CPU threads returned a cold reply in 6.06 s and a warm follow-up in 1.89 s on short prompts, at approximately 6 generated tokens/s. Hyprland confirmed the native layer surface and separate settings window. The CUDA-enabled build reported no available CUDA device. The small Qwen weights download timed out, so the structured-routing smoke test used the available 8B GGUF in both roles. The two-server test returned a system card, gated a proposed volume change and routed a reasoning prompt to the main model. TEN VAD processed 182 frames of synthesised speech in 15.09 ms and detected zero speech frames in 100 silent frames. Page extraction was verified over local HTTP and repository lookup against GitHub's public API.

CUDA inference, the small-model benchmark, microphone-to-reply playback, the local vision model and a live SearXNG instance still need end-to-end verification. The voice pipeline embeds TEN VAD and uses Rust orchestration with isolated local engines. Wake detection uses ASR, so detection happens at segment boundaries rather than through a dedicated keyword model.

With the existing Qwen server on port 8080, five warm runs of “show system resource usage” had a median completion time of 44 ms through the local tool, down from 1.70 s through the prior model route. A short arithmetic reply remained about 130 ms end to end. The measurements include CLI startup and IPC.
