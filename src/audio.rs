use crate::{Result, config::Config, ui};
use std::io::Read;
use std::{
    collections::VecDeque,
    ffi::{CString, c_void},
    os::unix::ffi::OsStrExt,
    path::Path,
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::{io::AsyncReadExt, process::Command, sync::oneshot};

const HOP: usize = 256;
static SPEAKING: AtomicBool = AtomicBool::new(false);
static CAPTURE: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);
type Process = unsafe extern "C" fn(*mut c_void, *const i16, usize, *mut f32, *mut i32) -> i32;
type Destroy = unsafe extern "C" fn(*mut *mut c_void) -> i32;

struct Library(*mut c_void);

impl Library {
    fn open(path: &Path) -> Result<Self> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if library.is_null() {
            let error = unsafe { libc::dlerror() };
            let detail = if error.is_null() {
                String::new()
            } else {
                unsafe { std::ffi::CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned()
            };
            return Err(format!("Could not load TEN VAD: {detail}").into());
        }
        Ok(Self(library))
    }

    fn symbol(&self, name: &std::ffi::CStr) -> Result<*mut c_void> {
        let symbol = unsafe { libc::dlsym(self.0, name.as_ptr()) };
        if symbol.is_null() {
            return Err(format!("Missing TEN VAD symbol {name:?}").into());
        }
        Ok(symbol)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}

struct Vad {
    handle: *mut c_void,
    process: Process,
    destroy: Destroy,
    _library: Library,
}

impl Vad {
    fn new(path: &Path) -> Result<Self> {
        type Create = unsafe extern "C" fn(*mut *mut c_void, usize, f32) -> i32;
        let library = Library::open(path)?;
        // These signatures match the TEN VAD C header. The loaded library outlives the handle.
        let create: Create = unsafe { std::mem::transmute(library.symbol(c"ten_vad_create")?) };
        let process: Process = unsafe { std::mem::transmute(library.symbol(c"ten_vad_process")?) };
        let destroy: Destroy = unsafe { std::mem::transmute(library.symbol(c"ten_vad_destroy")?) };
        let mut handle = std::ptr::null_mut();
        if unsafe { create(&mut handle, HOP, 0.55) } != 0 || handle.is_null() {
            return Err("TEN VAD initialisation failed".into());
        }
        Ok(Self {
            handle,
            process,
            destroy,
            _library: library,
        })
    }

    fn speech(&self, frame: &[i16; HOP]) -> Result<bool> {
        let (mut probability, mut flag) = (0.0, 0);
        if unsafe {
            (self.process)(
                self.handle,
                frame.as_ptr(),
                HOP,
                &mut probability,
                &mut flag,
            )
        } != 0
        {
            return Err("TEN VAD could not process microphone audio".into());
        }
        Ok(flag != 0)
    }
}

impl Drop for Vad {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(&mut self.handle);
        }
    }
}

pub fn stop() -> bool {
    let Ok(mut capture) = CAPTURE.lock() else {
        return false;
    };
    let was_running = capture.take().is_some_and(|cancel| cancel.send(()).is_ok());
    ui::post(12, "off", 0);
    ui::post(8, "0", 0);
    was_running
}

pub fn start(config: Config, runtime: tokio::runtime::Handle) {
    stop();
    if !config.voice {
        return;
    }
    let (cancel, stop) = oneshot::channel();
    if let Ok(mut capture) = CAPTURE.lock() {
        *capture = Some(cancel);
    }
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(Into::into)
            .and_then(|local| local.block_on(listen(config, runtime, stop)));
        if let Err(error) = result {
            ui::post(12, "off", 0);
            ui::post(10, format!("Voice: {error}"), 0);
        }
    });
}

async fn listen(
    config: Config,
    runtime: tokio::runtime::Handle,
    mut stop: oneshot::Receiver<()>,
) -> Result<()> {
    let vad = Vad::new(
        config
            .ten_vad_library
            .as_deref()
            .ok_or("Set ten_vad_library in Settings")?,
    )?;
    let model = config
        .whisper_model
        .as_deref()
        .filter(|path| path.is_file())
        .ok_or("Set whisper_model to a local Whisper model file")?;
    let mut recorder = Command::new("pw-cat");
    recorder.args([
        "--record",
        "--raw",
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "s16",
        "--latency",
        "40ms",
    ]);
    if let Some(device) = &config.capture_device {
        recorder.args(["--target", device]);
    }
    let mut recorder = recorder
        .arg("-")
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = recorder.stdout.take().ok_or("Audio stream unavailable")?;
    let filtered = config.capture_device.is_some() && config.playback_device.is_some();
    let (send, receive) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
    let model = model.to_string_lossy().into_owned();
    let decoder = runtime.spawn(decode(receive, model, config.wake_phrase));
    ui::post(12, "on", 0);
    let result = async {
        let mut raw = [0; HOP * 2];
        let mut pre_roll = VecDeque::with_capacity(15);
        let mut segment = Vec::new();
        let mut silence = 0;
        let mut voiced = 0;
        let mut frames = 0;
        loop {
            tokio::select! {
                biased;
                _ = &mut stop => return Ok(()),
                result = stdout.read_exact(&mut raw) => { result?; },
            }
            if !filtered && SPEAKING.load(Ordering::Acquire) {
                segment.clear();
                pre_roll.clear();
                silence = 0;
                voiced = 0;
                continue;
            }
            let frame: [i16; HOP] =
                std::array::from_fn(|i| i16::from_le_bytes([raw[2 * i], raw[2 * i + 1]]));
            let speech = vad.speech(&frame)?;
            frames += 1;
            if frames % 4 == 0 {
                let mean_square = frame
                    .iter()
                    .map(|&sample| (f64::from(sample) / 32768.0).powi(2))
                    .sum::<f64>()
                    / HOP as f64;
                ui::post(8, (mean_square.sqrt() * 6.0).min(1.0).to_string(), 0);
            }
            if segment.is_empty() && !speech {
                if pre_roll.len() == 15 {
                    pre_roll.pop_front();
                }
                pre_roll.push_back(raw);
                continue;
            }
            if segment.is_empty() {
                segment.extend(pre_roll.drain(..).flatten());
            }
            segment.extend(raw);
            if speech {
                voiced += 1;
                silence = 0;
            } else {
                silence += 1;
            }
            if silence >= 30 || segment.len() >= 12 * 32000 {
                if voiced >= 9 {
                    let _ = send.try_send(wav(std::mem::take(&mut segment)));
                } else {
                    segment.clear();
                }
                silence = 0;
                voiced = 0;
            }
        }
    }
    .await;
    decoder.abort();
    let _ = recorder.kill().await;
    result
}

pub fn check_vad(library: &Path, pcm: &Path) -> Result<()> {
    let vad = Vad::new(library)?;
    let mut file = std::io::BufReader::new(std::fs::File::open(pcm)?);
    let start = Instant::now();
    let (mut speech, mut frames) = (0, 0);
    let mut raw = [0; HOP * 2];
    while let Ok(()) = file.read_exact(&mut raw) {
        let frame = std::array::from_fn(|i| i16::from_le_bytes([raw[2 * i], raw[2 * i + 1]]));
        speech += u32::from(vad.speech(&frame)?);
        frames += 1;
    }
    if frames == 0 {
        return Err("Expected 16 kHz mono signed 16-bit PCM".into());
    }
    println!(
        "{speech}/{frames} speech frames, {:.2} ms processing",
        start.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn wav(pcm: Vec<u8>) -> Vec<u8> {
    let size = pcm.len() as u32;
    let mut wav = Vec::with_capacity(pcm.len() + 44);
    wav.extend(b"RIFF");
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(16000u32.to_le_bytes());
    wav.extend(32000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    wav.extend(pcm);
    wav
}

async fn decode(mut input: tokio::sync::mpsc::Receiver<Vec<u8>>, model: String, phrase: String) {
    let phrase = phrase.trim().to_lowercase();
    let mut active_until = Instant::now();
    while let Some(wav) = input.recv().await {
        let result = crate::tools::run(
            "whisper-cli",
            &[
                "-m",
                &model,
                "-f",
                "-",
                "--no-timestamps",
                "--no-prints",
                "--no-gpu",
                "-t",
                "4",
            ],
            Some(wav),
            8192,
        )
        .await;
        let text = match result {
            Ok(bytes) => String::from_utf8_lossy(&bytes).trim().to_owned(),
            Err(error) => {
                ui::post(10, format!("Voice: {error}"), 0);
                return;
            }
        };
        let text = text.trim_start_matches(|c: char| c.is_whitespace() || ",.?!".contains(c));
        let lowercase = text.to_lowercase();
        let wake = lowercase.strip_prefix(&phrase).is_some_and(|tail| {
            tail.is_empty()
                || tail.starts_with(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        });
        let prompt = if wake {
            let end = text
                .char_indices()
                .nth(phrase.chars().count())
                .map_or(text.len(), |(index, _)| index);
            &text[end..]
        } else if Instant::now() < active_until {
            text
        } else {
            continue;
        };
        active_until = Instant::now() + Duration::from_secs(20);
        let prompt = prompt.trim_matches(|c: char| c.is_whitespace() || ",.?!:".contains(c));
        if prompt.is_empty() {
            ui::post(9, "Listening", 0);
        } else if !prompt.starts_with(['/', '[', '(']) {
            ui::post(9, format!("Heard: {prompt}"), 0);
            ui::submit_voice(prompt.to_owned());
        }
    }
}

pub async fn speak(text: String, config: &Config) -> Result<()> {
    struct Playback;
    impl Drop for Playback {
        fn drop(&mut self) {
            SPEAKING.store(false, Ordering::Release);
        }
    }
    SPEAKING.store(true, Ordering::Release);
    let _playback = Playback;
    let wav = if let Some(model) = &config.piper_model {
        crate::tools::run(
            "piper",
            &["--model", &model.to_string_lossy(), "--output_file", "-"],
            Some(format!("{}\n", text.replace(['\n', '\r'], " ")).into_bytes()),
            12 * 1024 * 1024,
        )
        .await?
    } else {
        crate::tools::run(
            "espeak-ng",
            &["-v", "en-gb", "--stdout", "--stdin"],
            Some(text.into_bytes()),
            12 * 1024 * 1024,
        )
        .await?
    };
    let mut arguments = vec!["--file-format=wav"];
    if let Some(device) = &config.playback_device {
        arguments.extend(["--device", device]);
    }
    crate::tools::run("paplay", &arguments, Some(wav), 4096).await?;
    Ok(())
}
