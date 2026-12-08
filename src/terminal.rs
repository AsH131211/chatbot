use crate::{Result, tools};
use std::{
    fs::File,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

pub async fn run(directory: &File, program: &str, args: &[&str]) -> Result<String> {
    if program.is_empty() || program.starts_with('-') {
        return Err("Expected a program name or path inside the sandbox".into());
    }
    // The open descriptor pins the approved workspace while bubblewrap mounts it.
    let fd = unsafe { libc::fcntl(directory.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mount_fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mount = fd.to_string();
    let mut sandbox = vec![
        "--unshare-all",
        "--unshare-user",
        "--seccomp",
        "0",
        "--disable-userns",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "PATH",
        "/usr/bin",
        "--setenv",
        "LC_ALL",
        "C",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--size",
        "67108864",
        "--tmpfs",
        "/tmp",
        "--ro-bind-fd",
        &mount,
        "/workspace",
        "--chdir",
        "/workspace",
        "--",
        "/usr/bin/prlimit",
        "--cpu=10",
        "--as=1073741824",
        "--fsize=16777216",
        "--",
        program,
    ];
    sandbox.extend_from_slice(args);
    let mut command = tokio::process::Command::new("/usr/bin/bwrap");
    command.args(sandbox);
    // Only this child inherits the descriptor. Bubblewrap closes it after mounting.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = tools::run_command(command, Some(network_filter()?), 32 * 1024).await?;
    drop(mount_fd);
    Ok(String::from_utf8_lossy(&output).trim().to_owned())
}

// Bubblewrap consumes a raw classic BPF filter from stdin before exec.
// Blocking socket creation also covers pathname UNIX sockets in the workspace.
fn network_filter() -> Result<Vec<u8>> {
    if !cfg!(target_arch = "x86_64") {
        return Err("The terminal sandbox filter currently supports x86-64 only".into());
    }
    const LOAD_WORD: u16 = 0x20;
    const JUMP_EQUAL: u16 = 0x15;
    const JUMP_GE: u16 = 0x35;
    const RETURN: u16 = 0x06;
    const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
    const KILL: u32 = 0x8000_0000;
    const ALLOW: u32 = 0x7fff_0000;
    const DENY: u32 = 0x0005_0000 | libc::EPERM as u32;
    let mut filter = Vec::new();
    let mut instruction = |code: u16, yes: u8, no: u8, value: u32| {
        filter.extend(code.to_ne_bytes());
        filter.extend([yes, no]);
        filter.extend(value.to_ne_bytes());
    };
    instruction(LOAD_WORD, 0, 0, 4); // seccomp_data.arch
    instruction(JUMP_EQUAL, 1, 0, AUDIT_ARCH_X86_64);
    instruction(RETURN, 0, 0, KILL);
    instruction(LOAD_WORD, 0, 0, 0); // seccomp_data.nr
    instruction(JUMP_GE, 0, 1, 0x4000_0000); // x32 syscall bit
    instruction(RETURN, 0, 0, DENY);
    for syscall in [
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_io_uring_setup,
    ] {
        instruction(JUMP_EQUAL, 0, 1, syscall as u32);
        instruction(RETURN, 0, 0, DENY);
    }
    instruction(RETURN, 0, 0, ALLOW);
    Ok(filter)
}
