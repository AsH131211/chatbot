import os
import queue
import threading

import sounddevice as sd
from pykokoro import KokoroPipeline, PipelineConfig, GenerationConfig

from .config import VOICE_ENABLED, VOICE_NAME, MODEL_QUALITY, LANGUAGE, SPEECH_SPEED

_pipeline: KokoroPipeline | None = None
_pipeline_lock = threading.Lock()
_STOP = object()

_speech_queue: queue.Queue = queue.Queue(maxsize=4)
_play_queue: queue.Queue = queue.Queue()
_synth_worker: threading.Thread | None = None
_play_worker: threading.Thread | None = None
_workers_lock = threading.Lock()

_ONNX_OPTS = {
    "num_threads": max(1, (os.cpu_count() or 4) // 2),
    "inter_op_num_threads": 2,
}


def _get_pipeline() -> KokoroPipeline:
    global _pipeline
    with _pipeline_lock:
        if _pipeline is None:
            _pipeline = KokoroPipeline(PipelineConfig(
                voice=VOICE_NAME,
                model_quality=MODEL_QUALITY,
                provider="cpu",
                provider_options=_ONNX_OPTS,
                generation=GenerationConfig(lang=LANGUAGE, speed=SPEECH_SPEED),
            ))
    return _pipeline


def _synth_loop() -> None:
    while True:
        item = _speech_queue.get()
        try:
            if item is _STOP:
                _play_queue.put(_STOP)
                return
            if item.strip():
                result = _get_pipeline().run(item)
                _play_queue.put((result.audio, result.sample_rate))
                result.release_audio()
        except Exception as e:
            print(f"[tts synth] {e}")
        finally:
            _speech_queue.task_done()


def _play_loop() -> None:
    while True:
        item = _play_queue.get()
        try:
            if item is _STOP:
                return
            audio, sr = item
            try:
                sd.play(audio, samplerate=sr)
                sd.wait()
            except Exception as e:
                print(f"[tts play] {e}")
        finally:
            _play_queue.task_done()


def _ensure_workers() -> None:
    global _synth_worker, _play_worker
    with _workers_lock:
        if _play_worker is None or not _play_worker.is_alive():
            _play_worker = threading.Thread(target=_play_loop, daemon=True, name="tts-play")
            _play_worker.start()
        if _synth_worker is None or not _synth_worker.is_alive():
            _synth_worker = threading.Thread(target=_synth_loop, daemon=True, name="tts-synth")
            _synth_worker.start()


def speak(text: str) -> None:
    if not VOICE_ENABLED or not text.strip():
        return
    _ensure_workers()
    try:
        _speech_queue.put(text.strip(), block=True, timeout=2)
    except queue.Full:
        pass


def cancel() -> None:
    for q in (_speech_queue, _play_queue):
        while True:
            try:
                q.get_nowait()
                q.task_done()
            except queue.Empty:
                break
    try:
        sd.stop()
    except Exception:
        pass


def wait() -> None:
    _speech_queue.join()
    _play_queue.join()


def preload() -> None:
    if not VOICE_ENABLED:
        return
    _ensure_workers()
    def _load() -> None:
        try:
            _get_pipeline().run("Hello.")
        except Exception as e:
            print(f"[tts preload] {e}")
    threading.Thread(target=_load, daemon=True, name="tts-preload").start()