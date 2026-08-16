import threading
from typing import Generator

from core.context import build_context
from core.storage import load_chat, save_chat
from core.memory import load_memory, save_memory, extract_memory


class Assistant:
    def __init__(self):
        self.conversation = load_chat()
        self.memory = load_memory()
        self._commit_lock = threading.Lock()

    def stream(self, prompt: str) -> Generator[str, None, None]:
        self.conversation.append({"role": "user", "content": prompt})
        from core.llm import stream_chat
        full_reply = ""
        try:
            for token in stream_chat(build_context(self.memory, self.conversation)):
                full_reply += token
                yield token
            if full_reply.strip():
                self._commit_async(full_reply)
            else:
                if self.conversation and self.conversation[-1].get("role") == "user":
                    self.conversation.pop()
        except Exception:
            if self.conversation and self.conversation[-1].get("role") == "user":
                self.conversation.pop()
            raise

    def ask(self, prompt: str) -> str:
        return "".join(self.stream(prompt))

    def _commit_async(self, reply: str) -> None:
        threading.Thread(target=self._commit, args=(reply,), daemon=True).start()

    def _commit(self, reply: str) -> None:
        with self._commit_lock:
            self.conversation.append({"role": "assistant", "content": reply})
            save_chat(self.conversation)
            try:
                self.memory = extract_memory(self.memory, self.conversation)
                save_memory(self.memory)
            except Exception:
                pass
