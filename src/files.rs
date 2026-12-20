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
    let info = file.metadata()?;
    if !info.is_file() || info.nlink() != 1 {
        return Err("Only regular files with one hard link are supported".into());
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

pub fn read_document(path: &Path) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    open_regular(path)?
        .take(crate::attachments::MAX_UPLOAD as u64 + 1)
        .read_to_end(&mut data)?;
    Ok(data)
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

pub struct Workspace {
    root: std::path::PathBuf,
    directory: File,
}

impl Workspace {
    pub fn configured(config: &crate::config::Config) -> Result<Self> {
        let root = config
            .workspace_root
            .clone()
            .or_else(|| std::env::var_os("JARVIS_WORKSPACE_ROOT").map(Into::into))
            .ok_or("Set workspace_root in Settings to enable filesystem and terminal tools")?;
        let root = fs::canonicalize(root)?;
        let home = std::env::var_os("HOME").and_then(|path| fs::canonicalize(path).ok());
        if root == Path::new("/") || home.as_ref().is_some_and(|home| home.starts_with(&root)) {
            return Err(
                "Choose a specific workspace directory below your home directory or elsewhere"
                    .into(),
            );
        }
        Self::open(root)
    }

    pub fn home() -> Result<Self> {
        let home = std::env::var_os("HOME").ok_or("Home directory is unavailable")?;
        let home = fs::canonicalize(home)?;
        if home == Path::new("/") {
            return Err("Home directory must be below the filesystem root".into());
        }
        Self::open(home)
    }

    fn open(root: std::path::PathBuf) -> Result<Self> {
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&root)?;
        Ok(Self { root, directory })
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn root(&self) -> &File {
        &self.directory
    }

    pub fn directory(&self, path: &Path) -> Result<File> {
        use std::{
            ffi::CString,
            os::{
                fd::{AsRawFd, FromRawFd},
                unix::ffi::OsStrExt,
            },
        };
        #[repr(C)]
        struct OpenHow {
            flags: u64,
            mode: u64,
            resolve: u64,
        }
        const NO_XDEV: u64 = 0x01;
        const NO_SYMLINKS: u64 = 0x04;
        const BENEATH: u64 = 0x08;
        let path = if path.is_absolute() {
            path.strip_prefix(&self.root)
                .map_err(|_| "Path is outside the configured workspace")?
        } else {
            path
        };
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        let path = CString::new(path.as_os_str().as_bytes())?;
        let how = OpenHow {
            flags: (libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC) as u64,
            mode: 0,
            resolve: NO_XDEV | NO_SYMLINKS | BENEATH,
        };
        let result = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                self.directory.as_raw_fd(),
                path.as_ptr(),
                &how,
                std::mem::size_of::<OpenHow>(),
            )
        };
        if result < 0 {
            return Err(format!(
                "Workspace path rejected: {}",
                std::io::Error::last_os_error()
            )
            .into());
        }
        Ok(unsafe { File::from_raw_fd(result as i32) })
    }

    pub fn with_file<T>(
        &self,
        path: &Path,
        operation: impl FnOnce(&Path) -> Result<T>,
    ) -> Result<T> {
        use std::os::fd::AsRawFd;
        let name = path
            .file_name()
            .ok_or("Expected a file name inside the workspace")?;
        let directory = self.directory(path.parent().unwrap_or(Path::new(".")))?;
        let anchored =
            std::path::PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name);
        operation(&anchored)
    }
}
