use std::{path::Path, time::Duration};
use tokio::task::JoinHandle;

pub fn memory() -> crate::Result<(u64, u64)> {
    let data = std::fs::read_to_string("/proc/meminfo")?;
    let mut total = None;
    let mut available = None;
    for line in data.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let parsed = || {
            value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok())
        };
        match key {
            "MemTotal" => total = parsed(),
            "MemAvailable" => available = parsed(),
            _ => {}
        }
    }
    Ok((
        available.ok_or("Available memory is unknown")?,
        total.ok_or("Total memory is unknown")?,
    ))
}

pub struct Diagnostics(Option<JoinHandle<()>>);

impl Diagnostics {
    pub fn new(enabled: bool) -> Self {
        Self(enabled.then(|| tokio::spawn(monitor())))
    }
}

impl Drop for Diagnostics {
    fn drop(&mut self) {
        if let Some(handle) = &self.0 {
            handle.abort();
        }
    }
}

async fn monitor() {
    let mut warned = [false; 2];
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let memory_low = memory().is_ok_and(|(available, total)| available < total / 20);
        let disk_low =
            disk_free(Path::new("/")).is_some_and(|available| available < 1024 * 1024 * 1024);
        for (index, (low, message)) in [
            (memory_low, "Available memory is below 5%. Inspect running processes with JARVIS or your system monitor."),
            (disk_low, "The root filesystem has less than 1 GiB available. Consider checking its disk usage."),
        ].into_iter().enumerate() {
            if low && !warned[index] {
                let _ = crate::tools::command("notify-send", &["--app-name=JARVIS", "--", "System resources", message]).await;
            }
            warned[index] = low;
        }
    }
}

fn disk_free(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    Some(info.f_bavail.saturating_mul(info.f_frsize))
}
