from enum import Enum


class Provider(Enum):
    GEMINI = "gemini"
    REALTIME = "realtime"
    NEMOTRON = "nemotron"


def choose_provider(prompt: str) -> tuple[Provider, str]:
    prompt = prompt.strip()
    if prompt.startswith("/rt "):
        return Provider.REALTIME, prompt[4:].strip()
    if prompt.startswith("/nt "):
        return Provider.NEMOTRON, prompt[4:].strip()
    return Provider.GEMINI, prompt