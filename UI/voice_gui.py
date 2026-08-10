from __future__ import annotations

import math
import sys
import threading
import time
from pathlib import Path

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Gdk

import numpy as np
import sounddevice as sd

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from assistant import Assistant
from voice import speak, cancel as voice_cancel, preload as tts_preload, wait as voice_wait

# ── constants ──────────────────────────────────────────────────────────────────
SAMPLE_RATE     = 16_000          # Whisper expects 16 kHz
WAKE_CHUNK_S    = 1.5             # seconds of audio checked for wake word
WAKE_WORDS      = {"jarvis", "davis", "service"}  # common mishears
MAX_RECORD_S    = 15              # max seconds after wake word before auto-send
SILENCE_S       = 1.2            # seconds of silence to auto-end recording
SILENCE_THRESH  = 0.018          # RMS below this = silence
WIN_W, WIN_H    = 380, 180

# ── state enum ────────────────────────────────────────────────────────────────
class State:
    IDLE      = "idle"
    LISTENING = "listening"
    THINKING  = "thinking"
    SPEAKING  = "speaking"


# ── Whisper model (lazy-loaded) ────────────────────────────────────────────────
_whisper = None
_whisper_lock = threading.Lock()

def _get_whisper():
    global _whisper
    with _whisper_lock:
        if _whisper is None:
            from faster_whisper import WhisperModel
            _whisper = WhisperModel("base", device="cpu", compute_type="int8")
    return _whisper


def _transcribe(audio_np: np.ndarray) -> str:
    model = _get_whisper()
    segs, _ = model.transcribe(audio_np, language="en", beam_size=1, vad_filter=True)
    return " ".join(s.text for s in segs).strip()


# ── Cairo orb drawing ──────────────────────────────────────────────────────────
def _draw_orb(cr, cx, cy, r, state: str, t: float):
    """Draw the animated orb using Cairo."""
    cr.set_source_rgb(0.04, 0.04, 0.04)
    cr.paint()

    # Outer glow ring
    if state == State.IDLE:
        glow_r, glow_g, glow_b = 0.18, 0.28, 0.45
        glow_alpha = 0.4 + 0.1 * math.sin(t * 1.5)
        ring_w = 2.5
    elif state == State.LISTENING:
        glow_r, glow_g, glow_b = 0.18, 0.62, 1.0
        pulse = 0.55 + 0.45 * abs(math.sin(t * 4))
        glow_alpha = pulse
        ring_w = 3.5 + 2 * abs(math.sin(t * 4))
    elif state == State.THINKING:
        glow_r, glow_g, glow_b = 0.6, 0.6, 1.0
        glow_alpha = 0.5 + 0.5 * abs(math.sin(t * 6))
        ring_w = 3.0
    else:  # SPEAKING
        glow_r, glow_g, glow_b = 1.0, 0.55, 0.05
        glow_alpha = 0.55 + 0.45 * abs(math.sin(t * 5))
        ring_w = 3.5 + 1.5 * abs(math.sin(t * 5))

    # Outer diffuse glow
    import cairo
    pat = cairo.RadialGradient(cx, cy, r * 0.7, cx, cy, r * 1.5)
    pat.add_color_stop_rgba(0, glow_r, glow_g, glow_b, glow_alpha * 0.35)
    pat.add_color_stop_rgba(1, glow_r, glow_g, glow_b, 0)
    cr.set_source(pat)
    cr.arc(cx, cy, r * 1.5, 0, 2 * math.pi)
    cr.fill()

    # Ring
    cr.set_source_rgba(glow_r, glow_g, glow_b, glow_alpha)
    cr.set_line_width(ring_w)
    cr.arc(cx, cy, r, 0, 2 * math.pi)
    cr.stroke()

    # Inner sphere gradient
    sphere = cairo.RadialGradient(cx - r * 0.3, cy - r * 0.3, r * 0.05, cx, cy, r * 0.95)
    sphere.add_color_stop_rgb(0, 0.22, 0.25, 0.30)
    sphere.add_color_stop_rgb(1, 0.06, 0.06, 0.08)
    cr.set_source(sphere)
    cr.arc(cx, cy, r * 0.88, 0, 2 * math.pi)
    cr.fill()

    # Specular highlight
    cr.set_source_rgba(1, 1, 1, 0.12)
    cr.arc(cx - r * 0.28, cy - r * 0.32, r * 0.22, 0, 2 * math.pi)
    cr.fill()


# ── Main window ───────────────────────────────────────────────────────────────
class VoiceWindow(Gtk.Window):
    def __init__(self, assistant: Assistant):
        super().__init__(title="Jarvis")
        self._assistant = assistant
        self._state = State.IDLE
        self._status = 'Say "Jarvis" to activate'
        self._t = 0.0
        self._audio_buf: list[np.ndarray] = []
        self._waveform: np.ndarray = np.zeros(60)
        self._lock = threading.Lock()
        self._stream_thread: threading.Thread | None = None
        self._stop_evt = threading.Event()

        self._setup_window()
        self._setup_widgets()
        self._start_mic()

        threading.Thread(target=_get_whisper, daemon=True, name="whisper-preload").start()
        tts_preload()

        GLib.timeout_add(33, self._tick)
        GLib.timeout_add(80, self._update_waveform)

    # ── window setup ──────────────────────────────────────────────────────────
    def _setup_window(self):
        self.set_default_size(WIN_W, WIN_H)
        self.set_resizable(False)
        self.set_keep_above(True)
        self.set_decorated(False)
        self.set_app_paintable(True)

        screen = self.get_screen()
        visual = screen.get_rgba_visual()
        if visual:
            self.set_visual(visual)

        display = Gdk.Display.get_default()
        monitor = display.get_primary_monitor() or display.get_monitor(0)
        geom = monitor.get_geometry()
        self.move(geom.x + geom.width - WIN_W - 20, geom.y + geom.height - WIN_H - 60)

        self.connect("draw", self._on_draw_bg)
        self.connect("destroy", self._on_close)

    def _setup_widgets(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self.add(box)

        # Close button row
        top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL)
        top.set_margin_top(8)
        top.set_margin_end(8)
        close_btn = Gtk.Button(label="×")
        close_btn.get_style_context().add_class("close-btn")
        close_btn.set_relief(Gtk.ReliefStyle.NONE)
        close_btn.connect("clicked", lambda *_: self.destroy())
        top.pack_end(close_btn, False, False, 0)
        box.pack_start(top, False, False, 0)

        # Orb canvas
        self._canvas = Gtk.DrawingArea()
        self._canvas.set_size_request(WIN_W, WIN_H - 70)
        self._canvas.connect("draw", self._on_draw_orb)
        box.pack_start(self._canvas, True, True, 0)

        # Status label
        self._lbl = Gtk.Label(label=self._status)
        self._lbl.get_style_context().add_class("status-lbl")
        self._lbl.set_margin_bottom(4)
        box.pack_start(self._lbl, False, False, 0)

        # Waveform canvas
        self._wave_canvas = Gtk.DrawingArea()
        self._wave_canvas.set_size_request(WIN_W, 28)
        self._wave_canvas.connect("draw", self._on_draw_wave)
        box.pack_start(self._wave_canvas, False, False, 0)

        # CSS
        css = b"""
        * { background-color: transparent; color: #c8c8c8; }
        .close-btn { color: #555; font-size: 16px; padding: 0 4px; border: none; }
        .close-btn:hover { color: #aaa; }
        .status-lbl { font-family: 'Inter', 'Segoe UI', sans-serif; font-size: 12px; color: #888; }
        """
        provider = Gtk.CssProvider()
        provider.load_from_data(css)
        Gtk.StyleContext.add_provider_for_screen(
            Gdk.Screen.get_default(),
            provider,
            Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
        )

    # ── drawing ───────────────────────────────────────────────────────────────
    def _on_draw_bg(self, widget, cr):
        cr.set_source_rgba(0.04, 0.04, 0.04, 0.92)
        r = 14
        w, h = WIN_W, WIN_H
        cr.move_to(r, 0)
        cr.line_to(w - r, 0)
        cr.arc(w - r, r, r, -math.pi / 2, 0)
        cr.line_to(w, h - r)
        cr.arc(w - r, h - r, r, 0, math.pi / 2)
        cr.line_to(r, h)
        cr.arc(r, h - r, r, math.pi / 2, math.pi)
        cr.line_to(0, r)
        cr.arc(r, r, r, math.pi, 3 * math.pi / 2)
        cr.close_path()
        cr.fill()
        return False

    def _on_draw_orb(self, widget, cr):
        alloc = widget.get_allocation()
        cx, cy = alloc.width / 2, alloc.height / 2
        r = min(alloc.width, alloc.height) * 0.30
        _draw_orb(cr, cx, cy, r, self._state, self._t)
        return True

    def _on_draw_wave(self, widget, cr):
        alloc = widget.get_allocation()
        w, h = alloc.width, alloc.height
        n = len(self._waveform)

        cr.set_source_rgba(0.04, 0.04, 0.04, 0)
        cr.paint()

        if self._state == State.LISTENING:
            cr.set_source_rgba(0.18, 0.62, 1.0, 0.7)
        elif self._state == State.SPEAKING:
            cr.set_source_rgba(1.0, 0.55, 0.05, 0.7)
        else:
            cr.set_source_rgba(0.3, 0.35, 0.45, 0.4)

        bar_w = (w - 20) / n
        for i, val in enumerate(self._waveform):
            bh = max(2, val * (h - 8) * 6)
            x = 10 + i * bar_w
            y = (h - bh) / 2
            cr.rectangle(x, y, max(1.5, bar_w - 1), bh)
        cr.fill()
        return True

    # ── animation tick ────────────────────────────────────────────────────────
    def _tick(self):
        self._t += 0.033
        self._canvas.queue_draw()
        return True

    def _update_waveform(self):
        with self._lock:
            buf = list(self._audio_buf)
        if buf:
            chunk = np.concatenate(buf) if len(buf) > 1 else buf[0]
            n = 60
            step = max(1, len(chunk) // n)
            wave = np.array([np.abs(chunk[i*step:(i+1)*step]).mean() for i in range(n)])
            mx = wave.max()
            self._waveform = wave / mx if mx > 1e-6 else wave
        else:
            self._waveform = np.zeros(60)
        self._wave_canvas.queue_draw()
        return True

    # ── state helpers ─────────────────────────────────────────────────────────
    def _set_state(self, state: str, status: str):
        self._state = state
        self._status = status
        GLib.idle_add(self._lbl.set_text, status)

    # ── microphone pipeline ───────────────────────────────────────────────────
    def _start_mic(self):
        t = threading.Thread(target=self._mic_loop, daemon=True, name="voice-mic")
        t.start()

    def _mic_loop(self):
        wake_buf: list[np.ndarray] = []

        def wake_callback(indata, frames, time_info, status):
            wake_buf.append(indata[:, 0].copy())

        while not self._stop_evt.is_set():
            # ── Wake word phase ───────────────────────────────────────────────
            wake_buf.clear()
            with sd.InputStream(samplerate=SAMPLE_RATE, channels=1,
                                 dtype="float32", blocksize=1024,
                                 callback=wake_callback):
                time.sleep(WAKE_CHUNK_S)

            if self._stop_evt.is_set():
                break

            chunk = np.concatenate(wake_buf)
            text = _transcribe(chunk).lower()

            if not any(w in text for w in WAKE_WORDS):
                with self._lock:
                    self._audio_buf = [chunk[-SAMPLE_RATE:]]
                continue

            # ── Recording phase ───────────────────────────────────────────────
            self._set_state(State.LISTENING, "Listening…")
            record_buf: list[np.ndarray] = []
            silence_chunks = 0
            chunks_recorded = 0
            CHUNK_S = 0.3
            CHUNK_FRAMES = int(SAMPLE_RATE * CHUNK_S)

            def rec_callback(indata, frames, time_info, status):
                nonlocal silence_chunks, chunks_recorded
                chunk = indata[:, 0].copy()
                record_buf.append(chunk)
                with self._lock:
                    self._audio_buf = record_buf[-10:]
                rms = float(np.sqrt(np.mean(chunk ** 2)))
                if rms < SILENCE_THRESH:
                    silence_chunks += 1
                else:
                    silence_chunks = 0
                chunks_recorded += 1

            with sd.InputStream(samplerate=SAMPLE_RATE, channels=1,
                                 dtype="float32", blocksize=CHUNK_FRAMES,
                                 callback=rec_callback):
                while not self._stop_evt.is_set():
                    time.sleep(0.05)
                    total_s = chunks_recorded * CHUNK_S
                    silent_s = silence_chunks * CHUNK_S
                    if silent_s >= SILENCE_S and total_s >= 0.5:
                        break
                    if total_s >= MAX_RECORD_S:
                        break

            if self._stop_evt.is_set():
                break

            full_audio = np.concatenate(record_buf)
            self._set_state(State.THINKING, "Processing…")
            with self._lock:
                self._audio_buf = []

            threading.Thread(target=self._respond, args=(full_audio,),
                              daemon=True, name="voice-respond").start()

    def _respond(self, audio: np.ndarray):
        try:
            prompt = _transcribe(audio)
            if not prompt.strip():
                self._set_state(State.IDLE, 'Say "Jarvis" to activate')
                return

            self._set_state(State.THINKING, f"“{prompt}”")

            import re
            _SENT = re.compile(r"(?<=[^\d])([.!?;:])\s+|([!?])\s*$")
            chunk = ""
            speaking_started = False
            for tok in self._assistant.stream(prompt):
                chunk += tok
                if not speaking_started:
                    self._set_state(State.SPEAKING, "Speaking…")
                    speaking_started = True
                if _SENT.search(chunk) or len(chunk) >= 180:
                    if chunk.strip():
                        speak(chunk.strip())
                    chunk = ""
            if chunk.strip():
                speak(chunk.strip())

            voice_wait()

        except Exception as e:
            print(f"[voice gui] {e}")
        finally:
            self._set_state(State.IDLE, 'Say "Jarvis" to activate')

    # ── cleanup ───────────────────────────────────────────────────────────────
    def _on_close(self, *_):
        self._stop_evt.set()
        voice_cancel()
        Gtk.main_quit()


# ── entry point ───────────────────────────────────────────────────────────────
def main():
    assistant = Assistant()
    win = VoiceWindow(assistant)
    win.show_all()
    Gtk.main()


if __name__ == "__main__":
    main()
