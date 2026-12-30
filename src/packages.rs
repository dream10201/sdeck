use crate::{Api, App, Error, files, jobs};
use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State, http::StatusCode, response::IntoResponse};
use reqwest::Url;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    env, fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, net::unix::pipe, process::Command, task::JoinHandle};

pub fn prepare(dir: &Path) -> Result<fs::File> {
    fs::create_dir_all(dir)?;
    let lock = files::open_no_links(dir, libc::O_RDONLY | libc::O_DIRECTORY)?;
    lock.try_lock().context("依赖目录正在使用")?;
    let info = lock.metadata()?;
    ensure!(
        info.uid() == unsafe { libc::geteuid() } && info.mode() & 0o022 == 0,
        "依赖目录权限异常"
    );
    if info.gid() != crate::runner::UID {
        std::os::unix::fs::fchown(&lock, None, Some(crate::runner::UID))?;
    }
    lock.set_permissions(fs::Permissions::from_mode(0o710))?;
    Ok(lock)
}

pub fn proxy_url(value: &str) -> Result<Url> {
    let address = value.strip_suffix('/').unwrap_or(value);
    ensure!(
        value.len() <= 2048
            && !value.chars().any(|c| c.is_control() || c.is_whitespace())
            && address
                .split_once("://")
                .is_some_and(|(_, host)| !host.contains(['/', '\\'])),
        "代理地址格式无效"
    );
    let url = Url::parse(value).map_err(|_| anyhow::anyhow!("代理地址无效"))?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.port() != Some(0)
            && url.query().is_none()
            && url.fragment().is_none(),
        "请输入 HTTP 或 HTTPS 代理地址，例如 http://192.168.1.2:7890"
    );
    Ok(url)
}

fn proxy_env(proxy: Option<&Url>) -> impl Iterator<Item = (&'static str, &str)> {
    proxy.into_iter().flat_map(|url| {
        ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"].map(|key| (key, url.as_str()))
    })
}

fn error_tail(bytes: &[u8], proxy: Option<&Url>) -> String {
    if proxy.is_some_and(|url| !url.username().is_empty() || url.password().is_some()) {
        return "代理含认证信息，已隐藏命令输出".into();
    }
    String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(2000)..])
        .trim()
        .to_owned()
}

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

async fn apt(args: &[&str], names: &[String], proxy: Option<&Url>) -> Result<()> {
    let mut cmd = Command::new("/usr/bin/apt-get");
    cmd.env_clear()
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
        .args(names.iter().map(|name| format!("?exact-name({name})")));
    run_install(cmd, "APT", proxy).await
}

async fn install_apt(app: &App, names: &[String], proxy: Option<&Url>) -> Result<()> {
    let missing = missing_system(names).await?;
    if missing.is_empty() {
        return Ok(());
    }
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "安装系统库需要以 root 运行容器"
    );
    stage(app, "更新 APT 索引");
    apt(&["update", "--error-on=any"], &[], proxy).await?;
    stage(app, "安装系统库");
    apt(
        &[
            "install",
            "-y",
            "--no-install-recommends",
            "--no-remove",
            "--",
        ],
        &missing,
        proxy,
    )
    .await?;
    stage(app, "核对系统库");
    let remaining = missing_system(&missing).await?;
    ensure!(
        remaining.is_empty(),
        "未安装的系统包：{}",
        remaining.join(", ")
    );
    Ok(())
}

async fn install_script(data: &Path, script: &str, proxy: Option<&Url>) -> Result<()> {
    if script.trim().is_empty() {
        return Ok(());
    }
    let work = files::resolve(data, "browsers")?;
    fs::create_dir_all(&work)?;
    fs::set_permissions(&work, fs::Permissions::from_mode(0o755))?;
    let path = env::var_os("PATH").unwrap_or_default();
    let search = [
        data.join(venv()).join("bin"),
        data.join("node_modules/.bin"),
    ]
    .into_iter()
    .chain(env::split_paths(&path).filter(|p| p.is_absolute()))
    .chain(env::split_paths(
        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    ));
    let mut cmd = Command::new("/bin/bash");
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
    .env("PATH", env::join_paths(search)?)
    .env("HOME", data)
    .env("DEBIAN_FRONTEND", "noninteractive")
    .env("LANG", "C.UTF-8")
    .env("PLAYWRIGHT_BROWSERS_PATH", &work)
    .env("NODE_PATH", data.join("node_modules"))
    .current_dir(&work);
    run_install(cmd, "安装脚本", proxy).await
}

async fn run_install(mut cmd: Command, label: &str, proxy: Option<&Url>) -> Result<()> {
    let (send, mut read) = pipe::pipe()?;
    let fd = send.into_blocking_fd()?;
    unsafe {
        cmd.pre_exec(|| {
            libc::umask(0o022);
            Ok(())
        });
    }
    let mut child = cmd
        .envs(proxy_env(proxy))
        .stdin(Stdio::null())
        .stdout(fd.try_clone()?)
        .stderr(fd)
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .with_context(|| format!("无法启动{label}"))?;
    drop(cmd);
    let group = jobs::Group(child.id().unwrap() as i32);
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
    if !status.success() {
        while let Ok(n) = read.try_read(&mut buf) {
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&buf[..n]);
        }
        anyhow::bail!("{label}失败（{status}）\n{}", error_tail(&tail, proxy));
    }
    Ok(())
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

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Runtime {
    Node,
    Python,
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Install,
    Reinstall,
    Remove,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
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

const SCRIPT_STAGE: &str = "执行安装脚本";

#[derive(Clone, PartialEq, Serialize)]
#[serde(untagged)]
enum Install {
    System {
        packages: Vec<String>,
        #[serde(skip)]
        script: Option<String>,
    },
    Language(Change),
}

impl Install {
    fn system(config: &crate::store::Config) -> Self {
        Self::System {
            packages: config.system_packages.clone(),
            script: (config.install_script_confirmed && !config.install_script.trim().is_empty())
                .then(|| config.install_script.clone()),
        }
    }

    fn stage(&self) -> &'static str {
        match self {
            Self::System { .. } => "检查系统库",
            Self::Language(change) => match change.runtime {
                Runtime::Node => "运行 npm",
                Runtime::Python => "运行 pip",
            },
        }
    }
}

#[derive(Serialize)]
struct Completed {
    job: Install,
    stage: &'static str,
    error: Option<String>,
    time: i64,
}

#[derive(Default, Serialize)]
pub struct Installs {
    queue: VecDeque<Install>,
    stage: &'static str,
    started: i64,
    system: Option<Completed>,
    last: Option<Completed>,
    revision: u64,
    #[serde(skip)]
    restore: bool,
}

impl Installs {
    pub fn script_status(&self, config: &crate::store::Config) -> Option<&'static str> {
        if config.install_script.trim().is_empty() {
            return None;
        }
        if !config.install_script_confirmed {
            return Some("unconfirmed");
        }
        let current = |job: &Install| {
            matches!(job, Install::System { packages, script: Some(script) }
                if packages == &config.system_packages && script == &config.install_script)
        };
        if let Some(index) = self.queue.iter().position(current) {
            return Some(match index {
                0 if self.stage == SCRIPT_STAGE => "running",
                0 => "waiting",
                _ => "queued",
            });
        }
        Some(match &self.system {
            Some(result) if current(&result.job) && result.stage == SCRIPT_STAGE => {
                if result.error.is_some() {
                    "failure"
                } else {
                    "success"
                }
            }
            _ => "idle",
        })
    }

    fn push(&mut self, job: Install) -> Result<bool> {
        ensure!(self.queue.len() < 16, "依赖操作队列已满");
        ensure!(!self.queue.contains(&job), "相同操作已在队列中");
        let first = self.queue.is_empty();
        if first {
            self.stage = job.stage();
            self.started = chrono::Utc::now().timestamp();
        }
        self.queue.push_back(job);
        Ok(first)
    }
}

fn stage(app: &App, name: &'static str) {
    app.db.lock().unwrap().installs.stage = name;
    app.changed();
}

async fn execute(app: &App, job: &Install) -> Result<()> {
    let proxy = {
        let db = app.db.lock().unwrap();
        if matches!(job, Install::System { .. }) {
            ensure!(
                *job == Install::system(&db.config),
                "启动安装配置已变化，请重新提交"
            );
        } else {
            ensure!(!db.installs.restore, "依赖清单尚未恢复，请先重试启动安装");
        }
        db.install_proxy(&db.config)?
    };
    match job {
        Install::System { packages, script } => {
            tokio::time::timeout(Duration::from_secs(600), async {
                install_apt(app, packages, proxy.as_ref()).await?;
                if app.db.lock().unwrap().installs.restore {
                    restore(app, proxy.as_ref()).await?;
                    app.db.lock().unwrap().installs.restore = false;
                }
                if let Some(script) = script {
                    stage(app, SCRIPT_STAGE);
                    install_script(&app.deps, script, proxy.as_ref()).await?;
                }
                Ok(())
            })
            .await
            .context("启动安装超时（10 分钟）")?
        }
        Install::Language(change) => tokio::time::timeout(
            Duration::from_secs(300),
            change_language(app, change, proxy.as_ref()),
        )
        .await
        .context("依赖操作超时（5 分钟）")?,
    }
}

fn start_next(app: App) -> JoinHandle<()> {
    tokio::spawn(async move {
        let job = app.db.lock().unwrap().installs.queue[0].clone();
        let error = execute(&app, &job).await.err().map(|e| format!("{e:#}"));
        let mut db = app.db.lock().unwrap();
        let stage = db.installs.stage;
        if let Some(error) = &error {
            let (kind, names) = match &job {
                Install::System { packages, .. } => ("启动安装", packages),
                Install::Language(change) => ("依赖管理", &change.packages),
            };
            let names = names.join(", ");
            let summary = format!("{stage}失败 {names}\n{error}");
            eprintln!("{summary}");
            if let Err(e) = db.message(kind, &summary) {
                eprintln!("记录安装错误失败 {e:#}");
            }
        }
        let installs = &mut db.installs;
        installs.queue.pop_front();
        let time = chrono::Utc::now().timestamp();
        let result = Completed {
            job,
            stage,
            error,
            time,
        };
        if matches!(result.job, Install::System { .. }) {
            installs.system = Some(result);
        } else {
            installs.last = Some(result);
        }
        installs.revision += 1;
        installs.stage = installs.queue.front().map_or("", Install::stage);
        let more = !installs.queue.is_empty();
        installs.started = if more { time } else { 0 };
        drop(db);
        app.changed();
        if more {
            start_next(app);
        }
    })
}

pub fn startup(app: &App) -> Result<Option<JoinHandle<()>>> {
    let mut db = app.db.lock().unwrap();
    let job = Install::system(&db.config);
    db.installs.restore =
        db.sql
            .query_row("SELECT EXISTS(SELECT 1 FROM dependencies)", [], |r| {
                r.get::<_, bool>(0)
            })?
            || app.data.join("package.json").is_file()
            || app.data.join(venv()).join("lib").is_dir();
    if !db.installs.restore
        && matches!(&job, Install::System { packages, script: None } if packages.is_empty())
    {
        return Ok(None);
    }
    db.installs.push(job)?;
    Ok(Some(start_next(app.clone())))
}

fn enqueue(app: App, change: Option<Change>) -> Api<impl IntoResponse> {
    let (first, position) = {
        let mut db = app.db.lock().unwrap();
        let job = change
            .map(Install::Language)
            .unwrap_or_else(|| Install::system(&db.config));
        let first = db
            .installs
            .push(job)
            .map_err(|e| Error(StatusCode::CONFLICT, e.to_string()))?;
        (first, db.installs.queue.len())
    };
    app.changed();
    if first {
        start_next(app);
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"position": position}))))
}

pub async fn apply_system(State(app): State<App>) -> Api<impl IntoResponse> {
    enqueue(app, None)
}

pub async fn change(State(app): State<App>, Json(mut req): Json<Change>) -> Api<impl IntoResponse> {
    req.packages = specs(&req)?;
    enqueue(app, Some(req))
}

fn manager(dir: &Path, program: &str) -> Command {
    let mut cmd = Command::new(program);
    if program == "npm" {
        cmd.arg("--prefix").arg(dir);
    }
    cmd.env_clear()
        .env("PATH", env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("npm_config_cache", dir.join(".npm"))
        .env("PIP_DISABLE_PIP_VERSION_CHECK", "1")
        .env("PIP_NO_CACHE_DIR", "1")
        .env("npm_config_update_notifier", "false")
        .env("npm_config_audit", "false")
        .env("npm_config_fund", "false")
        .env("npm_config_ignore_scripts", "true")
        .current_dir(dir);
    cmd
}

async fn invoke(dir: &Path, program: &str, args: &[&str]) -> Result<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(300),
        manager(dir, program).args(args).kill_on_drop(true).output(),
    )
    .await
    .context("读取依赖超时")?
    .context("启动包管理器失败")?;
    ensure!(
        output.status.success(),
        "读取依赖失败（{}）{}",
        output.status,
        error_tail(&output.stderr, None)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

async fn ensure_venv(app: &App) -> Result<()> {
    let dir = venv();
    if !app.deps.join(&dir).join("bin/pip").is_file() {
        stage(app, "创建 Python 虚拟环境");
        let mut cmd = manager(&app.deps, "python3");
        cmd.args(["-m", "venv", &dir]);
        run_install(cmd, "创建 Python 虚拟环境", None).await?;
    }
    Ok(())
}

async fn python_versions(dir: &Path, source: Option<&Path>) -> Result<String> {
    let mut args = vec!["-m", "pip", "list", "--format=freeze", "--exclude=pip"];
    if let Some(path) = source {
        args.extend([
            "--path",
            path.to_str().context("Python 依赖路径不是 UTF-8")?,
        ]);
    }
    invoke(dir, &python(), &args).await
}

fn save_node(app: &App) -> Result<()> {
    let manifest = fs::read_to_string(app.deps.join("package.json"))?;
    let lockfile = fs::read_to_string(app.deps.join("package-lock.json"))?;
    app.db.lock().unwrap().sql.execute(
        "INSERT INTO dependencies(id,manifest,lockfile) VALUES(1,?,?)
         ON CONFLICT(id) DO UPDATE SET manifest=excluded.manifest,lockfile=excluded.lockfile",
        (&manifest, &lockfile),
    )?;
    Ok(())
}

async fn import_dependencies(app: &App) -> Result<()> {
    let data = &app.data;
    let read = |name: &str| -> Result<Option<String>> {
        let path = files::resolve(data, name)?;
        Ok(path
            .try_exists()?
            .then(|| fs::read_to_string(path))
            .transpose()?)
    };
    let manifest = read("package.json")?;
    let lockfile = read("package-lock.json")?;
    let mut versions = String::new();
    let lib = files::resolve(data, &format!("{}/lib", venv()))?;
    if lib.is_dir() {
        for entry in fs::read_dir(lib)? {
            let site = entry?.path().join("site-packages");
            if site.is_dir() {
                ensure_venv(app).await?;
                versions = python_versions(&app.deps, Some(&site)).await?;
                break;
            }
        }
    }
    // Node searches the script's ancestors before the shared module directory.
    let modules = data.join("node_modules");
    if manifest.is_some() && modules.is_dir() {
        let old = data.join("node_modules.old");
        ensure!(!old.try_exists()?, "请先移走旧的 node_modules.old");
        fs::rename(modules, old)?;
    }
    app.db.lock().unwrap().sql.execute(
        "INSERT INTO dependencies(id,manifest,lockfile,python) VALUES(1,?,?,?)",
        (&manifest, &lockfile, &versions),
    )?;
    Ok(())
}

async fn restore(app: &App, proxy: Option<&Url>) -> Result<()> {
    stage(app, "读取依赖清单");
    let load = || {
        app.db.lock().unwrap().sql.query_row(
            "SELECT manifest,lockfile,python FROM dependencies WHERE id=1",
            [],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
    };
    let (manifest, lockfile, versions) = match load().optional()? {
        Some(row) => row,
        None => {
            import_dependencies(app).await?;
            load()?
        }
    };
    if let Some(manifest) = manifest {
        stage(app, "恢复 Node.js 依赖");
        fs::write(app.deps.join("package.json"), manifest)?;
        let mut cmd = manager(&app.deps, "npm");
        if let Some(lock) = &lockfile {
            fs::write(app.deps.join("package-lock.json"), lock)?;
            cmd.arg("ci");
        } else {
            cmd.arg("install");
        }
        run_install(cmd, "npm", proxy).await?;
        if lockfile.is_none() {
            save_node(app)?;
        }
    }
    if !versions.is_empty() {
        ensure_venv(app).await?;
        stage(app, "恢复 Python 依赖");
        let mut cmd = manager(&app.deps, &python());
        cmd.args(["-m", "pip", "install", "--no-deps", "--"])
            .args(versions.lines());
        run_install(cmd, "pip", proxy).await?;
    }
    Ok(())
}

pub async fn list(State(app): State<App>) -> Api {
    let data = &app.deps;
    let names = app.db.lock().unwrap().config.system_packages.clone();
    let executable = python();
    let (node, python, missing) = tokio::try_join!(
        invoke(data, "node", &["--version"]),
        invoke(data, "python3", &["--version"]),
        missing_system(&names)
    )?;
    let mut items = Vec::new();
    if data.join("node_modules").is_dir() {
        let value: Value =
            serde_json::from_str(&invoke(data, "npm", &["ls", "--depth=0", "--json"]).await?)
                .context("npm 列表无效")?;
        if let Some(deps) = value["dependencies"].as_object() {
            for (name, info) in deps {
                items.push(json!({"runtime":"node","name":name,"version":info["version"]}));
            }
        }
    }
    if data.join(&executable).is_file() {
        let deps: Vec<Value> = serde_json::from_str(
            &invoke(data, &executable, &["-m", "pip", "list", "--format=json"]).await?,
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

async fn change_language(app: &App, req: &Change, proxy: Option<&Url>) -> Result<()> {
    let data = &app.deps;
    let (mut cmd, args, label) = match req.runtime {
        Runtime::Python => {
            ensure_venv(app).await?;
            stage(app, "运行 pip");
            let args: &[&str] = match req.action {
                Action::Install => &["-m", "pip", "install", "--upgrade"],
                Action::Reinstall => &["-m", "pip", "install", "--force-reinstall"],
                Action::Remove => &["-m", "pip", "uninstall", "-y"],
            };
            (manager(data, &python()), args, "pip")
        }
        Runtime::Node => {
            let args: &[&str] = match req.action {
                Action::Remove => &["uninstall"],
                Action::Install => &["install", "--save-exact"],
                Action::Reinstall => &["install", "--save-exact", "--force"],
            };
            (manager(data, "npm"), args, "npm")
        }
    };
    cmd.args(args).args(&req.packages);
    run_install(cmd, label, proxy).await?;
    match req.runtime {
        Runtime::Node => save_node(app)?,
        Runtime::Python => {
            let versions = python_versions(data, None).await?;
            app.db.lock().unwrap().sql.execute(
                "INSERT INTO dependencies(id,python) VALUES(1,?)
                 ON CONFLICT(id) DO UPDATE SET python=excluded.python",
                [versions],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_accepts_only_http_origins_and_protects_credentials() -> Result<()> {
        let url = proxy_url("https://user:password@[::1]:8443")?;
        assert!(proxy_env(None).next().is_none());
        assert!(!error_tail(b"password", Some(&url)).contains("password"));
        for invalid in [
            "127.0.0.1:8080",
            "file:///tmp",
            "http://",
            "http://proxy:0",
            "http://proxy/path",
            "https://proxy?query",
            "http://proxy#frag",
            "http://proxy\nabc",
            "http://bad host",
            "http://proxy:99999",
        ] {
            assert!(proxy_url(invalid).is_err(), "{invalid:?}");
        }
        Ok(())
    }

    #[test]
    fn script_status_tracks_only_the_current_install() -> Result<()> {
        let mut installs = Installs::default();
        let mut config = crate::store::Config::default();
        assert_eq!(installs.script_status(&config), None);
        config.install_script = "true".into();
        assert_eq!(installs.script_status(&config), Some("unconfirmed"));
        config.install_script_confirmed = true;
        installs.push(Install::system(&config))?;
        assert_eq!(installs.script_status(&config), Some("waiting"));
        installs.stage = SCRIPT_STAGE;
        assert_eq!(installs.script_status(&config), Some("running"));
        config.install_script = "false".into();
        assert_eq!(installs.script_status(&config), Some("idle"));
        installs.push(Install::system(&config))?;
        assert_eq!(installs.script_status(&config), Some("queued"));
        installs.queue.clear();
        for (stage, error, expected) in [
            ("安装系统库", Some("apt"), "idle"),
            (SCRIPT_STAGE, Some("bash"), "failure"),
            (SCRIPT_STAGE, None, "success"),
        ] {
            installs.system = Some(Completed {
                job: Install::system(&config),
                stage,
                error: error.map(String::from),
                time: 0,
            });
            assert_eq!(installs.script_status(&config), Some(expected));
        }
        config.system_packages.push("chromium".into());
        assert_eq!(installs.script_status(&config), Some("idle"));
        Ok(())
    }

    #[test]
    fn queue_serializes_operations_without_exposing_scripts() -> Result<()> {
        let mut installs = Installs::default();
        let system = Install::System {
            packages: vec!["chromium".into()],
            script: Some("private command".into()),
        };
        assert!(installs.push(system.clone())?);
        assert!(installs.push(system).is_err());
        assert!(!installs.push(Install::Language(Change {
            runtime: Runtime::Python,
            action: Action::Install,
            packages: vec!["playwright".into()],
        }))?);
        let state = serde_json::to_value(installs)?;
        assert_eq!(state["queue"][0]["packages"][0], "chromium");
        assert_eq!(state["queue"][1]["runtime"], "python");
        assert!(!state.to_string().contains("private command"));
        Ok(())
    }

    #[tokio::test]
    async fn install_script_uses_service_permissions_and_stops_on_error() -> Result<()> {
        let data = std::env::temp_dir().join(format!(
            "sdeck-{}",
            u64::from_ne_bytes(crate::auth::random())
        ));
        let cache = data.join("browsers");
        install_script(&data, " \n", None).await?;
        assert!(!cache.exists());
        let script = r#"
            test "$PWD" = "$PLAYWRIGHT_BROWSERS_PATH"
            test "$NODE_PATH" = "$HOME/node_modules"
            test -z "$OAUTH_CLIENT_SECRET"
            test "$DEBIAN_FRONTEND" = noninteractive
            [[ "$PATH" == */venv*/bin:*/node_modules/.bin:* ]]
            echo "$EUID" > ../uid
            chmod 600 ../uid
            echo ready >> result
        "#;
        let proxy = proxy_url("http://127.0.0.1:7890")?;
        install_script(
            &data,
            &format!("{script}\ntest -z \"$http_proxy$https_proxy$HTTP_PROXY$HTTPS_PROXY\""),
            None,
        )
        .await?;
        let check = format!(
            r#"{script}
            for name in http_proxy https_proxy HTTP_PROXY HTTPS_PROXY; do
                test "${{!name}}" = '{proxy}'
            done"#
        );
        install_script(&data, &check, Some(&proxy)).await?;
        assert_eq!(
            fs::read_to_string(data.join("uid"))?.trim(),
            unsafe { libc::geteuid() }.to_string()
        );
        let err = install_script(
            &data,
            "echo problem >&2; false | true; echo bad > result",
            None,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("problem"));
        assert_eq!(fs::read_to_string(cache.join("result"))?, "ready\nready\n");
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
