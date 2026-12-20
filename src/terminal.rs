use crate::{Result, tools};
use std::{
    fs::File,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

/// Explicit terminal syntax takes the entire remaining line, including quotes,
/// pipelines and shell keywords. Leave prose requests to the tool planner.
pub fn literal(input: &str) -> Option<&str> {
    let lower = input.to_ascii_lowercase();
    for prefix in [
        "terminal:",
        "shell:",
        "run in terminal:",
        "run in terminal ",
        "run in the terminal ",
        "execute in terminal ",
        "run command ",
        "execute command ",
        "run ",
        "execute ",
    ] {
        if !lower.starts_with(prefix) {
            continue;
        }
        let mut command = input[prefix.len()..].trim();
        let implicit = matches!(prefix, "run " | "execute ");
        if implicit {
            for suffix in [" in the terminal", " in terminal"] {
                if command.to_ascii_lowercase().ends_with(suffix) {
                    command = command[..command.len() - suffix.len()].trim_end();
                    break;
                }
            }
        }
        if let Some(quoted) = command.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
            return Some(quoted);
        }
        if implicit {
            let program = command.split_ascii_whitespace().next()?;
            if !(program
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
                && std::path::Path::new("/usr/bin").join(program).is_file())
            {
                return None;
            }
        }
        return Some(command);
    }
    None
}

pub async fn run(directory: &File, program: &str, args: &[&str]) -> Result<String> {
    if program.is_empty() || program.starts_with('-') {
        return Err("Expected a program name or path inside the sandbox".into());
    }
    let ip_query = read_only_ip(program, args);
    let host_routes = ip_query.is_some();
    let (program, args) = ip_query
        .as_deref()
        .map_or((program, args), |arguments| ("/usr/bin/ip", arguments));
    // The open descriptor pins the approved workspace while bubblewrap mounts it.
    let fd = unsafe { libc::fcntl(directory.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mount_fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mount = fd.to_string();
    let mut sandbox = vec!["--unshare-all"];
    if host_routes {
        sandbox.push("--share-net");
    }
    sandbox.extend([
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
    ]);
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
    let output = tools::run_command(command, Some(network_filter(host_routes)?), 32 * 1024).await?;
    drop(mount_fd);
    Ok(String::from_utf8_lossy(&output).trim().to_owned())
}

// Only direct, read-only iproute2 lookups may see the host network namespace.
fn read_only_ip<'a>(program: &str, args: &[&'a str]) -> Option<Vec<&'a str>> {
    const IP: &[&str] = &["ip", "/usr/bin/ip", "/bin/ip"];
    let args = if IP.contains(&program) {
        args.to_vec()
    } else if program == "/usr/bin/bash" {
        let ["--noprofile", "--norc", "-c", command] = args else {
            return None;
        };
        if command.contains(['\n', '\r']) {
            return None;
        }
        let mut words = command.split_ascii_whitespace();
        if !IP.contains(&words.next()?) {
            return None;
        }
        words.collect()
    } else {
        return None;
    };
    let options = args
        .iter()
        .take_while(|arg| {
            matches!(
                *arg,
                &"-4" | &"-6" | &"-brief" | &"-br" | &"-oneline" | &"-o" | &"-json" | &"-j"
            )
        })
        .count();
    let (object, tail) = args[options..].split_first()?;
    if !matches!(*object, "link" | "addr" | "address" | "route") {
        return None;
    }
    match tail {
        [] | ["show" | "list"] => Some(args),
        ["show" | "list", "dev", name]
            if !name.is_empty()
                && name.len() < libc::IFNAMSIZ
                && !name.starts_with('-')
                && name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"_.:-".contains(&ch)) =>
        {
            Some(args)
        }
        _ => None,
    }
}

// Bubblewrap consumes a raw classic BPF filter from stdin before exec.
// Blocking socket creation also covers pathname UNIX sockets in the workspace.
fn network_filter(host_routes: bool) -> Result<Vec<u8>> {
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
    for syscall in [libc::SYS_socketpair, libc::SYS_io_uring_setup] {
        instruction(JUMP_EQUAL, 0, 1, syscall as u32);
        instruction(RETURN, 0, 0, DENY);
    }
    if host_routes {
        instruction(JUMP_EQUAL, 0, 6, libc::SYS_socket as u32);
        instruction(LOAD_WORD, 0, 0, 16); // seccomp_data.args[0]: socket family
        instruction(JUMP_EQUAL, 1, 0, libc::AF_NETLINK as u32);
        instruction(RETURN, 0, 0, DENY);
        instruction(LOAD_WORD, 0, 0, 32); // seccomp_data.args[2]: netlink protocol
        instruction(JUMP_EQUAL, 1, 0, libc::NETLINK_ROUTE as u32);
        instruction(RETURN, 0, 0, DENY);
    } else {
        instruction(JUMP_EQUAL, 0, 1, libc::SYS_socket as u32);
        instruction(RETURN, 0, 0, DENY);
    }
    instruction(RETURN, 0, 0, ALLOW);
    Ok(filter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_network_view_is_reserved_for_direct_ip_inspections() {
        let shell = |line| read_only_ip("/usr/bin/bash", &["--noprofile", "--norc", "-c", line]);
        assert_eq!(shell("ip link show"), Some(vec!["link", "show"]));
        assert_eq!(
            read_only_ip("ip", &["-j", "address", "show", "dev", "wlan0"]),
            Some(vec!["-j", "address", "show", "dev", "wlan0"])
        );
        assert!(shell("ip -6 route list").is_some());
        for command in [
            "ip link set wlan0 down",
            "ip route show | cat",
            "ip link show; id",
            "ip\nlink show",
            "ip -batch /workspace/script",
            "ip -netns another link show",
            "ip addr show dev $(id)",
            "/workspace/ip link show",
        ] {
            assert!(shell(command).is_none(), "{command}");
        }
        assert!(read_only_ip("/usr/bin/bash", &["-c", "ip link show"]).is_none());
    }
}
