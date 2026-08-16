import os
import logging
import warnings
from pathlib import Path




def _clean_key(val: str | None) -> str:
    if not val:
        return ""
    val = val.strip()
    # Strip any leading '=' from fish or shell export syntax mistakes
    if val.startswith("="):
        val = val[1:].strip()
    # Strip surrounding quotes if present
    if (val.startswith('"') and val.endswith('"')) or (val.startswith("'") and val.endswith("'")):
        val = val[1:-1].strip()
    return val


def _load_env() -> None:
    env_file = Path(__file__).resolve().parent.parent / ".env"
    if env_file.exists():
        try:
            with open(env_file, "r", encoding="utf-8") as f:
                for line in f:
                    line = line.strip()
                    if not line or line.startswith("#") or "=" not in line:
                        continue
                    k, v = line.split("=", 1)
                    k = k.strip()
                    v = _clean_key(v)
                    if k and (k not in os.environ or not os.environ[k].strip()):
                        os.environ[k] = v
        except Exception:
            pass


_load_env()

GEMINI_API = _clean_key(os.environ.get("GEMINI_API"))
OPENAPI_KEY = _clean_key(os.environ.get("OPENAPI_KEY"))

MEM_MODEL = "gemini-3.5-flash-lite"
TEMPERATURE = 0.4
MAX_TOKENS = 1024

NEMOTRON_URL = "https://openrouter.ai/api/v1"
NEMOTRON_MODEL = "nvidia/nemotron-3-ultra-550b-a55b"
NEMOTRON_TEMPERATURE = 0.6

SEARXNG_URL = "http://127.0.0.1:8888"


