use crate::{
    Result,
    ipc::{self, Event},
};
use std::{
    ffi::{CStr, CString, c_char, c_int},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use tokio::runtime::Runtime;

type Update = (i32, String, u64);
static OUTPUT: OnceLock<mpsc::Sender<Update>> = OnceLock::new();
static INPUT: OnceLock<Mutex<mpsc::Receiver<Update>>> = OnceLock::new();
static WAKE_PENDING: AtomicBool = AtomicBool::new(false);
static ACTIVE: Mutex<Option<tokio::task::JoinHandle<()>>> = Mutex::new(None);
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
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
    if status != 0 {
        return Err("GTK application exited unsuccessfully".into());
    }
    Ok(())
}

fn post(kind: i32, text: impl Into<String>, id: u64) {
    if let Some(output) = OUTPUT.get()
        && output.send((kind, text.into(), id)).is_ok()
        && !WAKE_PENDING.swap(true, Ordering::AcqRel)
    {
        unsafe { capsule_wake() };
    }
}

async fn request(input: String) -> Result<()> {
    let mut reader = ipc::connect(&input)
        .await
        .map_err(|error| format!("Could not reach the JARVIS daemon. Run jarvis serve. {error}"))?;
    while let Some(event) = ipc::next(&mut reader).await? {
        match event {
            Event::Text(text) => post(1, text, 0),
            Event::Card(text) => post(2, text, 0),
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
            Event::Activity { title, .. } | Event::ResearchProgress { title, .. } => {
                post(8, title, 0)
            }
            Event::Confirmation { id, description } => post(3, description, id),
            Event::Error(error) => post(4, error, 0),
            Event::Done => return Ok(()),
        }
    }
    Err("Assistant connection closed early".into())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn jarvis_submit(input: *const c_char) {
    let input = unsafe { CStr::from_ptr(input) }
        .to_string_lossy()
        .into_owned();
    submit(input);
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

fn submit(input: String) {
    let Some(runtime) = RUNTIME.get() else { return };
    let Ok(mut active) = ACTIVE.lock() else {
        return;
    };
    if let Some(task) = active.take() {
        task.abort();
    }
    if input == "/interrupt" {
        post(8, "Stopped", 0);
        post(5, "", 0);
        return;
    }
    post(0, "", 0);
    *active = Some(runtime.spawn(async move {
        if let Err(error) = request(input).await {
            post(4, error.to_string(), 0);
        }
        post(5, "", 0);
    }));
}

#[unsafe(no_mangle)]
extern "C" fn jarvis_poll() {
    WAKE_PENDING.store(false, Ordering::Release);
    let Some(receiver) = INPUT.get() else { return };
    let Ok(receiver) = receiver.lock() else {
        return;
    };
    for (kind, text, id) in receiver.try_iter() {
        if let Ok(text) = CString::new(text.replace('\0', "�")) {
            unsafe { capsule_event(kind, text.as_ptr(), id) };
        }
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
