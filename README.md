# 🤖 J.A.R.V.I.S.

> **A lightweight, professional, and modular terminal AI assistant built from scratch in Python — Just A Rather Very Intelligent System.**

Jarvis is a terminal-based AI assistant built in a clean, professional, and modular architecture. It manages conversation history, persistent memories, provider routing (using Gemini 3.5 Flash by default, with optional Nemotron-3-Ultra routing), and live web search context injection in real-time.

---

## ✨ Features

- 🖥️ **Stark Tech HUD TUI** — Premium full-screen terminal HUD with electric cyan/gold theme, line-framed panels, and rich markdown parsing.
- 💬 **Streaming Chat** — Responses stream live into the TUI viewport as they are generated.
- 🧠 **Persistent Memory** — Automatically extracts and stores facts about the user across sessions using Gemini.
- 💾 **Persistent Chat History** — Automatically saves and resumes conversation logs.
- 🌐 **Live Web Search** — Use `/rt <query>` to search the web via SearXNG, scrape page contents, and answer questions with real-time web context.
- 🔀 **Provider Routing** — Routes to **Gemini 3.5 Flash** (via native Google GenAI SDK) for blazing-fast responses (<150ms). Use `/nt <query>` to route queries to NVIDIA's **Nemotron-3-Ultra** on OpenRouter.
- 🎭 **JARVIS Personality** — Calm, dry, witty, British-accented tone that addresses you as *"sir"*.

---

## 📂 Project Structure

```text
jarvis/
├── core/                       # Core assistant logic package
│   ├── __init__.py
│   ├── assistant.py            # Assistant class managing memory and LLM calls
│   ├── config.py               # Central configurations (models, API keys, URLs)
│   ├── context.py              # Builds context (system prompts + memory + history)
│   ├── llm.py                  # Stream dispatcher and search injector
│   ├── memory.py               # Handles fact load, save, and extraction
│   ├── router.py               # Provider router (Gemini default, /rt search, /nt Nemotron)
│   ├── storage.py              # Conversation log load/save
│   └── providers/              # API and stream providers package
│       ├── __init__.py
│       ├── gemini.py           # Gemini 3.5 Flash provider
│       ├── nemotron.py         # OpenRouter Nemotron provider
│       └── realtime.py         # Web search provider
│
├── UI/                         # User Interface package
│   ├── __init__.py
│   └── tui.py                  # Full-screen prompt-toolkit TUI terminal application
│
├── utils/                      # Helper libraries
│   ├── __init__.py
│   └── fetch.py                # Web fetcher (trafilatura + BeautifulSoup scraping)
│
├── jarvis.sh                   # Main startup launcher script
├── README.md                   # Project documentation
├── requirements.txt            # Python dependencies
└── .gitignore                  # Git untracked files exclusions
```

---

## 🛠️ Installation

1. **Clone the repository**
   ```bash
   git clone git@github.com:AsH131211/jarvis.git
   cd jarvis
   ```

2. **Run the one-command launcher**
   ```bash
   ./jarvis.sh
   ```
   *Note: This script automatically handles virtual environment creation, pip dependency installation, and launches the TUI application.*

---

## 🔑 Environment Variables

Jarvis requires a Google Gemini API key for default chat and memory extraction:
```bash
export GEMINI_API="your_gemini_api_key"
```

To route queries to Nemotron-3-Ultra, export your OpenRouter key:
```bash
export OPENAPI_KEY="your_openrouter_api_key"
```

---

## ⌨️ TUI Commands & Keybindings

| Command / Key | Behaviour |
|---------------|-----------|
| `/rt <query>` | Realtime web search context injection |
| `/nt <query>` | Force query to route to Nemotron-3-Ultra |
| `/clear`      | Clear the terminal chat window |
| `/new`        | Fresh session (wipes screen and resets history) |
| `/help`       | Show available commands |
| `/exit`       | Exit Jarvis TUI |
| `Ctrl-D`      | Quit the application |
| `Ctrl-C`      | Cancel streaming response generation |
| `↑` / `↓`     | Navigate inputs history |

---

## 🌐 Web Search Setup (SearXNG)

Ensure a SearXNG instance is running locally. You can start one via Docker:
```bash
docker run -d -p 8888:8080 searxng/searxng
```

Configure `SEARXNG_URL` in [`core/config.py`](core/config.py):
```python
SEARXNG_URL = "http://127.0.0.1:8888"
```
