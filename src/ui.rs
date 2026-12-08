use crate::{
    Result,
    ipc::{self, Event},
};
use std::{
    ffi::{CStr, CString, c_char, c_int},
    sync::{
        LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use tokio::runtime::Runtime;

type Update = (i32, String, u64);
static OUTPUT: OnceLock<mpsc::Sender<Update>> = OnceLock::new();
static INPUT: OnceLock<Mutex<mpsc::Receiver<Update>>> = OnceLock::new();
static WAKE_PENDING: AtomicBool = AtomicBool::new(false);
static ACTIVE: Mutex<Option<(bool, tokio::task::JoinHandle<()>)>> = Mutex::new(None);
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static READ_ALOUD: LazyLock<tokio::sync::watch::Sender<bool>> =
    LazyLock::new(|| tokio::sync::watch::channel(false).0);

unsafe extern "C" {
    fn capsule_main(settings: c_int) -> c_int;
    fn capsule_event(kind: c_int, text: *const c_char, id: u64);
    fn capsule_wake();
}

pub fn run(settings: bool) -> Result<()> {
    let (output, input) = mpsc::channel();
    OUTPUT.set(output).map_err(|_| "UI already running")?;
    INPUT
        .set(Mutex::new(input))
        .map_err(|_| "UI already running")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    RUNTIME.set(runtime).map_err(|_| "UI already running")?;
    let _session = RUNTIME
        .get()
        .and_then(|runtime| runtime.block_on(crate::ipc::hold_session()).ok());
    let status = unsafe { capsule_main(settings.into()) };
    crate::audio::stop();
    if status != 0 {
        return Err("GTK application exited unsuccessfully".into());
    }
    Ok(())
}

pub(crate) fn post(kind: i32, text: impl Into<String>, id: u64) {
    if let Some(output) = OUTPUT.get()
        && output.send((kind, text.into(), id)).is_ok()
        && !WAKE_PENDING.swap(true, Ordering::AcqRel)
    {
        unsafe { capsule_wake() };
    }
}

async fn request(input: String) -> Result<()> {
    let mut spoken = String::new();
    let mut toggle = READ_ALOUD.subscribe();
    let (audio, mut sentences) = tokio::sync::mpsc::unbounded_channel::<String>();
    let speaker = tokio::spawn(async move {
        loop {
            let sentence = tokio::select! {
                biased;
                _ = toggle.changed() => {
                    if !*toggle.borrow_and_update() {
                        while sentences.try_recv().is_ok() {}
                    }
                    continue;
                }
                sentence = sentences.recv() => {
                    let Some(sentence) = sentence else { return; };
                    sentence
                }
            };
            if !*toggle.borrow() {
                continue;
            }
            let outcome = tokio::select! {
                biased;
                _ = toggle.changed() => {
                    while sentences.try_recv().is_ok() {}
                    continue;
                }
                result = async {
                    let config = crate::config::load()?;
                    crate::audio::speak(sentence, &config).await
                } => result,
            };
            if let Err(error) = outcome {
                post(10, format!("Voice playback: {error}"), 0);
                return;
            }
        }
    });
    struct StopOnDrop(Option<tokio::task::JoinHandle<()>>);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            if let Some(task) = &self.0 {
                task.abort();
            }
        }
    }
    let mut speaker = StopOnDrop(Some(speaker));
    let mut reader = ipc::connect(&input)
        .await
        .map_err(|error| format!("Could not reach the JARVIS daemon. Run jarvis serve. {error}"))?;
    while let Some(event) = ipc::next(&mut reader).await? {
        match event {
            Event::Text(text) => {
                if *READ_ALOUD.borrow() {
                    spoken.push_str(&text);
                    while let Some((index, separator)) =
                        spoken.char_indices().find(|(index, character)| {
                            matches!(character, '.' | '!' | '?' | '\n')
                                || (*index > 24 && matches!(character, ',' | ';' | ':'))
                                || (*index > 150 && character.is_whitespace())
                        })
                    {
                        let sentence: String =
                            spoken.drain(..index + separator.len_utf8()).collect();
                        if !sentence.trim().is_empty() {
                            let _ = audio.send(sentence);
                        }
                    }
                }
                if !*READ_ALOUD.borrow() {
                    spoken.clear();
                }
                post(1, text, 0);
            }
            Event::Card(text) => {
                if *READ_ALOUD.borrow() && !input.starts_with('/') && text.chars().count() <= 220 {
                    let _ = audio.send(text.clone());
                }
                post(2, text, 0);
            }
            Event::Sources(sources) => {
                for (index, source) in sources.into_iter().enumerate() {
                    post(
                        14,
                        format!(
                            "{}\n[{}] {}",
                            source.url,
                            source.id.unwrap_or(index + 1),
                            source.title
                        ),
                        0,
                    );
                }
            }
            Event::Activity { .. } => {}
            Event::Confirmation { id, description } => post(3, description, id),
            Event::Error(error) => post(4, error, 0),
            Event::Done => {
                if *READ_ALOUD.borrow() && !spoken.trim().is_empty() {
                    let _ = audio.send(spoken);
                }
                drop(audio);
                if let Some(task) = &mut speaker.0 {
                    let _ = task.await;
                }
                return Ok(());
            }
        }
    }
    Err("Assistant connection closed early".into())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn jarvis_submit(input: *const c_char) {
    let input = unsafe { CStr::from_ptr(input) }
        .to_string_lossy()
        .into_owned();
    submit(input, false);
}

pub(crate) fn submit_voice(input: String) {
    post(11, &input, 0);
    submit(input, true);
}

#[unsafe(no_mangle)]
extern "C" fn jarvis_watch_daemon() {
    let Some(runtime) = RUNTIME.get() else { return };
    runtime.spawn(async {
        loop {
            if let Ok(mut reader) = ipc::connect("/watch").await
                && matches!(ipc::next(&mut reader).await, Ok(Some(Event::Done)))
            {
                let _ = ipc::next(&mut reader).await;
                post(13, "", 0);
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
}

#[unsafe(no_mangle)]
extern "C" fn jarvis_audio_start() {
    if let (Some(runtime), Ok(config)) = (RUNTIME.get(), crate::config::load()) {
        crate::audio::start(config, runtime.handle().clone());
    }
}

#[unsafe(no_mangle)]
extern "C" fn jarvis_reply_audio(enabled: c_int) {
    READ_ALOUD.send_replace(enabled != 0);
    if let Some(runtime) = RUNTIME.get() {
        runtime.spawn(async move {
            if enabled == 0 {
                crate::ten_voice::close_speech_only().await;
            } else if let Ok(config) = crate::config::load()
                && let Err(error) = crate::ten_voice::warm_speech_only(&config).await
                && *READ_ALOUD.borrow()
            {
                post(10, format!("Voice playback: {error}"), 0);
            }
        });
    }
}

#[unsafe(no_mangle)]
extern "C" fn jarvis_audio_toggle() {
    if crate::audio::stop() {
        return;
    }
    match crate::config::load() {
        Ok(mut config) => {
            config.voice = true;
            if let Some(runtime) = RUNTIME.get() {
                crate::audio::start(config, runtime.handle().clone());
            }
        }
        Err(error) => post(10, error.to_string(), 0),
    }
}

pub(crate) fn interrupt_voice() -> bool {
    let Ok(mut active) = ACTIVE.lock() else {
        return false;
    };
    if active
        .as_ref()
        .is_some_and(|(voice, task)| (*voice || crate::audio::speaking()) && !task.is_finished())
        && let Some((_, task)) = active.take()
    {
        task.abort();
        post(5, "", 0);
        return true;
    }
    false
}

fn submit(input: String, voice: bool) {
    let Some(runtime) = RUNTIME.get() else { return };
    let Ok(mut active) = ACTIVE.lock() else {
        return;
    };
    if let Some((_, task)) = active.take() {
        task.abort();
    }
    if input == "/interrupt" {
        post(5, "", 0);
        return;
    }
    post(0, "", 0);
    *active = Some((
        voice,
        runtime.spawn(async move {
            if let Err(error) = request(input).await {
                post(4, error.to_string(), 0);
            }
            post(5, "", 0);
        }),
    ));
}

#[unsafe(no_mangle)]
extern "C" fn jarvis_poll() {
    WAKE_PENDING.store(false, Ordering::Release);
    let Some(receiver) = INPUT.get() else { return };
    let Ok(receiver) = receiver.lock() else {
        return;
    };
    let mut update = None;
    for (kind, text, id) in receiver.try_iter() {
        if kind == 8 {
            update = Some(text);
        } else if let Ok(text) = CString::new(text.replace('\0', "�")) {
            unsafe { capsule_event(kind, text.as_ptr(), id) };
        }
    }
    if let Some(text) = update.and_then(|text| CString::new(text).ok()) {
        unsafe { capsule_event(8, text.as_ptr(), 0) };
    }
}

#[unsafe(no_mangle)]
extern "C" fn jarvis_settings_load() {
    match crate::config::load().and_then(|config| Ok(serde_json::to_string_pretty(&config)?)) {
        Ok(text) => post(6, text, 0),
        Err(error) => post(7, error.to_string(), 0),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn jarvis_settings_save(input: *const c_char) {
    let input = unsafe { CStr::from_ptr(input) }.to_string_lossy();
    match crate::config::save(&input) {
        Ok(()) => {
            post(7, "Settings saved.", 0);
            jarvis_audio_start();
            if let Some(runtime) = RUNTIME.get() {
                runtime.spawn(async {
                    if let Ok(mut reader) = ipc::connect("/reload").await {
                        while let Ok(Some(event)) = ipc::next(&mut reader).await {
                            if let Event::Error(error) = event {
                                post(7, error, 0);
                            }
                        }
                    }
                });
            }
        }
        Err(error) => post(7, error.to_string(), 0),
    }
}
