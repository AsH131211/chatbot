import asyncio
import base64
from collections import deque
import ctypes
import json
import os
from pathlib import Path
import signal
import sys

import numpy as np
import sherpa_onnx
from ten_runtime import Addon, AsyncExtension, Data, register_addon_as_extension

FRAME = 256
RATE = 16000


async def send(env, name, value):
    message = Data.create(name)
    message.set_property_string("payload", json.dumps(value))
    await env.send_data(message)


class Desktop(AsyncExtension):
    async def on_start(self, env):
        self.output = os.fdopen(int(os.environ["JARVIS_VOICE_OUTPUT_FD"]), "w", buffering=1)
        self.write({"event": "ready"})
        self.reader = asyncio.create_task(self.read(env))

    def write(self, value):
        print(json.dumps(value, separators=(",", ":")), file=self.output, flush=True)

    async def read(self, env):
        while line := await asyncio.to_thread(sys.stdin.buffer.readline, 16384):
            try:
                request = json.loads(line)
                name = request.pop("type")
                if name in ("pcm", "speak", "flush"):
                    await send(env, name, request)
            except (ValueError, KeyError, AttributeError):
                self.write({"event": "error", "message": "Invalid voice frame"})
        os.kill(os.getpid(), signal.SIGTERM)

    async def on_data(self, env, message):
        if message.get_name() == "voice_event":
            payload, error = message.get_property_string("payload")
            if error is None:
                self.write(json.loads(payload))

    async def on_stop(self, env):
        self.reader.cancel()


class Vad:
    def __init__(self, path):
        self.library = ctypes.CDLL(path)
        self.handle = ctypes.c_void_p()
        self.library.ten_vad_create.argtypes = [
            ctypes.POINTER(ctypes.c_void_p), ctypes.c_size_t, ctypes.c_float
        ]
        self.library.ten_vad_destroy.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
        self.library.ten_vad_process.argtypes = [
            ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_float), ctypes.POINTER(ctypes.c_int),
        ]
        if self.library.ten_vad_create(ctypes.byref(self.handle), FRAME, 0.55) != 0:
            raise RuntimeError("TEN VAD initialization failed")

    def speech(self, raw):
        confidence = ctypes.c_float()
        flag = ctypes.c_int()
        if self.library.ten_vad_process(
            self.handle, raw, FRAME, ctypes.byref(confidence), ctypes.byref(flag)
        ) != 0:
            raise RuntimeError("TEN VAD frame failed")
        return bool(flag.value)

    def close(self):
        self.library.ten_vad_destroy(ctypes.byref(self.handle))


class Recognizer(AsyncExtension):
    async def on_init(self, env):
        model = Path(os.environ["JARVIS_ZIPFORMER"])
        self.recognizer = sherpa_onnx.OnlineRecognizer.from_transducer(
            tokens=str(model / "tokens.txt"),
            encoder=str(model / "encoder-epoch-99-avg-1.int8.onnx"),
            decoder=str(model / "decoder-epoch-99-avg-1.int8.onnx"),
            joiner=str(model / "joiner-epoch-99-avg-1.int8.onnx"),
            num_threads=2,
            provider="cpu",
        )
        self.vad = Vad(os.environ["JARVIS_TEN_VAD"])
        self.pre_roll = deque(maxlen=20)
        self.stream = None
        self.voiced = self.quiet = self.frames = 0
        self.partial = ""

    def accept(self, raw):
        samples = np.frombuffer(raw, dtype="<i2").astype(np.float32) / 32768
        self.stream.accept_waveform(RATE, samples)

    def decode(self):
        while self.recognizer.is_ready(self.stream):
            self.recognizer.decode_stream(self.stream)
        return self.recognizer.get_result(self.stream).strip()

    async def on_data(self, env, message):
        if message.get_name() != "pcm":
            return
        payload, error = message.get_property_string("payload")
        if error is not None:
            return
        raw = base64.b64decode(json.loads(payload)["samples"], validate=True)
        if len(raw) != FRAME * 2:
            return
        voiced = self.vad.speech(raw)
        if self.stream is None:
            self.pre_roll.append(raw)
            self.voiced = self.voiced + 1 if voiced else 0
            if self.voiced < 5:
                return
            self.stream = self.recognizer.create_stream()
            self.frames = self.quiet = 0
            self.partial = ""
            for frame in self.pre_roll:
                self.accept(frame)
            self.pre_roll.clear()
            await send(env, "voice_event", {"event": "speech_started"})
        else:
            self.accept(raw)

        self.frames += 1
        self.quiet = 0 if voiced else self.quiet + 1
        if self.quiet >= 29 or self.frames >= 1250:
            self.stream.accept_waveform(RATE, np.zeros(FRAME * 24, dtype=np.float32))
            self.stream.input_finished()
            final = self.decode()
            self.stream = None
            self.voiced = 0
            await send(env, "voice_event", {"event": "final", "text": final})
            return
        partial = self.decode()
        if partial and partial != self.partial:
            self.partial = partial
            await send(env, "voice_event", {"event": "partial", "text": partial})

    async def on_deinit(self, env):
        self.vad.close()


class Synthesizer(AsyncExtension):
    async def on_init(self, env):
        self.generation = 0
        self.lock = asyncio.Lock()
        directory = os.environ.get("JARVIS_KOKORO_MODEL")
        if directory:
            self.voice_id = int(os.environ["JARVIS_KOKORO_VOICE"])
            lexicon = "lexicon-gb-en.txt" if 20 <= self.voice_id <= 27 else "lexicon-us-en.txt"
            self.voice = await asyncio.to_thread(self.load_kokoro, Path(directory), lexicon)
            if not 0 <= self.voice_id < self.voice.num_speakers:
                raise ValueError("The Kokoro speaker ID is outside the model's voice range")
            self.generate = self.kokoro
        else:
            from piper_tts import PiperVoice

            self.voice = PiperVoice.load(os.environ["JARVIS_PIPER_MODEL"])
            self.generate = self.piper
        await asyncio.to_thread(self.generate, "Ready.", 1.0)

    @staticmethod
    def load_kokoro(directory, lexicon):
        config = sherpa_onnx.OfflineTtsKokoroModelConfig(
            model=str(directory / "model.onnx"),
            voices=str(directory / "voices.bin"),
            tokens=str(directory / "tokens.txt"),
            data_dir=str(directory / "espeak-ng-data"),
            lexicon=f"{directory / lexicon},{Path(__file__).with_name('jarvis-lexicon.txt')}",
        )
        return sherpa_onnx.OfflineTts(sherpa_onnx.OfflineTtsConfig(
            model=sherpa_onnx.OfflineTtsModelConfig(kokoro=config, num_threads=int(os.environ.get("JARVIS_KOKORO_THREADS", "6"))),
            max_num_sentences=1,
        ))

    def kokoro(self, text, speed):
        output = self.voice.generate(text, sid=self.voice_id, speed=speed)
        waveform = np.clip(np.asarray(output.samples, dtype=np.float32), -1.0, 1.0)
        return output.sample_rate, (waveform * 32767).astype("<i2").tobytes()

    def piper(self, text, _speed):
        pcm = b"".join(chunk.audio_int16_bytes for chunk in self.voice.synthesize(text))
        return self.voice.config.sample_rate, pcm

    async def on_data(self, env, message):
        if message.get_name() == "flush":
            self.generation += 1
            return
        if message.get_name() != "speak":
            return
        payload, error = message.get_property_string("payload")
        if error is not None:
            return
        request = json.loads(payload)
        generation = self.generation
        async with self.lock:
            if generation != self.generation:
                return
            try:
                speed = float(request.get("speed", 1.0))
                if not 0.75 <= speed <= 1.5:
                    raise ValueError("Kokoro speed must be between 0.75 and 1.5")
                rate, pcm = await asyncio.to_thread(self.generate, request["text"][:360], speed)
                if not pcm:
                    raise ValueError("The voice model returned no audio")
                audio = base64.b64encode(pcm).decode("ascii")
            except Exception as exc:
                await send(env, "voice_event", {"event": "synthesis_error", "id": request["id"], "message": str(exc)})
                return
        if generation == self.generation:
            await send(env, "voice_event", {"event": "audio", "id": request["id"], "rate": rate, "samples": audio})


@register_addon_as_extension("jarvis_voice")
class JarvisVoice(Addon):
    def on_create_instance(self, env, name, context):
        implementation = {"desktop": Desktop, "recognizer": Recognizer, "synthesizer": Synthesizer}[name]
        env.on_create_instance_done(implementation(name), context)
