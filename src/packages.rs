use crate::{Api, App, Error, files, jobs};
use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    ffi::{CString, OsStr},
    fs::{self, File},
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileExt, MetadataExt},
        },
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, net::unix::pipe, process::Command};

pub fn validate_system(names: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    ensure!(names.len() <= 100, "最多配置 100 个系统包");
    for name in names {
        ensure!(
            (2..=128).contains(&name.len())
                && name.as_bytes()[0].is_ascii_alphanumeric()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
                && seen.insert(name),
            "Debian 包名无效或重复：{name}"
        );
    }
    Ok(())
}

async fn missing_system(names: &[String]) -> Result<Vec<String>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let result = Command::new("/usr/bin/dpkg-query")
        .env_clear()
        .current_dir("/")
        .kill_on_drop(true)
        .args(["-W", "-f=${Package}\t${db:Status-Status}\n", "--"])
        .args(names)
        .output()
        .await
        .context("无法读取 Debian 软件包状态")?;
    ensure!(
        matches!(result.status.code(), Some(0 | 1)),
        "读取 Debian 软件包状态失败"
    );
    let output = String::from_utf8(result.stdout)?;
    let installed: HashSet<_> = output
        .lines()
        .filter_map(|line| line.strip_suffix("\tinstalled"))
        .collect();
    Ok(names
        .iter()
        .filter(|name| !installed.contains(name.as_str()))
        .cloned()
        .collect())
}

async fn apt(args: &[&str], names: &[String]) -> Result<()> {
    let child = Command::new("/usr/bin/apt-get")
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .current_dir("/")
        .args([
            "-qq",
            "-o",
            "Acquire::Retries=1",
            "-o",
            "Acquire::Languages=none",
            "-o",
            "DPkg::Lock::Timeout=30",
        ])
        .args(args)
        .args(names.iter().map(|name| format!("?exact-name({name})")))
        .kill_on_drop(true)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("无法启动 APT")?;
    let _group = jobs::Group(child.id().unwrap() as i32);
    let result = child
        .wait_with_output()
        .await
        .context("等待 APT 执行失败")?;
    let err = String::from_utf8_lossy(&result.stderr);
    ensure!(
        result.status.success(),
        "APT 执行失败 {}",
        &err[err.ceil_char_boundary(err.len().saturating_sub(1500))..]
    );
    Ok(())
}

async fn install_apt(names: &[String]) -> Result<()> {
    let missing = missing_system(names).await?;
    if missing.is_empty() {
        return Ok(());
    }
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "安装系统库需要以 root 运行容器"
    );
    apt(&["update", "--error-on=any"], &[]).await?;
    apt(
        &[
            "install",
            "-y",
            "--no-install-recommends",
            "--no-remove",
            "--",
        ],
        &missing,
    )
    .await?;
    let remaining = missing_system(&missing).await?;
    ensure!(
        remaining.is_empty(),
        "未安装的系统包：{}",
        remaining.join(", ")
    );
    Ok(())
}

// Resolve a copy of the path beneath the cache and operate on the opened inode.
// Continuing the original syscall would let the script swap its path after validation.
fn install_metadata(
    listener: i32,
    req: &libc::seccomp_notif,
    work: &Path,
    root: &File,
) -> io::Result<()> {
    use libc::*;
    let args = req.data.args;
    let times = req.data.nr as c_long == SYS_utimensat;
    let at = times || req.data.nr as c_long == SYS_fchmodat;
    let mem = File::open(format!("/proc/{}/mem", req.pid))?;
    if unsafe { ioctl(listener, SECCOMP_IOCTL_NOTIF_ID_VALID, &req.id) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let path = if times && args[1] == 0 {
        fs::read_link(format!("/proc/{}/fd/{}", req.pid, args[0] as i32))?
    } else {
        let mut buf = [0; PATH_MAX as usize];
        let n = mem.read_at(&mut buf, args[at as usize])?;
        let end = buf[..n]
            .iter()
            .position(|&b| b == 0)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let name = Path::new(OsStr::from_bytes(&buf[..end]));
        if name.is_absolute() {
            name.to_owned()
        } else if !at || args[0] as i32 == AT_FDCWD {
            fs::read_link(format!("/proc/{}/cwd", req.pid))?.join(name)
        } else {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    };
    let relative = path
        .strip_prefix(work)
        .map_err(|_| io::ErrorKind::PermissionDenied)?;
    let name = CString::new(relative.as_os_str().as_bytes())?;
    let mut how: open_how = unsafe { std::mem::zeroed() };
    how.flags = (O_PATH | O_CLOEXEC) as u64;
    how.resolve = RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_XDEV;
    let fd = unsafe {
        syscall(
            SYS_openat2,
            root.as_raw_fd(),
            name.as_ptr(),
            &how,
            size_of::<open_how>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let file = unsafe { File::from_raw_fd(fd as i32) };
    let meta = file.metadata()?;
    if !(meta.is_dir() || meta.is_file() && meta.nlink() == 1)
        || meta.ino() == root.metadata()?.ino()
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let target = CString::new(format!("/proc/self/fd/{fd}"))?;
    let result = if times {
        let mut stamp = [0u8; size_of::<[timespec; 2]>()];
        let timespecs;
        let ptr = if args[2] == 0 {
            std::ptr::null()
        } else {
            mem.read_exact_at(&mut stamp, args[2])?;
            timespecs = unsafe { stamp.as_ptr().cast::<[timespec; 2]>().read_unaligned() };
            timespecs.as_ptr()
        };
        unsafe { utimensat(AT_FDCWD, target.as_ptr(), ptr, 0) }
    } else {
        unsafe { chmod(target.as_ptr(), args[1 + at as usize] as mode_t & 0o700) }
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn monitor_install(listener: OwnedFd, work: PathBuf, root: File) -> io::Result<()> {
    use libc::*;
    let fd = listener.as_raw_fd();
    let mut event = pollfd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    loop {
        if unsafe { poll(&mut event, 1, -1) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if event.revents & POLLIN == 0 {
            return Ok(());
        }
        let mut req: seccomp_notif = unsafe { std::mem::zeroed() };
        if unsafe { ioctl(fd, SECCOMP_IOCTL_NOTIF_RECV, &mut req) } < 0 {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(EINTR | ENOENT)) {
                continue;
            }
            return Err(err);
        }
        let error = install_metadata(fd, &req, &work, &root)
            .err()
            .map_or(0, |e| -e.raw_os_error().unwrap_or(EPERM));
        let reply = seccomp_notif_resp {
            id: req.id,
            error,
            val: 0,
            flags: 0,
        };
        if unsafe { ioctl(fd, SECCOMP_IOCTL_NOTIF_SEND, &reply) } < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ENOENT) {
                return Err(err);
            }
        }
    }
}

async fn install_script(data: &Path, script: &str) -> Result<()> {
    if script.trim().is_empty() {
        return Ok(());
    }
    let work = files::resolve(data, "browsers")?;
    fs::create_dir_all(&work)?;
    let root = File::open(&work)?;
    let (send, mut read) = pipe::pipe()?;
    let fd = send.into_blocking_fd()?;
    let mut cmd = Command::new(jobs::sandbox::runtime("bash")?);
    cmd.args([
        "--noprofile",
        "--norc",
        "-e",
        "-o",
        "pipefail",
        "-c",
        script,
        "sdeck-install",
    ])
    .env_clear()
    .env("HOME", &work)
    .env("TMPDIR", &work)
    .env("LANG", "C.UTF-8")
    .env("NODE_PATH", data.join("node_modules"))
    .current_dir(&work)
    .stdin(Stdio::null())
    .stdout(fd.try_clone()?)
    .stderr(fd)
    .kill_on_drop(true)
    .process_group(0);
    let (mut child, listener) = jobs::sandbox::spawn_install(cmd, data, &work)?;
    let group = jobs::Group(child.id().unwrap() as i32);
    let monitor = tokio::task::spawn_blocking(move || monitor_install(listener, work, root));
    let mut tail = Vec::new();
    let mut buf = [0u8; 4096];
    let mut eof = false;
    let status = loop {
        tokio::select! {
            result = child.wait() => break result?,
            n = read.read(&mut buf), if !eof => {
                let n = n?;
                eof = n == 0;
                tail.extend_from_slice(&buf[..n]);
                tail.drain(..tail.len().saturating_sub(2000));
            }
        }
    };
    drop(group);
    monitor.await??;
    if !status.success() {
        while let Ok(n) = read.try_read(&mut buf) {
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&buf[..n]);
        }
        let text = String::from_utf8_lossy(&tail[tail.len().saturating_sub(2000)..]);
        anyhow::bail!("安装脚本失败（{status}）\n{}", text.trim());
    }
    Ok(())
}

pub async fn install_system(app: &App) -> Result<()> {
    let _guard = app.installing.try_lock().context("正在处理其他依赖")?;
    let (names, script) = {
        let db = app.db.lock().unwrap();
        (
            db.config.system_packages.clone(),
            db.config.install_script.clone(),
        )
    };
    let result = tokio::time::timeout(Duration::from_secs(600), async {
        install_apt(&names).await?;
        install_script(&app.data, &script).await
    })
    .await
    .unwrap_or_else(|_| Err(anyhow::anyhow!("启动安装超时（10 分钟）")));
    if let Err(e) = &result {
        if let Err(err) = app
            .db
            .lock()
            .unwrap()
            .message("启动安装", &format!("{e:#}"))
        {
            eprintln!("记录启动安装失败信息时出错 {err:#}");
        }
        app.changed();
    }
    result
}

pub async fn apply_system(State(app): State<App>) -> Api<StatusCode> {
    tokio::spawn(async move { install_system(&app).await })
        .await
        .map_err(anyhow::Error::from)??;
    Ok(StatusCode::NO_CONTENT)
}

pub fn venv() -> String {
    if let Ok(version) = std::env::var("PYTHON_VERSION")
        && let Some((minor, _)) = version.rsplit_once('.')
        && minor.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return format!("venv-{minor}");
    }
    "venv".into()
}

pub fn python() -> String {
    format!("{}/bin/python", venv())
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Runtime {
    Node,
    Python,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Install,
    Reinstall,
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    runtime: Runtime,
    action: Action,
    packages: Vec<String>,
}

fn specs(req: &Change) -> Result<Vec<String>> {
    ensure!(
        (1..=100).contains(&req.packages.len()),
        "每次可操作 1 至 100 个依赖"
    );
    req.packages
        .iter()
        .map(|raw| {
            let python = matches!(req.runtime, Runtime::Python);
            let sep = if python { "==" } else { "@" };
            let (name, version) = match raw.rsplit_once(sep) {
                Some((name, v)) if !name.is_empty() => (name, Some(v)),
                _ => (raw.as_str(), None),
            };
            let valid = |s: &str| {
                s.len() <= 128
                    && s.starts_with(|c: char| c.is_ascii_alphanumeric())
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
            };
            let scoped = !python
                && name
                    .strip_prefix('@')
                    .and_then(|s| s.split_once('/'))
                    .is_some_and(|(a, b)| valid(a) && valid(b));
            ensure!(
                (valid(name) || scoped) && version.is_none_or(valid),
                "无效的依赖名或版本 {raw}"
            );
            Ok(if matches!(req.action, Action::Remove) {
                name.to_owned()
            } else {
                raw.clone()
            })
        })
        .collect()
}

async fn invoke(dir: &Path, program: &str, args: &[&str], packages: &[String]) -> Result<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(300),
        Command::new(program)
            .args((program == "npm").then_some("--prefix"))
            .args((program == "npm").then_some(dir))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir)
            .env("PIP_DISABLE_PIP_VERSION_CHECK", "1")
            .env("PIP_NO_CACHE_DIR", "1")
            .env("npm_config_audit", "false")
            .env("npm_config_fund", "false")
            .env("npm_config_ignore_scripts", "true")
            .args(args)
            .args(packages)
            .current_dir(dir)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("依赖操作超时")?
    .context("启动包管理器失败")?;
    let err = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{}",
        &err[err.ceil_char_boundary(err.len().saturating_sub(2000))..]
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub async fn list(State(app): State<App>) -> Api {
    let data = &app.data;
    let names = app.db.lock().unwrap().config.system_packages.clone();
    let executable = python();
    let (node, python, missing) = tokio::try_join!(
        invoke(data, "node", &["--version"], &[]),
        invoke(data, "python3", &["--version"], &[]),
        missing_system(&names)
    )?;
    let mut items = Vec::new();
    if data.join("node_modules").is_dir() {
        let value: Value =
            serde_json::from_str(&invoke(data, "npm", &["ls", "--depth=0", "--json"], &[]).await?)
                .context("npm 列表无效")?;
        if let Some(deps) = value["dependencies"].as_object() {
            for (name, info) in deps {
                items.push(json!({"runtime":"node","name":name,"version":info["version"]}));
            }
        }
    }
    if data.join(&executable).is_file() {
        let deps: Vec<Value> = serde_json::from_str(
            &invoke(
                data,
                &executable,
                &["-m", "pip", "list", "--format=json"],
                &[],
            )
            .await?,
        )
        .context("pip 列表无效")?;
        for v in deps {
            if v["name"] != "pip" {
                items.push(json!({"runtime":"python","name":v["name"],"version":v["version"]}));
            }
        }
    }
    Ok(Json(
        json!({"node":node,"python":python,"items":items, "missing":missing}),
    ))
}

pub async fn change(State(app): State<App>, Json(req): Json<Change>) -> Api<StatusCode> {
    let packages = specs(&req)?;
    let _guard = app
        .installing
        .try_lock()
        .map_err(|_| Error(StatusCode::CONFLICT, "正在处理其他依赖".into()))?;
    let data = &app.data;
    match req.runtime {
        Runtime::Python => {
            let dir = venv();
            if !data.join(&dir).join("bin/pip").is_file() {
                invoke(data, "python3", &["-m", "venv", &dir], &[]).await?;
            }
            let args: &[&str] = match req.action {
                Action::Install => &["-m", "pip", "install", "--upgrade"],
                Action::Reinstall => &["-m", "pip", "install", "--force-reinstall"],
                Action::Remove => &["-m", "pip", "uninstall", "-y"],
            };
            invoke(data, &python(), args, &packages).await?;
        }
        Runtime::Node => {
            let args: &[&str] = match req.action {
                Action::Remove => &["uninstall"],
                Action::Install => &["install", "--save-exact"],
                Action::Reinstall => &["install", "--save-exact", "--force"],
            };
            invoke(data, "npm", args, &packages).await?;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn install_script_writes_only_shared_files_and_stops_on_error() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let data = std::env::temp_dir().join(format!(
            "sdeck-{}",
            u64::from_ne_bytes(crate::auth::random())
        ));
        let cache = data.join("browsers");
        install_script(&data, " \n").await?;
        assert!(!cache.exists());
        fs::create_dir_all(&cache)?;
        let key = data.join("key");
        fs::write(&key, "private\n")?;
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;
        symlink(&key, cache.join("link"))?;
        if jobs::sandbox::abi().is_err() {
            assert!(install_script(&data, "echo bad > result").await.is_err());
        } else {
            let script = r#"
                test "$HOME" = "$PLAYWRIGHT_BROWSERS_PATH"
                test "$PWD" = "$HOME"
                test -z "$OAUTH_CLIENT_SECRET"
                [[ "$PATH" == */venv*/bin:*/node_modules/.bin:* ]]
                if read value < ../key || echo bad > ../key; then exit 1; fi
                if chmod 777 ../key || chmod 777 link; then exit 2; fi
                echo ready >> result
                chmod 700 result
                touch -m result
                test -x result
            "#;
            for _ in 0..2 {
                install_script(&data, script).await?;
            }
            assert_eq!(fs::read_to_string(cache.join("result"))?, "ready\nready\n");
            let err = install_script(&data, "echo problem >&2; false | true; echo bad > result")
                .await
                .unwrap_err();
            assert!(err.to_string().contains("problem"));
            assert_eq!(fs::read_to_string(cache.join("result"))?, "ready\nready\n");
            assert_eq!(fs::read_to_string(&key)?, "private\n");
            assert_eq!(key.metadata()?.mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(data)?;
        Ok(())
    }

    #[test]
    fn system_packages_accept_only_distinct_debian_names() {
        validate_system(&["libstdc++6".into(), "libglib2.0-0t64".into()]).unwrap();
        for invalid in [
            "--help",
            "./test.deb",
            "lib|id",
            "Lib",
            "lib=*",
            "x)",
            "pkg:amd64",
            "",
        ] {
            assert!(validate_system(&[invalid.into()]).is_err());
        }
        assert!(validate_system(&["libc6".into(), "libc6".into()]).is_err());
    }

    #[tokio::test]
    async fn installed_packages_are_not_reinstalled() {
        if Path::new("/usr/bin/dpkg-query").exists() {
            let missing = missing_system(&["dpkg".into(), "sdeck-package-does-not-exist".into()])
                .await
                .unwrap();
            assert_eq!(missing, ["sdeck-package-does-not-exist"]);
        }
    }

    #[test]
    fn allow_packages_only() {
        let valid = |runtime, s: &str| {
            specs(&Change {
                runtime,
                action: Action::Install,
                packages: vec![s.to_string()],
            })
            .is_ok()
        };
        assert!(valid(Runtime::Node, "@scope/lib@1.2.0"));
        assert!(valid(Runtime::Python, "my_lib==1.0.2"));
        for s in [
            "--help",
            "./test",
            "file:///file",
            "lib;exit",
            "@foo/../lib",
            "https://example.org/lib",
        ] {
            assert!(!valid(Runtime::Node, s));
            assert!(!valid(Runtime::Python, s));
        }
    }
}
