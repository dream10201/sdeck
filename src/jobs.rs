use crate::{
    Api, App, Error, auth, files,
    store::{Channel, ChannelKind, Task},
};
use anyhow::{Context, Result, anyhow, ensure};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{Sse, sse::Event},
};
use chrono::{DateTime, Local};
use croner::{
    Cron,
    parser::{CronParser, Seconds},
};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde_json::json;
use std::{
    collections::BTreeMap,
    convert::Infallible,
    io::{Read, Write},
    path::{Path as FilePath, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, net::unix::pipe, process::Command, sync::watch, time::sleep};
use tokio_stream::{StreamExt, wrappers::WatchStream};

const MAX_LOG: usize = 1024 * 1024;

pub fn parse(spec: &str) -> Result<Option<Cron>> {
    if matches!(spec, "" | "@startup") {
        return Ok(None);
    }
    ensure!(spec.len() <= 120, "Cron 表达式过长");
    let cron = CronParser::builder()
        .seconds(Seconds::Optional)
        .build()
        .parse(spec)
        .map_err(|_| anyhow!("Cron 表达式无效"))?;
    cron.find_next_occurrence(&Local::now(), false)
        .map_err(|_| anyhow!("Cron 没有下一次触发时间"))?;
    Ok(Some(cron))
}

pub async fn scheduler(app: App) {
    let mut startup = true;
    loop {
        let first = startup;
        let tasks = app
            .query(move |db| {
                let mut timers = Vec::new();
                let mut initial = Vec::new();
                for t in db.config.tasks.iter().filter(|t| t.enabled) {
                    if first && t.cron == "@startup" {
                        initial.push(t.id.clone())
                    }
                    if let Some(cron) = parse(&t.cron)? {
                        let next = cron.find_next_occurrence(&Local::now(), false)?;
                        timers.push((next, t.id.clone(), cron));
                    }
                }
                Ok((timers, initial))
            })
            .await;
        let (mut timers, initial) = match tasks {
            Ok(t) => t,
            Err(e) => {
                eprintln!("调度载入失败 {}", e.1);
                app.schedule.notified().await;
                continue;
            }
        };
        startup = false;
        for id in initial {
            scheduled(&app, id, "启动").await;
        }
        loop {
            let Some(next) = timers.iter().map(|t| t.0).min() else {
                app.schedule.notified().await;
                break;
            };
            let wait = (next - Local::now()).to_std().unwrap_or_default();
            tokio::select! {
                _=app.schedule.notified()=>break,
                _=sleep(wait.min(Duration::from_secs(300)))=>{}
            }
            let now = Local::now();
            for (due, id, cron) in &mut timers {
                if *due <= now {
                    *due = cron
                        .find_next_occurrence(&now, false)
                        .unwrap_or(DateTime::<chrono::Utc>::MAX_UTC.with_timezone(&Local));
                    scheduled(&app, id.clone(), "定时").await;
                }
            }
        }
    }
}

async fn scheduled(app: &App, id: String, source: &'static str) {
    if let Err(e) = start(app, id, source).await {
        let text = format!("{source}执行跳过 · {}", e.1);
        if let Err(e) = app.query(move |db| db.message("调度", &text)).await {
            eprintln!("{}", e.1)
        }
        app.changed();
    }
}

type Buffer = Arc<Mutex<String>>;
pub struct Job {
    cancel: watch::Sender<bool>,
    text: Buffer,
    progress: watch::Receiver<bool>,
}

impl Job {
    pub fn stop(&self) {
        self.cancel.send_replace(true);
    }
}

struct Execution {
    task: Task,
    system_commands: Vec<String>,
    root: PathBuf,
    env: BTreeMap<String, String>,
    masks: Vec<String>,
    output: Buffer,
    progress: watch::Sender<bool>,
}

async fn start(app: &App, id: String, source: &'static str) -> Api<i64> {
    sandbox::abi()?;
    let handle = app.clone();
    let (rid,run,stop)=app.query(move|db|{
        let task=db.config.tasks.iter().find(|t|t.id==id).context("任务不存在")?.clone();
        ensure!(task.enabled || source=="手动","任务已停用");
        files::check_task(&db.root,&task)?;
        if !task.parallel {
            let busy:bool=db.sql.query_row("SELECT EXISTS(SELECT 1 FROM logs.runs WHERE task=? AND status='running')",[&id],|r|r.get(0))?;
            ensure!(!busy,"{} 正在执行",task.name);
        }
        let (env,masks)=db.environment(&task)?;
        let mut jobs=handle.jobs.lock().unwrap();
        ensure!(jobs.len()<16,"已有 16 个任务运行中");
        db.sql.execute("INSERT INTO logs.runs(task,name,started,duration,status,source) VALUES(?,?,unixepoch(),0,'running',?)",(&id,&task.name,source))?;
        let rid=db.sql.last_insert_rowid();
        let (cancel,stop)=watch::channel(false);
        let (progress,rx)=watch::channel(false);
        let output=Buffer::default();
        jobs.insert(rid,Job{cancel,text:output.clone(),progress:rx});
        let system_commands = db.config.system_commands.clone();
        Ok((rid,Execution{task,system_commands,root:db.root.clone(),env,masks,output,progress},stop))
    }).await?;
    app.changed();
    tokio::spawn(finish(app.clone(), rid, run, stop, source));
    Ok(rid)
}

pub async fn run(State(app): State<App>, Path(id): Path<String>) -> Api {
    Ok(Json(json!({"id":start(&app,id,"手动").await?})))
}
pub async fn stop(State(app): State<App>, Path(id): Path<i64>) -> Api<StatusCode> {
    app.jobs
        .lock()
        .unwrap()
        .get(&id)
        .ok_or_else(|| Error(StatusCode::NOT_FOUND, "任务已结束".into()))?
        .stop();
    Ok(StatusCode::NO_CONTENT)
}

pub async fn output(
    State(app): State<App>,
    Extension(user): Extension<auth::User>,
    Path(id): Path<i64>,
) -> Api<Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>> {
    let live = app
        .jobs
        .lock()
        .unwrap()
        .get(&id)
        .map(|j| (j.text.clone(), j.progress.clone()));
    let (text, rx) = if let Some(live) = live {
        live
    } else {
        let text = app
            .query(move |db| {
                let bytes: Option<Vec<u8>> =
                    db.sql
                        .query_row("SELECT output FROM logs.runs WHERE id=?", [id], |r| {
                            r.get(0)
                        })?;
                let mut text = String::new();
                if let Some(blob) = bytes {
                    ZlibDecoder::new(&blob[..])
                        .take((MAX_LOG + 1024) as u64)
                        .read_to_string(&mut text)?;
                } else {
                    text.push_str("[执行输出未保存]");
                }
                Ok(text)
            })
            .await?;
        (Arc::new(Mutex::new(text)), watch::channel(true).1)
    };
    let mut offset = 0;
    let stream = WatchStream::new(rx)
        .take_while(move |_| user.valid())
        .map(move |finished| {
            let log = text.lock().unwrap();
            let data = json!({"append":&log[offset..],"done":finished});
            offset = log.len();
            Ok(Event::default().data(data.to_string()))
        });
    Ok(Sse::new(stream).keep_alive(Default::default()))
}

pub(crate) struct Group(pub i32);
impl Drop for Group {
    fn drop(&mut self) {
        // The script owns a separate process group, including children holding the output pipe.
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}

fn redact(pending: &mut Vec<u8>, masks: &[String], finished: bool) -> String {
    let valid = match std::str::from_utf8(pending) {
        Err(e) if !finished && e.error_len().is_none() => e.valid_up_to(),
        _ => pending.len(),
    };
    let mut text = String::from_utf8_lossy(&pending[..valid]).into_owned();
    pending.drain(..valid);
    for value in masks {
        // Environment values cannot contain NUL. A later match must not expand a mask.
        if text.contains(value) {
            text = text.replace(value, "\0");
        }
        if !finished {
            let max = value.len().saturating_sub(1).min(text.len());
            if let Some(n) = (1..=max)
                .rev()
                .find(|&n| text.as_bytes().ends_with(&value.as_bytes()[..n]))
            {
                let split = text.len() - n;
                pending.splice(..0, text[split..].bytes());
                text.truncate(split);
            }
        }
    }
    if text.contains('\0') {
        text.replace('\0', "••••")
    } else {
        text
    }
}

fn task_command(data: &FilePath, file: Option<&FilePath>, command: &str) -> Result<Command> {
    if !command.trim().is_empty() {
        let mut shell = Command::new(sandbox::runtime("bash")?);
        shell.args(["--noprofile", "--norc", "-c", command, "sdeck"]);
        return Ok(shell);
    }
    let path = file.context("请选择文件或填写运行命令")?;
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut cmd = match ext.as_str() {
        "py" => {
            let python = data.join(crate::packages::python());
            let mut cmd = Command::new(if python.is_file() {
                python
            } else {
                sandbox::runtime("python3")?
            });
            cmd.args(["-u", "-B"]);
            cmd
        }
        "js" | "cjs" | "mjs" => Command::new(sandbox::runtime("node")?),
        "sh" | "bash" => Command::new(sandbox::runtime("bash")?),
        "jar" => {
            let mut cmd = Command::new(
                sandbox::runtime("java").context("请在启动安装中添加 default-jre-headless")?,
            );
            cmd.arg("-jar");
            cmd
        }
        _ => return Ok(Command::new(path)),
    };
    cmd.arg(path);
    Ok(cmd)
}

impl Execution {
    fn append(&self, line: &str) {
        let mut text = self.output.lock().unwrap();
        if text.len() >= MAX_LOG {
            return;
        }
        let remaining = MAX_LOG - text.len();
        text.push_str(&line[..line.floor_char_boundary(remaining.min(line.len()))]);
        if line.len() >= remaining {
            text.push_str("\n[日志已截断]");
        }
        self.progress.send_replace(false);
    }

    fn flush(&self, pending: &mut Vec<u8>, finished: bool) {
        let text = redact(pending, &self.masks, finished);
        if !text.is_empty() {
            self.append(&text);
        }
    }

    async fn execute(&self, data: &FilePath, command: &str) -> Result<bool> {
        let path = &self.task.path;
        let file = (!path.is_empty())
            .then(|| files::resolve(&self.root, path))
            .transpose()?;
        let mut cmd = task_command(data, file.as_deref(), command)?;
        let work = files::resolve(data, &format!("work/{}", self.task.id))?;
        std::fs::create_dir_all(&work)?;
        let dirs = self
            .task
            .read_dirs
            .iter()
            .map(|d| files::resolve(&self.root, d))
            .collect::<Result<Vec<_>>>()?;
        cmd.env_clear();
        let tmp = sandbox::apply(
            &mut cmd,
            data,
            &work,
            &self.root,
            file.as_deref(),
            &dirs,
            &self.system_commands,
        )
        .context("无法启用脚本隔离")?;
        if !self.task.cwd.is_empty() {
            let cwd = files::resolve(&work, &self.task.cwd)?;
            files::directory(&cwd, true)?;
            cmd.current_dir(cwd);
        }
        let (send, mut read) = pipe::pipe()?;
        let fd = send.into_blocking_fd()?;
        cmd.env("HOME", &work)
            .env("TMPDIR", tmp.as_ref().map_or(&work, |link| &link.0))
            .env("LANG", "C.UTF-8")
            .env("TZ", std::env::var("TZ").unwrap_or_else(|_| "UTC".into()))
            .env("NODE_PATH", data.join("node_modules"))
            .envs(&self.env)
            .env(
                "SDECK_FILE",
                file.as_deref().unwrap_or_else(|| FilePath::new("")),
            )
            .args(&self.task.args)
            .stdin(Stdio::null())
            .stdout(fd.try_clone()?)
            .stderr(fd)
            .kill_on_drop(true)
            .process_group(0);
        let mut child = cmd.spawn().context("无法在隔离环境中启动脚本")?;
        drop(cmd);
        let group = Group(child.id().unwrap() as i32);
        let mut buf = [0u8; 8192];
        let mut pending = Vec::new();
        let mut last = Instant::now();
        let mut received = 0;
        let mut eof = false;
        let mut unflushed = false;
        let status = loop {
            tokio::select! {
                result=child.wait()=>break result?,
                n=read.read(&mut buf),if !eof=>{
                    let n=n?;
                    if n==0{eof=true;continue}
                    if received<MAX_LOG {
                        pending.extend_from_slice(&buf[..n]);
                        received+=n;
                        unflushed=true;
                        if last.elapsed()>=Duration::from_millis(100)||pending.len()>=65536 {
                            self.flush(&mut pending,false);
                            last=Instant::now();
                            unflushed=false;
                        }
                    }
                }
                _=sleep(Duration::from_millis(100)),if unflushed=>{
                    unflushed=false;
                    self.flush(&mut pending,false);
                }
            }
        };
        drop(group);
        while received < MAX_LOG {
            let Ok(n) = read.try_read(&mut buf) else {
                break;
            };
            if n == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..n]);
            received += n;
        }
        self.flush(&mut pending, received < MAX_LOG);
        if !status.success() {
            self.append(&format!("\n[{status}]\n"));
        }
        Ok(status.success())
    }

    async fn attempt(&self, data: &FilePath) -> Result<bool> {
        let t = &self.task;
        let mut ok = t.before.trim().is_empty() || self.execute(data, &t.before).await?;
        if ok {
            ok = self.execute(data, &t.command).await?;
        }
        if !t.after.trim().is_empty() {
            ok &= self.execute(data, &t.after).await?;
        }
        Ok(ok)
    }

    async fn perform(&self, data: &FilePath, source: &str) -> &'static str {
        let t = &self.task;
        if t.jitter > 0 && source != "手动" {
            sleep(Duration::from_secs(
                u64::from_ne_bytes(auth::random()) % (t.jitter + 1),
            ))
            .await;
        }
        let mut status = "failure";
        for i in 0..=t.retries {
            if i > 0 {
                self.append(&format!("\n[第 {i} 次重试]\n"));
                sleep(Duration::from_secs(t.interval)).await;
            }
            let result = if t.timeout == 0 {
                Ok(self.attempt(data).await)
            } else {
                tokio::time::timeout(Duration::from_secs(t.timeout), self.attempt(data)).await
            };
            status = match result {
                Ok(Ok(true)) => return "success",
                Ok(Ok(false)) => "failure",
                Ok(Err(e)) => {
                    self.append(&format!("\n[{e:#}]\n"));
                    "failure"
                }
                Err(_) => {
                    self.append("\n[执行超时]\n");
                    "timeout"
                }
            };
        }
        status
    }
}

async fn finish(app: App, id: i64, exec: Execution, mut stop: watch::Receiver<bool>, source: &str) {
    let start = Instant::now();
    let status = tokio::select! {
        biased;
        _=stop.changed()=>{exec.append("\n[已停止]\n");"stopped"},
        status=exec.perform(&app.data,source)=>status,
    };
    let ms = start.elapsed().as_millis() as i64;
    exec.progress.send_replace(true);
    drop(exec.progress);
    let text = exec.output.clone();
    let task = exec.task.clone();
    let result = app
        .query(move |db| {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
            let log = text.lock().unwrap();
            encoder.write_all(log.as_bytes())?;
            let blob = encoder.finish()?;
            db.finish_run(id, &task, ms, status, &blob)?;
            let mut notices = vec![];
            for ch in db.config.channels.iter().filter(|ch| {
                ch.enabled
                    && (ch.trigger == "all" || (ch.trigger == "success") == (status == "success"))
                    && (ch.tasks.is_empty() || ch.tasks.contains(&task.id))
                    && log.contains(&ch.filter)
            }) {
                let url = db
                    .key
                    .open(&format!("url:{}", ch.id), ch.url.as_deref().unwrap())?;
                let body = ch
                    .template
                    .replace("{name}", &task.name)
                    .replace("{status}", status)
                    .replace("{duration}", &ms.to_string())
                    .replace(
                        "{log}",
                        &log[..log.floor_char_boundary(3000.min(log.len()))],
                    );
                notices.push((ch.clone(), url, body));
            }
            Ok(notices)
        })
        .await;
    app.jobs.lock().unwrap().remove(&id);
    app.changed();
    match result {
        Ok(notices) => {
            for (channel, url, body) in notices {
                let _ = deliver(&app, channel, url, &body).await;
            }
        }
        Err(e) => eprintln!("保存执行记录 {id} 失败 {}", e.1),
    }
}

async fn deliver(app: &App, channel: Channel, url: String, body: &str) -> Api<StatusCode> {
    let request = app.http.post(url);
    let req = match channel.kind {
        ChannelKind::Wecom => request.json(&json!({"msgtype":"text","text":{"content":body}})),
        ChannelKind::Webhook => request.json(&json!({"text":body})),
    };
    let ok = req.send().await.is_ok_and(|r| r.status().is_success());
    let result = if ok { "已发送" } else { "发送失败" };
    app.query(move |db| db.message("通知", &format!("{} · {result}", channel.name)))
        .await?;
    app.changed();
    if ok {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Error(StatusCode::BAD_GATEWAY, "通知发送失败".into()))
    }
}

pub async fn test_notice(State(app): State<App>, Path(id): Path<String>) -> Api<StatusCode> {
    let (ch, url) = app
        .query(move |db| {
            let ch = db
                .config
                .channels
                .iter()
                .find(|c| c.id == id)
                .context("渠道不存在")?;
            let url = db
                .key
                .open(&format!("url:{id}"), ch.url.as_deref().unwrap())?;
            Ok((ch.clone(), url))
        })
        .await?;
    deliver(&app, ch, url, "SDeck · 通知测试").await
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn custom_command_keeps_filename_and_arguments_literal() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        std::fs::create_dir(&dir)?;
        let file = dir.join("one $(echo X).sh");
        std::fs::write(&file, "echo ok")?;
        let mut cmd = task_command(&dir, Some(&file), r#"printf '%s\n' "$SDECK_FILE" "$@""#)?;
        let arg = "two words; $(echo X)";
        let result = cmd
            .env_clear()
            .env("SDECK_FILE", &file)
            .arg(arg)
            .current_dir(&dir)
            .output()
            .await?;
        assert!(result.status.success());
        assert_eq!(
            String::from_utf8(result.stdout)?,
            format!("{}\n{arg}\n", file.display())
        );
        let auto = task_command(&dir, Some(&file), "")?;
        assert!(FilePath::new(auto.as_std().get_program()).ends_with("bash"));
        assert_eq!(auto.as_std().get_args().last(), Some(file.as_os_str()));
        assert!(task_command(&dir, None, " ").is_err());
        assert!(task_command(&dir, None, "echo ok").is_ok());
        let binary = dir.join("linux-arm64");
        let direct = task_command(&dir, Some(&binary), "")?;
        assert_eq!(direct.as_std().get_program(), binary.as_os_str());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn supported_triggers() {
        assert!(parse("").unwrap().is_none());
        assert!(parse("@startup").unwrap().is_none());
        for expression in ["0 9 * * 1-5", "*/15 * * * * *", "@daily"] {
            assert!(parse(expression).unwrap().is_some());
        }
        assert!(parse("99 * * * *").is_err());
    }

    #[tokio::test]
    async fn before_and_after_commands_share_the_task_context() -> Result<()> {
        use std::fs;
        if sandbox::abi().is_err() {
            return Ok(());
        }
        let data =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let root = data.join("scripts");
        let project = root.join("project");
        fs::create_dir_all(&project)?;
        fs::write(project.join("main.sh"), "echo main >> trace")?;
        let mut run = Execution {
            task: serde_json::from_value(json!({
                "id":"test", "name":"test", "path":"project/main.sh", "cron":"",
                "enabled":true, "parallel":false, "pinned":false, "note":"",
                "timeout":5, "retries":0, "interval":0, "jitter":0, "keep":0, "cwd":"",
                "args":["a b; $(echo c)"],
                "before":"test -f \"$SDECK_FILE\" || exit 1\necho \"$VAR\" > trace",
                "after":"echo \"$@\" >> trace"
            }))?,
            system_commands: sandbox::default_commands(),
            root,
            env: BTreeMap::from([("VAR".into(), "before".into())]),
            masks: vec![],
            output: Buffer::default(),
            progress: watch::channel(false).0,
        };
        files::check_task(&run.root, &run.task)?;
        let trace = project.join("trace");
        assert!(run.attempt(&data).await?);
        assert_eq!(
            fs::read_to_string(&trace)?,
            "before\nmain\na b; $(echo c)\n"
        );
        run.task.before = "echo failed > trace; exit 1".into();
        assert!(!run.attempt(&data).await?);
        assert_eq!(fs::read_to_string(&trace)?, "failed\na b; $(echo c)\n");
        run.task.before = " \n".into();
        run.task.after = "exit 2".into();
        assert!(!run.attempt(&data).await?);
        assert_eq!(
            fs::read_to_string(&trace)?,
            "failed\na b; $(echo c)\nmain\n"
        );
        run.task.before = "/usr/bin/printf before > trace".into();
        run.task.after = "/usr/bin/printf after >> trace".into();
        run.system_commands.clear();
        assert!(!run.attempt(&data).await?);
        assert_eq!(fs::read_to_string(&trace)?, "");
        run.system_commands.push("printf".into());
        assert!(run.attempt(&data).await?);
        assert_eq!(fs::read_to_string(trace)?, "beforemain\nafter");
        fs::remove_dir_all(data)?;
        Ok(())
    }

    #[tokio::test]
    async fn system_command_permissions_are_shared_across_runtimes() -> Result<()> {
        use std::fs;
        if sandbox::abi().is_err() {
            return Ok(());
        }
        let data =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let work = data.join("work");
        fs::create_dir_all(&work)?;
        for (name, flag, code) in [
            ("bash", "-c", "exec /usr/bin/printf ok"),
            (
                "python3",
                "-c",
                "import subprocess; subprocess.run(['/usr/bin/printf','ok'], check=True)",
            ),
            (
                "node",
                "-e",
                "require('node:child_process').execFileSync('/usr/bin/printf',['ok'],{stdio:'inherit'})",
            ),
        ] {
            let Ok(runtime) = sandbox::runtime(name) else {
                continue;
            };
            for (commands, allowed) in [
                (sandbox::default_commands(), true),
                (vec!["printf".into(), "sdeck-missing-command".into()], true),
                (vec!["/usr/bin/printf".into()], true),
                (vec!["/usr/bin/cat".into()], false),
                (vec![], false),
            ] {
                let mut cmd = Command::new(&runtime);
                cmd.env_clear().args([flag, code]);
                let _tmp = sandbox::apply(&mut cmd, &data, &work, &data, None, &[], &commands)?;
                let out = cmd.output().await?;
                assert_eq!(
                    out.status.success(),
                    allowed,
                    "{name} {commands:?}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert_eq!(out.stdout, if allowed { "ok" } else { "" }.as_bytes());
            }
        }
        fs::remove_dir_all(data)?;
        Ok(())
    }

    #[test]
    fn split_variable_never_reaches_live_output() {
        let input = "start◈abc密码123◈end".as_bytes();
        let masks = vec!["abc密码123".into(), "abc".into(), "•".into()];
        for split in 0..input.len() {
            let mut buf = input[..split].to_vec();
            let mut log = redact(&mut buf, &masks, false);
            buf.extend_from_slice(&input[split..]);
            log.push_str(&redact(&mut buf, &masks, true));
            assert_eq!(log, "start◈••••◈end");
        }
    }

    #[tokio::test]
    async fn nested_script_runs_in_its_own_writable_tree() -> Result<()> {
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };
        let data =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let work = data.join("work");
        let root = data.join("scripts");
        let project = root.join("group/app");
        let file = project.join("main.sh");
        let helper = project.join("bin/helper");
        fs::create_dir_all(&work)?;
        fs::create_dir_all(project.join("bin"))?;
        fs::create_dir(root.join("group/other"))?;
        fs::create_dir(root.join("shared"))?;
        for path in ["group/private", "group/other/secret", "shared/input"] {
            fs::write(root.join(path), "value\n")?;
        }
        symlink("../private", project.join("link"))?;
        fs::write(
            &helper,
            "#!/usr/bin/env bash\nread value < state; echo \"$value\" > bin/result\n",
        )?;
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700))?;
        fs::write(
            &file,
            r#"
            set -eu
            read value < ../../shared/input
            echo "$value" > state
            ./bin/helper
            for f in ../private ../other/secret link; do
                if read denied < "$f"; then exit 1; fi
                if echo bad > "$f"; then exit 2; fi
            done
            if echo bad > ../../shared/input; then exit 3; fi
            exit 0
        "#,
        )?;
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(&file).env_clear();
        let result = sandbox::apply(
            &mut cmd,
            &data,
            &work,
            &root,
            Some(&file),
            &[root.join("shared")],
            &sandbox::default_commands(),
        );
        if sandbox::abi().is_ok() {
            result?;
            let output = cmd.output().await?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(fs::read_to_string(project.join("bin/result"))?, "value\n");
        } else {
            assert!(result.is_err());
        }
        fs::remove_dir_all(data)?;
        Ok(())
    }

    #[tokio::test]
    async fn system_chromium_can_start_without_detaching_or_following_private_links() -> Result<()>
    {
        use std::fs;
        if !sandbox::system_chromium() || sandbox::abi().is_err() {
            return Ok(());
        }
        let data =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let root = data.join("scripts");
        let file = root.join("project/main.py");
        let work = data.join("work").join("x".repeat(64));
        fs::create_dir_all(&work)?;
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(data.join("key"), "private")?;
        fs::write(
            &file,
            r#"
import os, socket, subprocess
group = os.getpgrp()
os.setsid()
assert os.getpgrp() == group
os.symlink("../../key", "SingletonLock")
try:
    open("SingletonLock")
except PermissionError:
    pass
else:
    raise AssertionError("private file readable")
with socket.socket(socket.AF_UNIX) as sock:
    sock.bind(os.environ["TMPDIR"] + "/SingletonSocket")
subprocess.run(["/usr/bin/chromium", "--version"], check=True)
"#,
        )?;
        let mut cmd = task_command(&data, Some(&file), "")?;
        cmd.env_clear();
        let tmp = sandbox::apply(
            &mut cmd,
            &data,
            &work,
            &root,
            Some(&file),
            &[],
            &sandbox::default_commands(),
        )?
        .unwrap();
        let out = cmd
            .env("HOME", &work)
            .env("TMPDIR", &tmp.0)
            .output()
            .await?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(work.join("SingletonSocket").exists());
        fs::remove_dir_all(data)?;
        Ok(())
    }

    #[tokio::test]
    async fn script_and_children_have_a_private_work_directory() -> Result<()> {
        use std::fs;
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let work = dir.join("work");
        let common = dir.join("common");
        let browsers = dir.join("browsers");
        let source = dir.join("script");
        fs::create_dir_all(&work)?;
        fs::create_dir(&common)?;
        fs::create_dir(&browsers)?;
        fs::write(browsers.join("browser"), "ready\n")?;
        fs::write(&source, "own\n")?;
        fs::write(common.join("input"), "shared\n")?;
        for f in ["other", "key", "sdeck.db"] {
            fs::write(dir.join(f), "private\n")?;
        }
        let mut cmd = Command::new("/bin/sh");
        cmd.env_clear().arg("-c").arg(
            r#"
            set -eu
            read own < ../script
            read shared < ../common/input
            read installed < "$PLAYWRIGHT_BROWSERS_PATH/browser"
            [ "$installed" = ready ]
            echo "$own $shared" > result
            set -- /proc/self/fd/*
            [ -L "$1" ]
            for f in ../other ../key ../sdeck.db /proc/self/environ /proc/self/cmdline /proc/self/maps; do
                if true < "$f"; then exit 1; fi
                if /bin/sh -c 'true < "$1"' child "$f"; then exit 2; fi
            done
            for f in ../script ../common/input ../other ../browsers/browser; do
                if echo bad > "$f"; then exit 3; fi
            done
            exit 0
        "#,
        );
        let result = sandbox::apply(
            &mut cmd,
            &dir,
            &work,
            &dir,
            Some(&source),
            &[common],
            &sandbox::default_commands(),
        );
        if sandbox::abi().is_ok() {
            result?;
            let out = cmd.output().await?;
            assert!(
                out.status.success(),
                "{:?} {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(fs::read_to_string(work.join("result"))?, "own shared\n");
            assert_eq!(fs::read_to_string(&source)?, "own\n");
        } else {
            assert!(result.is_err());
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}

pub(crate) mod sandbox {
    use anyhow::{Context, Result, ensure};
    use std::{
        fs::OpenOptions,
        io,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::fs::{OpenOptionsExt, PermissionsExt},
        },
        path::{Path, PathBuf},
    };
    use tokio::process::Command;

    const EXEC: u64 = 1;
    const WRITE: u64 = 1 << 1;
    const READ: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const TREE: u64 = READ | READ_DIR;
    const MAKE_SOCK: u64 = 1 << 9;
    const MAKE_SYM: u64 = 1 << 12;
    const TRUNCATE: u64 = 1 << 14;
    const WORK: u64 =
        TREE | WRITE | TRUNCATE | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8) | (1 << 13);
    const BIN_DIRS: [&str; 3] = ["/usr/local/bin", "/usr/bin", "/bin"];

    pub fn default_commands() -> Vec<String> {
        vec!["/usr/bin".into(), "/usr/local/bin".into()]
    }

    pub fn valid_command(entry: &str) -> bool {
        if BIN_DIRS.contains(&entry) {
            return true;
        }
        let name = match entry.rsplit_once('/') {
            Some((dir, name)) if BIN_DIRS.contains(&dir) => name,
            Some(_) => return false,
            None => entry,
        };
        !matches!(name, "" | "." | "..")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
    }

    #[repr(C, packed)]
    struct PathRule {
        access: u64,
        fd: libc::c_int,
    }

    pub fn abi() -> Result<i64> {
        let version = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0, 0, 1) };
        ensure!(
            version >= 3,
            "需要 Linux Landlock ABI 3 或更高版本，请检查内核及容器安全策略"
        );
        Ok(version)
    }

    struct Rules(OwnedFd);
    impl Rules {
        fn new(version: i64) -> io::Result<Self> {
            let fs = match version {
                3 | 4 => (1u64 << 15) - 1,
                5..=8 => (1u64 << 16) - 1,
                _ => (1u64 << 17) - 1,
            };
            // ABI 6 adds the abstract UNIX socket and signal scopes.
            let attr = [fs, 0, 3];
            let len: usize = if version >= 6 { 24 } else { 8 };
            let fd =
                unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, attr.as_ptr(), len, 0) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(unsafe { OwnedFd::from_raw_fd(fd as i32) }))
        }

        fn allow(&self, path: &Path, access: u64) -> io::Result<()> {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
                .open(path)?;
            self.add(file, access)
        }

        fn allow_task_path(&self, path: &Path, access: u64) -> io::Result<()> {
            self.add(crate::files::open_no_links(path, libc::O_PATH)?, access)
        }

        fn allow_command(&self, entry: &str, data: &Path) -> Result<()> {
            let dir = BIN_DIRS.contains(&entry);
            let path = if entry.starts_with('/') {
                PathBuf::from(entry)
            } else {
                let Some(path) = BIN_DIRS
                    .iter()
                    .map(|d| Path::new(d).join(entry))
                    .find(|p| p.is_file())
                else {
                    return Ok(());
                };
                path
            };
            let real = match path.canonicalize() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                result => result?,
            };
            if dir {
                ensure!(
                    BIN_DIRS.iter().any(|d| real == Path::new(d)) && !data.starts_with(&real),
                    "系统命令目录无效或与数据目录重叠：{entry}"
                );
            } else if !BIN_DIRS.iter().any(|d| real.starts_with(d)) {
                return Ok(());
            }
            ensure!(!real.starts_with(data), "系统命令与数据目录重叠：{entry}");
            let file = crate::files::open_no_links(&real, libc::O_PATH)?;
            let meta = file.metadata()?;
            if (dir && meta.is_dir())
                || (!dir && meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            {
                self.add(file, READ | EXEC)?;
            }
            Ok(())
        }

        fn add(&self, file: std::fs::File, access: u64) -> io::Result<()> {
            let rule = PathRule {
                access,
                fd: file.as_raw_fd(),
            };
            if unsafe {
                libc::syscall(libc::SYS_landlock_add_rule, self.0.as_raw_fd(), 1, &rule, 0)
            } < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    // Landlock does not cover ownership, mode and timestamp changes.
    fn filter(version: i64, chromium: bool) -> Vec<libc::sock_filter> {
        use libc::*;
        #[cfg(target_arch = "x86_64")]
        const ARCH: u32 = 0xc000003e;
        #[cfg(target_arch = "aarch64")]
        const ARCH: u32 = 0xc00000b7;
        const FCHMODAT2: c_long = 452;
        const SETXATTRAT: c_long = 463;
        const REMOVEXATTRAT: c_long = 466;
        let denied = [
            SYS_fchmod,
            SYS_fchmodat,
            FCHMODAT2,
            SYS_fchown,
            SYS_fchownat,
            SYS_utimensat,
            SYS_setxattr,
            SYS_lsetxattr,
            SYS_fsetxattr,
            SETXATTRAT,
            SYS_removexattr,
            SYS_lremovexattr,
            SYS_fremovexattr,
            REMOVEXATTRAT,
            SYS_ptrace,
            SYS_process_vm_readv,
            SYS_process_vm_writev,
            SYS_pidfd_getfd,
            SYS_io_uring_setup,
            SYS_setpgid,
            #[cfg(target_arch = "x86_64")]
            SYS_chmod,
            #[cfg(target_arch = "x86_64")]
            SYS_chown,
            #[cfg(target_arch = "x86_64")]
            SYS_lchown,
            #[cfg(target_arch = "x86_64")]
            SYS_utime,
            #[cfg(target_arch = "x86_64")]
            SYS_utimes,
            #[cfg(target_arch = "x86_64")]
            SYS_futimesat,
        ];
        let op = |code: u32, jt, jf, k| sock_filter {
            code: code as u16,
            jt,
            jf,
            k,
        };
        let reject = op(BPF_RET, 0, 0, SECCOMP_RET_ERRNO | EPERM as u32);
        let mut program = vec![
            op(BPF_LD | BPF_W | BPF_ABS, 0, 0, 4),
            op(BPF_JMP | BPF_JEQ | BPF_K, 1, 0, ARCH),
            reject,
            op(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0),
            op(BPF_JMP | BPF_JGE | BPF_K, 0, 1, 0x40000000),
            reject,
            op(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, SYS_setsid as u32),
            // Crashpad requires success, but the child must stay in the task's process group.
            if chromium {
                op(BPF_RET, 0, 0, SECCOMP_RET_ERRNO)
            } else {
                reject
            },
        ];
        let signals = [
            SYS_kill,
            SYS_tkill,
            SYS_tgkill,
            SYS_pidfd_send_signal,
            SYS_rt_sigqueueinfo,
            SYS_rt_tgsigqueueinfo,
        ];
        for &nr in denied.iter().chain(signals.iter().filter(|_| version < 6)) {
            program.push(op(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, nr as u32));
            program.push(reject);
        }
        program.push(op(BPF_RET, 0, 0, SECCOMP_RET_ALLOW));
        program
    }

    pub fn runtime(name: &str) -> Result<PathBuf> {
        let path = std::env::var_os("PATH").context("未配置 PATH")?;
        std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .map(|p| p.join(name))
            .find(|p| p.is_file())
            .with_context(|| format!("找不到 {name}"))
    }

    pub fn system_chromium() -> bool {
        Path::new("/usr/bin/chromium").is_file()
            && Path::new("/usr/lib/chromium/chromium").is_file()
    }

    pub fn apply(
        cmd: &mut Command,
        data: &Path,
        work: &Path,
        root: &Path,
        script: Option<&Path>,
        dirs: &[PathBuf],
        system_commands: &[String],
    ) -> Result<Option<crate::files::Staged>> {
        let project = script.and_then(Path::parent).filter(|&dir| dir != root);
        cmd.current_dir(project.unwrap_or(work));
        let version = abi()?;
        let rules = Rules::new(version)?;
        let chromium = system_chromium();
        let writable = if chromium { WORK | MAKE_SYM } else { WORK };
        let program = Path::new(cmd.as_std().get_program());
        if Some(program) != script {
            rules.allow(program, READ | EXEC)?;
        }
        if let Some(dir) = project {
            rules.allow_task_path(dir, writable | EXEC)?;
        } else if let Some(file) = script {
            rules.allow_task_path(file, READ | EXEC)?;
        }
        let mut search = vec![data.join(crate::packages::venv()).join("bin")];
        search.extend(BIN_DIRS.map(PathBuf::from));
        for entry in system_commands {
            rules.allow_command(entry, data)?;
        }
        let java = runtime("java");
        let runtimes = ["bash", "node", "python3"].map(runtime);
        for path in runtimes.iter().chain([&java]).flatten() {
            rules.allow(path, READ | EXEC)?;
            let dir = path.parent().unwrap();
            if !search.iter().any(|p| p == dir) {
                search.push(dir.to_owned());
            }
        }
        if chromium {
            rules.allow(Path::new("/proc/cpuinfo"), READ)?;
            let config = Path::new("/etc/chromium.d");
            if config.is_dir() {
                ensure!(
                    !data.starts_with(config),
                    "数据目录与 Chromium 配置目录重叠"
                );
                rules.allow(config, TREE)?;
            }
        }
        rules.allow_task_path(work, if chromium { writable | MAKE_SOCK } else { WORK })?;
        for path in dirs {
            rules.allow_task_path(path, TREE)?;
        }
        for name in [
            "/usr/lib",
            "/usr/lib64",
            "/usr/local/lib",
            "/usr/share/zoneinfo",
            "/usr/share/ca-certificates",
            "/etc/ssl/certs",
        ] {
            let path = Path::new(name);
            if path.is_dir() {
                ensure!(!data.starts_with(path), "数据目录与系统运行库重叠");
                rules.allow(path, TREE | EXEC)?;
            }
        }
        for name in [
            "/etc/fonts",
            "/usr/share/fonts",
            "/usr/share/fontconfig",
            "/var/cache/fontconfig",
        ] {
            let path = Path::new(name);
            if path.is_dir() {
                ensure!(!data.starts_with(path), "数据目录与字体目录重叠");
                rules.allow(path, TREE)?;
            }
        }
        if let Ok(java) = java
            && let Ok(real) = java.canonicalize()
            && let Some(home) = real.parent().and_then(Path::parent)
        {
            for sub in ["lib", "conf"] {
                let path = home.join(sub);
                if path.is_dir() {
                    ensure!(!data.starts_with(&path), "数据目录与 Java 运行库重叠");
                    rules.allow(&path, TREE | EXEC)?;
                }
            }
            if home.starts_with("/usr/lib/jvm")
                && let Some((jdk, _)) = home
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|s| s.rsplit_once('-'))
                && jdk.starts_with("java-")
            {
                let config = Path::new("/etc").join(jdk);
                if config.is_dir() {
                    ensure!(!data.starts_with(&config), "数据目录与 Java 配置目录重叠");
                    rules.allow(&config, TREE)?;
                }
            }
        }
        for name in [
            "/etc/ld.so.cache",
            "/etc/localtime",
            "/etc/hosts",
            "/etc/host.conf",
            "/etc/resolv.conf",
            "/etc/nsswitch.conf",
            "/etc/gai.conf",
            "/etc/ssl/openssl.cnf",
            "/etc/os-release",
            "/dev/urandom",
            "/dev/random",
        ] {
            let path = Path::new(name);
            if path.try_exists()? {
                rules.allow(path, READ)?;
            }
        }
        rules.allow(Path::new("/proc"), READ_DIR)?;
        rules.allow(Path::new("/dev/null"), READ | WRITE)?;
        let manifest = data.join("package.json");
        if manifest.is_file() {
            ensure!(!manifest.is_symlink(), "依赖清单不能是符号链接");
            rules.allow(&manifest, READ)?;
        }
        let browsers = data.join("browsers");
        cmd.env("PLAYWRIGHT_BROWSERS_PATH", &browsers);
        for path in [
            data.join("node_modules"),
            data.join(crate::packages::venv()),
            browsers,
        ] {
            if path.is_dir() {
                ensure!(!path.is_symlink(), "依赖根目录不能是符号链接");
                rules.allow(&path, TREE | EXEC)?;
            }
        }
        cmd.env("PATH", std::env::join_paths(search)?);
        let mut program = filter(version, chromium);
        // No allocation or locking is permitted between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                let header = [0x20080522u32, 0];
                let caps = [0u32; 6];
                let filter = libc::sock_fprog {
                    len: program.len() as u16,
                    filter: program.as_mut_ptr(),
                };
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                    || libc::syscall(libc::SYS_capset, header.as_ptr(), caps.as_ptr()) < 0
                    || libc::syscall(
                        libc::SYS_close_range,
                        3u32,
                        u32::MAX,
                        libc::CLOSE_RANGE_CLOEXEC,
                    ) < 0
                    || libc::syscall(libc::SYS_landlock_restrict_self, rules.0.as_raw_fd(), 0) < 0
                    || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &filter) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        // Chromium binds a pathname socket in TMPDIR. Linux sun_path has 108 bytes including NUL.
        if chromium
            && work.as_os_str().len() + "/org.chromium.Chromium.XXXXXX/SingletonSocket".len() >= 108
        {
            let link = PathBuf::from(format!(
                "/tmp/sdeck-{:x}",
                u128::from_ne_bytes(crate::auth::random())
            ));
            std::os::unix::fs::symlink(work, &link)?;
            return Ok(Some(crate::files::Staged(link)));
        }
        Ok(None)
    }
}
