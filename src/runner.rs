use anyhow::{Context, Result, ensure};
use std::{
    fs, io,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::process::{CommandExt, ExitStatusExt},
    },
    process::{ExitCode, Stdio},
};
use tokio::process::Command;

pub const UID: u32 = 10001;

pub fn command(task: &Command) -> Command {
    let task = task.as_std();
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg("--task")
        .arg(task.get_program())
        .args(task.get_args())
        .env_clear()
        .stdin(Stdio::piped())
        .process_group(0);
    // Only async-signal-safe operations are allowed between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                || libc::setgroups(0, std::ptr::null()) < 0
                || libc::setgid(UID) < 0
                || libc::setuid(UID) < 0
                || libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd
}

pub fn supervise() -> Result<ExitCode> {
    ensure!(unsafe { libc::geteuid() } == UID, "任务用户无效");
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut args = std::env::args_os().skip(2);
    let mut child = std::process::Command::new(args.next().context("缺少任务命令")?)
        .args(args)
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()
        .context("无法启动任务命令")?;
    let pid = child.id() as i32;
    let result = wait(pid);
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    if child.try_wait()?.is_none() {
        child.kill()?;
    }
    let status = child.wait()?;
    reap()?;
    result?;
    Ok(ExitCode::from(
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)) as u8,
    ))
}

// The panel owns the write end of stdin until cancellation, timeout or shutdown.
fn wait(pid: i32) -> io::Result<()> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let _pidfd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut fds = [0, fd].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    while unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
    Ok(())
}

// Descendants that changed sessions are reparented to this task's subreaper.
fn reap() -> io::Result<()> {
    let mut grace = true;
    loop {
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
            -1 => {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::ECHILD) => return Ok(()),
                    Some(libc::EINTR) => continue,
                    _ => return Err(err),
                }
            }
            0 => (),
            _ => continue,
        }
        let children = fs::read_to_string("/proc/thread-self/children")?;
        for pid in children.split_whitespace() {
            let pid = pid.parse::<i32>().map_err(io::Error::other)?;
            unsafe {
                libc::kill(pid, if grace { libc::SIGTERM } else { libc::SIGKILL });
            }
        }
        if grace {
            std::thread::sleep(std::time::Duration::from_millis(50));
            grace = false;
        } else {
            unsafe {
                libc::waitpid(-1, std::ptr::null_mut(), 0);
            }
        }
    }
}
