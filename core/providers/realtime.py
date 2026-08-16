import json
import requests
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime

try:
    from zoneinfo import ZoneInfo
except ImportError:
    from backports.zoneinfo import ZoneInfo

from core.config import SEARXNG_URL
from utils.fetch import fetch_url

_IST = ZoneInfo("Asia/Kolkata")

import re

_TIME_PATTERNS = [
    re.compile(r"^(what('s| is)?\s+)?(the\s+)?(current\s+)?time(\s+now)?\??$", re.IGNORECASE),
    re.compile(r"^(what('s| is)?\s+)?(the\s+)?(current\s+)?date(\s+today)?\??$", re.IGNORECASE),
    re.compile(r"^(what('s| is)?\s+)?today('s)?\s+date\??$", re.IGNORECASE),
    re.compile(r"^what\s+day\s+is\s+it(\s+today)?\??$", re.IGNORECASE),
    re.compile(r"^time\s+now\??$", re.IGNORECASE),
]

_ENGINES = "google,google cse,duckduckgo,brave"


def _try_instant(query: str) -> str | None:
    q = query.strip()
    if any(pattern.search(q) for pattern in _TIME_PATTERNS):
        now = datetime.now(_IST)
        return f"Current date and time: {now.strftime('%I:%M %p IST, %A %d %B %Y')}"
    return None


def _fetch_result(r: dict) -> dict:
    url = r.get("url", "")
    snippet = r.get("content", "").strip()
    try:
        article = fetch_url(url) if url else None
    except Exception:
        article = None
    return {"title": r.get("title", ""), "url": url, "content": (article or snippet)[:2000]}


def ask_realtime(query: str, max_results: int = 3):
    try:
        instant = _try_instant(query)
        if instant:
            return [{"title": "Instant Answer", "url": "", "content": instant}]

        response = requests.get(
            f"{SEARXNG_URL}/search",
            params={"q": query, "format": "json", "engines": _ENGINES, "language": "en-IN"},
            timeout=10,
        )
        response.raise_for_status()
        data = response.json()

        results = []

        for answer in data.get("answers", []):
            text = (answer.get("answer") if isinstance(answer, dict) else str(answer)).strip()
            if text:
                results.append({"title": "Instant Answer", "url": "", "content": text})

        for box in data.get("infoboxes", []):
            parts = [p for p in [box.get("infobox"), box.get("content")] if p]
            parts += [f"{a['label']}: {a['value']}" for a in box.get("attributes", [])
                      if a.get("label") and a.get("value")]
            combined = "\n".join(parts).strip()
            if combined:
                results.append({"title": box.get("infobox", "Infobox"),
                                 "url": box.get("url", ""), "content": combined[:2000]})

        raw = data.get("results", [])[:max(0, max_results - len(results))]
        if raw:
            with ThreadPoolExecutor(max_workers=len(raw)) as pool:
                futures = {pool.submit(_fetch_result, r): r for r in raw}
                for future in as_completed(futures):
                    try:
                        item = future.result()
                        if item["content"]:
                            results.append(item)
                    except Exception:
                        pass

        return results

    except requests.RequestException as e:
        raise RuntimeError(f"SearXNG request failed: {e}")
    except Exception as e:
        raise RuntimeError(f"SearXNG search failed: {e}")