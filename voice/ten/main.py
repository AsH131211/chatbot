import os
import signal
import sysconfig
import threading

# Keep framework logging off the Rust process's protocol pipe.
os.environ["JARVIS_VOICE_OUTPUT_FD"] = str(os.dup(1))
os.dup2(2, 1)
os.environ.setdefault("TEN_PYTHON_THREAD_MODE", "multi_thread")
os.environ.setdefault("TEN_PYTHON_LIB_PATH", os.path.join(
    sysconfig.get_config_var("LIBDIR"), sysconfig.get_config_var("LDLIBRARY")
))

import onnxruntime
from ten_runtime import App

onnxruntime.disable_telemetry_events()

stopped = threading.Event()


class VoiceApp(App):
    def on_deinit(self, env):
        env.on_deinit_done()
        stopped.set()


app = VoiceApp()
signal.signal(signal.SIGTERM, lambda *_: app.close())
app.run(True)
stopped.wait()
