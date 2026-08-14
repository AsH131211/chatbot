from __future__ import annotations

import json
from typing import Generator

import requests
from requests.adapters import HTTPAdapter
from urllib3.util.retry import Retry

from core.config import OPENAPI_KEY, NEMOTRON_URL, NEMOTRON_MODEL, NEMOTRON_TEMPERATURE

_session = requests.Session()
_session.mount("https://", HTTPAdapter(
    max_retries=Retry(total=1, backoff_factor=0.2, status_forcelist=[502, 503, 504]),
    pool_connections=1,
    pool_maxsize=2,
))
_session.mount("http://", HTTPAdapter(
    max_retries=Retry(total=1, backoff_factor=0.2, status_forcelist=[502, 503, 504]),
    pool_connections=1,
    pool_maxsize=2,
))


def stream_nemotron(messages) -> Generator[str, None, None]:
    if not OPENAPI_KEY:
        raise ValueError("NVIDIA API Key is missing. Please set the OPENAPI_KEY environment variable.")

    url = NEMOTRON_URL.rstrip("/") + "/chat/completions"
    payload = {
        "model": NEMOTRON_MODEL,
        "messages": messages,
        "temperature": NEMOTRON_TEMPERATURE,
        "stream": True,
        "reasoning": {
            "effort": "none"
        }
    }

    headers = {
        "Authorization": f"Bearer {OPENAPI_KEY}",
        "Content-Type": "application/json",
        "Accept": "text/event-stream",
        "HTTP-Referer": "https://github.com/AsH131211/chatbot",
        "X-Title": "Jarvis Assistant",
    }

    try:
        with _session.post(url, json=payload, headers=headers, stream=True, timeout=(10, 120)) as resp:
            resp.raise_for_status()
            for raw in resp.iter_lines(chunk_size=1):
                line = raw.decode("utf-8", errors="replace") if isinstance(raw, bytes) else raw
                if not line.startswith("data:"):
                    continue
                data = line[5:].strip()
                if data == "[DONE]":
                    break
                try:
                    chunk = json.loads(data)
                except json.JSONDecodeError:
                    continue
                choices = chunk.get("choices")
                if not choices:
                    continue
                delta = choices[0].get("delta", {}).get("content")
                if delta:
                    yield delta
    except requests.ConnectionError:
        raise RuntimeError(f"Could not connect to API server at {NEMOTRON_URL}.")
    except requests.Timeout:
        raise RuntimeError("API request timed out.")
    except requests.HTTPError as e:
        raise RuntimeError(f"API HTTP error: {e.response.status_code} - {e.response.text}")
    except Exception as e:
        raise RuntimeError(f"API provider error: {e}")


def ask_nemotron(messages) -> str:
    return "".join(stream_nemotron(messages))
