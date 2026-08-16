import json
from pathlib import Path

from google import genai
from google.genai import types
from core.config import GEMINI_API, MEM_MODEL, TEMPERATURE

MEMORY_DIR = Path("memories")
MEMORY_FILE = MEMORY_DIR / "default.json"

_client = None


def _get_client():
    global _client
    if _client is None:
        if not GEMINI_API:
            return None
        _client = genai.Client(api_key=GEMINI_API)
    return _client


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

    client = _get_client()
    if not client:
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

    config = types.GenerateContentConfig(
        temperature=TEMPERATURE,
        automatic_function_calling=types.AutomaticFunctionCallingConfig(disable=True),
    )
    response = client.models.generate_content(
        model=MEM_MODEL,
        contents=prompt,
        config=config,
    )
    text = response.text.strip()

    if text.startswith("```"):
        text = text.split("```", 1)[1]
        if text.startswith("json"):
            text = text[4:]
        text = text.rsplit("```", 1)[0]

    return json.loads(text)