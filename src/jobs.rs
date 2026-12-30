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
    root: PathBuf,
    env: BTreeMap<String, String>,
    masks: Vec<String>,
    output: Buffer,
    progress: watch::Sender<bool>,
}

async fn start(app: &App, id: String, source: &'static str) -> Api<i64> {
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
        Ok((rid,Execution{task,root:db.root.clone(),env,masks,output,progress},stop))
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

fn runtime(name: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").context("未配置 PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .with_context(|| format!("找不到 {name}"))
}

fn task_command(data: &FilePath, file: Option<&FilePath>, command: &str) -> Result<Command> {
    if !command.trim().is_empty() {
        let mut shell = Command::new(runtime("bash")?);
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
                runtime("python3")?
            });
            cmd.args(["-u", "-B"]);
            cmd
        }
        "js" | "cjs" | "mjs" => Command::new(runtime("node")?),
        "sh" | "bash" => Command::new(runtime("bash")?),
        "jar" => {
            let mut cmd =
                Command::new(runtime("java").context("请在启动安装中添加 default-jre-headless")?);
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
        let task = task_command(data, file.as_deref(), command)?;
        let mut cmd = crate::runner::command(&task);
        let work = files::resolve(data, &format!("work/{}", self.task.id))?;
        files::directory(&work, true)?;
        let cwd = if self.task.cwd.is_empty() {
            file.as_deref()
                .and_then(FilePath::parent)
                .filter(|dir| *dir != self.root)
                .unwrap_or(&work)
                .to_owned()
        } else {
            let cwd = files::resolve(&work, &self.task.cwd)?;
            files::directory(&cwd, true)?;
            cwd
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        let search = [
            data.join(crate::packages::venv()).join("bin"),
            data.join("node_modules/.bin"),
        ]
        .into_iter()
        .chain(std::env::split_paths(&path).filter(|dir| dir.is_absolute()));
        cmd.current_dir(cwd)
            .env("PATH", std::env::join_paths(search)?)
            .env("PLAYWRIGHT_BROWSERS_PATH", data.join("browsers"));
        let (send, mut read) = pipe::pipe()?;
        let fd = send.into_blocking_fd()?;
        cmd.env("HOME", &work)
            .env("TMPDIR", "/tmp")
            .env("LANG", "C.UTF-8")
            .env("TZ", std::env::var("TZ").unwrap_or_else(|_| "UTC".into()))
            .env("NODE_PATH", data.join("node_modules"))
            .envs(&self.env)
            .env(
                "SDECK_FILE",
                file.as_deref().unwrap_or_else(|| FilePath::new("")),
            )
            .args(&self.task.args)
            .stdout(fd.try_clone()?)
            .stderr(fd);
        let mut child = cmd.spawn().context("无法切换到任务用户并启动脚本")?;
        drop(cmd);
        let _lifetime = child.stdin.take();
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
}
