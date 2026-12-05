use crate::Result;
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const TEXT_LIMIT: u64 = 32768;

fn open_regular(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("Only regular files are supported".into());
    }
    Ok(file)
}

fn read(file: &File) -> Result<String> {
    let mut output = String::new();
    file.take(TEXT_LIMIT + 1).read_to_string(&mut output)?;
    if output.len() as u64 > TEXT_LIMIT {
        return Err("File exceeds 32 KiB".into());
    }
    Ok(output)
}

pub fn read_text(path: &Path) -> Result<String> {
    read(&open_regular(path)?)
}

pub fn create(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    if let Err(error) = file.write_all(data).and_then(|_| file.sync_all()) {
        if same_file(&file.metadata()?, &fs::symlink_metadata(path)?) {
            fs::remove_file(path)?;
        }
        return Err(error.into());
    }
    Ok(())
}

fn same_file(first: &Metadata, second: &Metadata) -> bool {
    first.dev() == second.dev() && first.ino() == second.ino()
}

pub fn replace(path: &Path, old: &str, new: &str) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let current = open_regular(path)?;
    let info = current.metadata()?;
    if info.nlink() != 1 || info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o7000 != 0 {
        return Err(
            "Only user-owned files with one link and ordinary permissions can be edited".into(),
        );
    }
    let content = read(&current)?;
    if old.is_empty() || content.match_indices(old).take(2).count() != 1 {
        return Err("The text to replace must occur exactly once".into());
    }
    let content = content.replacen(old, new, 1);
    if content.len() as u64 > TEXT_LIMIT {
        return Err("Edited file would exceed 32 KiB".into());
    }
    let mut entropy = [0; 8];
    File::open("/dev/urandom")?.read_exact(&mut entropy)?;
    let temporary = parent.join(format!(".jarvis-edit-{:016x}", u64::from_ne_bytes(entropy)));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| -> Result<()> {
        file.write_all(content.as_bytes())?;
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(
            info.mode() & 0o777,
        ))?;
        file.sync_all()?;
        let latest = fs::symlink_metadata(path)?;
        if !same_file(&info, &latest)
            || info.ctime() != latest.ctime()
            || info.ctime_nsec() != latest.ctime_nsec()
        {
            return Err("The file changed while preparing the edit".into());
        }
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
