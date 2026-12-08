#!/usr/bin/env python3
"""Exercise JARVIS's installed TEN graph without opening audio devices."""
import argparse
import base64
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading
import time
import wave

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--preview", type=Path, help="Save the synthesized sample as WAV")
options = parser.parse_args()
root = Path(__file__).resolve().parent.parent
app = root / "voice/ten"
packages = app / "ten_packages/system"
binding = packages / "ten_runtime_python"
runtime = root / "voice/.runtime"
model = root / "sherpa-onnx-streaming-zipformer-en-20M-2023-02-17"
environment = dict(
    os.environ,
    PYTHONPATH=os.pathsep.join(map(str, (runtime / "site", binding / "lib", binding / "interface"))),
    LD_LIBRARY_PATH=os.pathsep.join(map(str, (runtime / "lib", packages / "ten_runtime/lib"))),
    JARVIS_ZIPFORMER=str(model),
    JARVIS_KOKORO_MODEL=str(root / "voice/models/kokoro-multi-lang-v1_0"),
    JARVIS_KOKORO_VOICE="26",
    JARVIS_TEN_VAD=str(runtime / "lib/libten_vad.so"),
)

with subprocess.Popen(
    [sys.executable, "-u", "main.py"], cwd=app, env=environment,
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
) as worker:
    events = queue.Queue()

    def collect():
        for line in worker.stdout:
            events.put(json.loads(line))
        events.put(None)

    threading.Thread(target=collect, daemon=True).start()

    def receive():
        event = events.get(timeout=20)
        if event is None:
            raise RuntimeError("TEN graph stopped")
        return event

    def send(message):
        worker.stdin.write(json.dumps(message) + "\n")
        worker.stdin.flush()

    try:
        assert receive()["event"] == "ready"
        started = time.perf_counter()
        send({"type": "speak", "id": 1, "text": "Good evening. Jarvis here, ready when you are."})
        audio = receive()
        assert audio["event"] == "audio" and audio["id"] == 1
        elapsed = time.perf_counter() - started
        samples = base64.b64decode(audio["samples"])
        assert len(samples) > 4000 and audio["rate"] == 24000
        print(f"Kokoro George produced {len(samples) / 48000:.2f}s of audio in {elapsed*1000:.0f} ms")
        if options.preview:
            with wave.open(str(options.preview), "wb") as preview:
                preview.setparams((1, 2, audio["rate"], 0, "NONE", "not compressed"))
                preview.writeframes(samples)

        send({"type": "speak", "id": 2, "text": "This generation should be cancelled. " * 9})
        send({"type": "flush"})
        send({"type": "speak", "id": 3, "text": "New reply."})
        audio = receive()
        assert audio["event"] == "audio" and audio["id"] == 3, audio["id"]
        print("TEN discarded the interrupted reply and generated the next turn")

        with wave.open(str(model / "test_wavs/0.wav"), "rb") as wav:
            assert wav.getframerate() == 16000 and wav.getnchannels() == 1 and wav.getsampwidth() == 2
            while chunk := wav.readframes(256):
                send({"type": "pcm", "samples": base64.b64encode(chunk.ljust(512, b"\0")).decode()})
        for _ in range(35):
            send({"type": "pcm", "samples": base64.b64encode(bytes(512)).decode()})
        partial = False
        for _ in range(80):
            event = receive()
            if event["event"] == "partial":
                partial = True
            if event["event"] == "final" and "YELLOW LAMPS" in event["text"].upper():
                assert partial
                print(f"TEN streamed partial and final transcription: {event['text']}")
                break
        else:
            raise AssertionError("Expected a transcript from the downloaded model's sample")
    finally:
        worker.kill()
        worker.wait()
