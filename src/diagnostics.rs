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

pub fn memory_usage() -> crate::Result<String> {
    let (available, total) = memory()?;
    let gib = |kib| kib as f64 / 1_048_576.0;
    Ok(format!(
        "RAM: {:.1} GiB used / {:.1} GiB total ({:.1} GiB available)",
        gib(total.saturating_sub(available)),
        gib(total),
        gib(available)
    ))
}

fn cpu_counters() -> crate::Result<(u64, u64)> {
    let data = std::fs::read_to_string("/proc/stat")?;
    let counters = data
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("cpu "))
        .ok_or("CPU counters are unavailable")?
        .split_whitespace()
        .take(8)
        .map(str::parse::<u64>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let idle = counters.get(3).ok_or("CPU idle counter is unavailable")?
        + counters.get(4).copied().unwrap_or(0);
    Ok((counters.iter().sum(), idle))
}

pub async fn cpu_usage() -> crate::Result<String> {
    let (start, idle_start) = cpu_counters()?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let (end, idle_end) = cpu_counters()?;
    let elapsed = end.saturating_sub(start);
    if elapsed == 0 {
        return Err("CPU usage is unavailable".into());
    }
    let busy = elapsed.saturating_sub(idle_end.saturating_sub(idle_start));
    Ok(format!(
        "CPU usage: {:.1}%",
        100.0 * busy as f64 / elapsed as f64
    ))
}

fn nvidia_usage(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.rsplitn(4, ',').map(str::trim).collect();
            let [utilisation, total, used, name] = fields.as_slice() else {
                return None;
            };
            let total = total.parse::<u64>().ok()?;
            let used = used.parse::<u64>().ok()?;
            if total == 0 {
                return None;
            }
            let mut result = format!(
                "{name}\nVRAM: {used} MiB used / {total} MiB total ({:.1}%)",
                100.0 * used as f64 / total as f64
            );
            if let Ok(utilisation) = utilisation.parse::<u8>() {
                result.push_str(&format!("\nGPU utilisation: {utilisation}%"));
            }
            Some(result)
        })
        .collect()
}

pub async fn graphics() -> crate::Result<String> {
    let nvidia = crate::tools::command(
        "/usr/bin/nvidia-smi",
        &[
            "--query-gpu=name,memory.used,memory.total,utilization.gpu",
            "--format=csv,noheader,nounits",
        ],
    )
    .await;
    let mut usage = nvidia
        .as_ref()
        .map(|output| nvidia_usage(output))
        .unwrap_or_default();
    if let Ok(cards) = std::fs::read_dir("/sys/class/drm") {
        for card in cards.flatten() {
            let name = card.file_name().to_string_lossy().into_owned();
            if !name
                .strip_prefix("card")
                .is_some_and(|index| index.parse::<u32>().is_ok())
            {
                continue;
            }
            let device = card.path().join("device");
            let read_counter = |file| {
                std::fs::read_to_string(device.join(file))
                    .ok()
                    .and_then(|value| value.trim().parse::<u64>().ok())
            };
            let (Some(used), Some(total)) = (
                read_counter("mem_info_vram_used"),
                read_counter("mem_info_vram_total"),
            ) else {
                continue;
            };
            if total > 0 {
                usage.push(format!(
                    "GPU {name}\nVRAM: {} MiB used / {} MiB total ({:.1}%)",
                    used / 1_048_576,
                    total / 1_048_576,
                    100.0 * used as f64 / total as f64
                ));
            }
        }
    }
    if usage.is_empty() {
        return Err("Live GPU and VRAM counters are unavailable. Check that the GPU driver exposes memory usage.".into());
    }
    Ok(usage.join("\n\n"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_gpu_counters_and_ignores_unavailable_vram() {
        let cards = nvidia_usage("RTX Example, 1536, 4096, 12\nDisplay Adapter, [N/A], [N/A], 0");
        assert_eq!(
            cards,
            ["RTX Example\nVRAM: 1536 MiB used / 4096 MiB total (37.5%)\nGPU utilisation: 12%"]
        );
    }
}
