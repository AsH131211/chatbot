import json
from pathlib import Path

from google import genai
from core.config import GEMINI_API, MEM_MODEL

MEMORY_DIR = Path("memories")
MEMORY_FILE = MEMORY_DIR / "default.json"

_client = genai.Client(api_key=GEMINI_API)

_MIN_USER_WORDS = 10
_MIN_TURNS = 2


def load_memory() -> dict:
    MEMORY_DIR.mkdir(exist_ok=True)
    if not MEMORY_FILE.exists():
        return {"facts": []}
    with open(MEMORY_FILE) as f:
        return json.load(f)


def save_memory(memory: dict) -> None:
    MEMORY_DIR.mkdir(exist_ok=True)
    with open(MEMORY_FILE, "w") as f:
        json.dump(memory, f, indent=4)


def _is_trivial(conversation: list) -> bool:
    user_turns = [m for m in conversation if m.get("role") == "user"]
    if len(conversation) < _MIN_TURNS or not user_turns:
        return True
    return len(user_turns[-1].get("content", "").split()) < _MIN_USER_WORDS


def extract_memory(memory: dict, conversation: list) -> dict:
    if _is_trivial(conversation):
        return memory

    prompt = (
        "You are a memory extraction system.\n\n"
        f"Existing memory:\n\n{json.dumps(memory, indent=2)}\n\n"
        f"Recent conversation:\n\n{json.dumps(conversation, indent=2)}\n\n"
        "Update the memory using the conversation.\n\n"
        "Rules:\n"
        "- Keep only long-term useful facts.\n"
        "- Ignore greetings, temporary plans, assistant responses.\n"
        "- Merge duplicate facts.\n"
        "- Return ONLY valid JSON.\n\n"
        'Format:\n\n{"facts": ["Fact 1", "Fact 2"]}'
    )

    response = _client.models.generate_content(model=MEM_MODEL, contents=prompt)
    text = response.text.strip()

    if text.startswith("```"):
        text = text.split("```", 1)[1]
        if text.startswith("json"):
            text = text[4:]
        text = text.rsplit("```", 1)[0]

    return json.loads(text)