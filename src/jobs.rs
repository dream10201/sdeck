use crate::{
    Api, App, Error, auth, files,
    store::{Channel, Task},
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
    convert::Infallible,
    io::{Read, Write},
    path::PathBuf,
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
    root: PathBuf,
    env: Vec<(String, String)>,
    secrets: Vec<String>,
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
        let mut env=vec![];
        let mut secrets=vec![];
        for v in db.config.variables.iter().filter(|v|v.enabled && (task.all_vars || task.vars.contains(&v.name))){
            let value=v.value.as_deref().context("变量值缺失")?;
            if v.secret {
                let plain=db.key.open(&v.name,value)?;
                secrets.push(plain.clone());
                env.push((v.name.clone(),plain));
            }else{env.push((v.name.clone(),value.to_owned()))}
        }
        secrets.sort_by_key(|s|std::cmp::Reverse(s.len()));
        let mut jobs=handle.jobs.lock().unwrap();
        ensure!(jobs.len()<16,"已有 16 个任务运行中");
        db.sql.execute("INSERT INTO logs.runs(task,name,started,duration,status,source) VALUES(?,?,unixepoch(),0,'running',?)",(&id,&task.name,source))?;
        let rid=db.sql.last_insert_rowid();
        let (cancel,stop)=watch::channel(false);
        let (progress,rx)=watch::channel(false);
        let output=Buffer::default();
        jobs.insert(rid,Job{cancel,text:output.clone(),progress:rx});
        Ok((rid,Execution{task,root:db.root.clone(),env,secrets,output,progress},stop))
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

struct Group(i32);
impl Drop for Group {
    fn drop(&mut self) {
        // The script owns a separate process group, including children holding the output pipe.
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}

fn redact(pending: &mut Vec<u8>, secrets: &[String], finished: bool) -> String {
    let valid = match std::str::from_utf8(pending) {
        Err(e) if !finished && e.error_len().is_none() => e.valid_up_to(),
        _ => pending.len(),
    };
    let mut text = String::from_utf8_lossy(&pending[..valid]).into_owned();
    for secret in secrets {
        if text.contains(secret) {
            text = text.replace(secret, "••••");
        }
    }
    pending.drain(..valid);
    if !finished {
        // A pipe read may end in the middle of a secret or a UTF-8 code point.
        let hold = secrets
            .iter()
            .filter_map(|s| {
                let max = s.len().saturating_sub(1).min(text.len());
                (1..=max)
                    .rev()
                    .find(|&n| text.as_bytes().ends_with(&s.as_bytes()[..n]))
            })
            .max()
            .unwrap_or(0);
        let split = text.len() - hold;
        pending.splice(..0, text[split..].bytes());
        text.truncate(split);
    }
    text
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
        let text = redact(pending, &self.secrets, finished);
        if !text.is_empty() {
            self.append(&text);
        }
    }

    async fn execute(&self, app: &App, path: &str, main: bool) -> Result<bool> {
        let file = files::resolve(&self.root, path)?;
        let env_python = app.data.join("venv/bin/python");
        let mut cmd = if path.ends_with(".py") {
            let mut p = if env_python.is_file() {
                Command::new(env_python)
            } else {
                Command::new("python3")
            };
            p.args(["-u", "-B"]);
            p
        } else {
            Command::new("node")
        };
        let cwd = if self.task.cwd.is_empty() {
            self.root.clone()
        } else {
            files::resolve(&self.root, &self.task.cwd)?
        };
        let (send, mut read) = pipe::pipe()?;
        let fd = send.into_blocking_fd()?;
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.root)
            .env("LANG", "C.UTF-8")
            .env("TZ", std::env::var("TZ").unwrap_or_else(|_| "UTC".into()))
            .env("NODE_PATH", app.data.join("node_modules"))
            .envs(self.env.iter().cloned())
            .arg(file)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(fd.try_clone()?)
            .stderr(fd)
            .kill_on_drop(true)
            .process_group(0);
        if main {
            cmd.args(&self.task.args);
        }
        let mut child = cmd.spawn().context("无法启动脚本")?;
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

    async fn attempt(&self, app: &App) -> Result<bool> {
        let mut ok =
            self.task.before.is_empty() || self.execute(app, &self.task.before, false).await?;
        if ok {
            ok = self.execute(app, &self.task.path, true).await?;
        }
        if !self.task.after.is_empty() {
            ok &= self.execute(app, &self.task.after, false).await?;
        }
        Ok(ok)
    }

    async fn perform(&self, app: &App, source: &str) -> &'static str {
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
                Ok(self.attempt(app).await)
            } else {
                tokio::time::timeout(Duration::from_secs(t.timeout), self.attempt(app)).await
            };
            status = match result {
                Ok(Ok(true)) => return "success",
                Ok(Ok(false)) => "failure",
                Ok(Err(e)) => {
                    self.append(&format!("\n[{e}]\n"));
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
        status=exec.perform(&app,source)=>status,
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
    let req = match channel.kind.as_str() {
        "feishu" => request.json(&json!({"msg_type":"text","content":{"text":body}})),
        "wecom" | "dingtalk" => request.json(&json!({"msgtype":"text","text":{"content":body}})),
        "telegram" => request.json(&json!({"chat_id":channel.target,"text":body})),
        "bark" => request.json(&json!({"title":"SDeck","body":body})),
        "gotify" => request.json(&json!({"title":"SDeck","message":body})),
        "serverchan" => request.form(&[("title", "SDeck"), ("desp", body)]),
        "pushplus" => request.json(&json!({"title":"SDeck","content":body})),
        "ntfy" => request.body(body.to_string()),
        _ => request.json(&json!({"text":body})),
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
    fn split_secret_never_reaches_live_output() {
        let input = "start◈abc密码123◈end".as_bytes();
        let secrets = vec!["abc密码123".into()];
        for split in 0..input.len() {
            let mut buf = input[..split].to_vec();
            let mut log = redact(&mut buf, &secrets, false);
            buf.extend_from_slice(&input[split..]);
            log.push_str(&redact(&mut buf, &secrets, true));
            assert_eq!(log, "start◈••••◈end");
        }
    }
}
