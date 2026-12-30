use crate::{Api, App, auth, files, jobs, packages};
use anyhow::{Context, Result, anyhow, ensure};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Query, State},
    http::StatusCode,
    http::header,
    response::IntoResponse,
};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chrono::Local;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub command: String,
    pub cron: String,
    pub enabled: bool,
    pub parallel: bool,
    pub pinned: bool,
    pub note: String,
    pub timeout: u64,
    pub retries: u32,
    pub interval: u64,
    pub jitter: u64,
    pub args: Vec<String>,
    #[serde(default)]
    pub vars: Vec<String>,
    pub before: String,
    pub after: String,
    pub cwd: String,
    #[serde(default)]
    pub read_dirs: Vec<String>,
    pub keep: u32,
}

impl Task {
    pub fn allows(&self, var: &Variable) -> bool {
        var.enabled && self.vars.contains(var.key())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    pub id: Option<String>,
    pub name: String,
    pub value: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub enabled: bool,
    pub note: String,
}

impl Variable {
    fn key(&self) -> &String {
        self.id.as_ref().unwrap_or(&self.name)
    }

    fn binding(&self) -> String {
        match &self.id {
            Some(id) => format!("var:{id}:{}", self.name),
            None => self.name.clone(),
        }
    }

    fn decrypt(&self, cipher: &Cipher) -> Result<String> {
        cipher.open(
            &self.binding(),
            self.value.as_deref().context("变量值缺失")?,
        )
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Webhook,
    Wecom,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub url: Option<String>,
    pub kind: ChannelKind,
    pub enabled: bool,
    pub trigger: String,
    pub tasks: Vec<String>,
    pub filter: String,
    pub template: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub tasks: Vec<Task>,
    pub variables: Vec<Variable>,
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub system_packages: Vec<String>,
    #[serde(default = "jobs::sandbox::default_commands")]
    pub system_commands: Vec<String>,
    #[serde(default)]
    pub install_script: String,
    #[serde(default)]
    pub install_script_confirmed: bool,
    pub install_proxy: Option<String>,
    pub session_hours: u64,
    pub page_size: u32,
    pub history_limit: u32,
    pub message_limit: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tasks: vec![],
            variables: vec![],
            system_packages: vec![],
            system_commands: jobs::sandbox::default_commands(),
            install_script: String::new(),
            install_script_confirmed: false,
            install_proxy: None,
            channels: vec![],
            session_hours: 168,
            page_size: 20,
            history_limit: 10000,
            message_limit: 500,
        }
    }
}

fn identifier(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn unique<'a>(items: impl Iterator<Item = &'a str>) -> bool {
    let mut names = HashSet::new();
    items
        .into_iter()
        .all(|s| !s.trim().is_empty() && s.trim() == s && s.len() <= 128 && names.insert(s))
}

impl Config {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=8760).contains(&self.session_hours)
                && (5..=200).contains(&self.page_size)
                && (1..=100000).contains(&self.history_limit)
                && (1..=10000).contains(&self.message_limit),
            "设置值超出范围"
        );
        ensure!(
            unique(self.tasks.iter().map(|t| t.id.as_str()))
                && unique(self.channels.iter().map(|c| c.id.as_str())),
            "名称或 ID 重复、为空或过长"
        );
        packages::validate_system(&self.system_packages)?;
        ensure!(
            self.system_commands.len() <= 128
                && unique(self.system_commands.iter().map(String::as_str)),
            "系统命令最多 128 项，每项 1–128 字节，不能重复"
        );
        for entry in &self.system_commands {
            ensure!(jobs::sandbox::valid_command(entry), "系统命令无效：{entry}");
        }
        ensure!(
            self.install_script.len() <= 16384 && !self.install_script.contains('\0'),
            "安装脚本不能包含空字符或超过 16 KiB"
        );
        let mut variable_ids = HashSet::new();
        for v in &self.variables {
            ensure!(
                identifier(v.key())
                    && variable_ids.insert(v.key())
                    && identifier(&v.name)
                    && !v.name.contains('-')
                    && !v.name.starts_with(|c: char| c.is_ascii_digit())
                    && v.tags.len() <= 64
                    && unique(v.tags.iter().map(String::as_str))
                    && v.tags
                        .iter()
                        .all(|tag| !tag.contains([',', '，']) && !tag.chars().any(char::is_control))
                    && v.value
                        .as_ref()
                        .is_some_and(|v| !v.contains('\0') && v.len() <= 90000),
                "变量 {} 无效或 ID 重复",
                v.name
            );
        }
        for t in &self.tasks {
            ensure!(
                identifier(&t.id)
                    && !t.name.trim().is_empty()
                    && t.name.len() <= 256
                    && (!t.path.is_empty() || !t.command.trim().is_empty())
                    && [&t.before, &t.command, &t.after]
                        .iter()
                        .all(|cmd| cmd.len() <= 16384 && !cmd.contains('\0'))
                    && t.timeout <= 604800
                    && t.retries <= 20
                    && t.interval <= 86400
                    && t.jitter <= 86400
                    && t.keep <= 100000
                    && t.args.iter().all(|a| !a.contains('\0'))
                    && unique(t.vars.iter().map(String::as_str))
                    && t.vars.iter().all(|id| variable_ids.contains(id)),
                "任务 {} 配置无效",
                t.name
            );
            if !t.path.is_empty() {
                files::validate(&t.path)?;
            }
            ensure!(
                t.read_dirs.len() <= 128 && unique(t.read_dirs.iter().map(String::as_str)),
                "只读目录重复或过多"
            );
            for dir in &t.read_dirs {
                files::validate(dir)?;
            }
            if !t.cwd.is_empty() {
                files::validate(&t.cwd)?;
            }
            jobs::parse(&t.cron)?;
        }
        for c in &self.channels {
            ensure!(
                identifier(&c.id)
                    && !c.name.trim().is_empty()
                    && c.url.is_some()
                    && matches!(c.trigger.as_str(), "all" | "success" | "failure")
                    && c.tasks
                        .iter()
                        .all(|id| self.tasks.iter().any(|t| &t.id == id)),
                "通知渠道无效"
            );
        }
        Ok(())
    }
}

pub struct Store {
    pub sql: Connection,
    pub config: Config,
    pub installs: packages::Installs,
    pub root: PathBuf,
    pub key: Cipher,
    revision: u64,
}

pub struct Cipher(LessSafeKey);
impl Cipher {
    fn load(data: &Path) -> Result<Self> {
        let path = data.join("key");
        if !path.try_exists()? {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            file.write_all(&auth::random::<32>())?;
            file.sync_all()?;
        }
        Ok(Self(LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &fs::read(path)?).map_err(|_| anyhow!("密钥文件无效"))?,
        )))
    }
    fn seal(&self, id: &str, value: &str) -> Result<String> {
        ensure!(
            !value.is_empty() && !value.contains('\0') && value.len() <= 65536,
            "加密内容为空或过长"
        );
        let nonce = auth::random::<12>();
        let mut bytes = value.as_bytes().to_vec();
        self.0
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(id),
                &mut bytes,
            )
            .map_err(|_| anyhow!("加密失败"))?;
        Ok(B64.encode([nonce.as_slice(), &bytes].concat()))
    }
    pub fn open(&self, id: &str, value: &str) -> Result<String> {
        let err = || anyhow!("数据解密失败，请检查数据密钥");
        let mut bytes = B64.decode(value).map_err(|_| err())?;
        ensure!(bytes.len() >= 28, "密文无效");
        let (nonce, encrypted) = bytes.split_at_mut(12);
        let plain = self
            .0
            .open_in_place(
                Nonce::try_assume_unique_for_key(nonce).unwrap(),
                Aad::from(id),
                encrypted,
            )
            .map_err(|_| err())?;
        Ok(String::from_utf8(plain.to_vec())?)
    }
}

const HISTORY_BYTES: i64 = 24 * 1024 * 1024;

impl Store {
    fn variable_value(&self, key: &str, revision: u64) -> Result<String> {
        ensure!(revision == self.revision, "配置已更新，请刷新后再试");
        ensure!(identifier(key), "变量 ID 无效");
        self.config
            .variables
            .iter()
            .find(|v| v.key() == key)
            .context("变量不存在")?
            .decrypt(&self.key)
    }

    pub fn environment(&self, task: &Task) -> Result<(BTreeMap<String, String>, Vec<String>)> {
        let mut env = BTreeMap::<String, String>::new();
        let mut masks = Vec::new();
        for var in self.config.variables.iter().filter(|var| task.allows(var)) {
            let value = var.decrypt(&self.key)?;
            let joined = env.entry(var.name.clone()).or_default();
            if !joined.is_empty() {
                joined.push('&');
            }
            joined.push_str(&value);
            masks.push(value);
        }
        masks.extend(env.values().filter(|value| value.contains('&')).cloned());
        masks.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        masks.dedup();
        Ok((env, masks))
    }

    pub fn open(data: &Path, logs: &Path) -> Result<Self> {
        let path = data.join("sdeck.db");
        let sql = Connection::open(&path)?;
        let meta = path.metadata()?;
        let dir = logs.join(format!("sdeck-{}-{}", meta.dev(), meta.ino()));
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)
            .with_context(|| format!("无法创建日志目录 {}", dir.display()))?;
        let info = dir.symlink_metadata()?;
        ensure!(
            info.is_dir() && info.uid() == unsafe { libc::geteuid() } && info.mode() & 0o077 == 0,
            "日志目录必须由当前用户独占"
        );
        sql.execute(
            "ATTACH DATABASE ? AS logs",
            [dir.join("runs.db").to_str().context("日志路径不是 UTF-8")?],
        )?;
        sql.execute_batch("PRAGMA main.journal_mode=WAL;
            PRAGMA synchronous=NORMAL;
            PRAGMA trusted_schema=OFF;
            PRAGMA temp_store=MEMORY;
            PRAGMA cache_size=-1024;
            PRAGMA logs.journal_mode=DELETE;
            PRAGMA logs.auto_vacuum=FULL;
            PRAGMA logs.cache_size=-512;
            CREATE TABLE IF NOT EXISTS config(id INTEGER PRIMARY KEY, body TEXT NOT NULL, root TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS messages(id INTEGER PRIMARY KEY, created INTEGER, kind TEXT, body TEXT, seen INTEGER DEFAULT 0);
            CREATE TABLE IF NOT EXISTS logs.runs(id INTEGER PRIMARY KEY AUTOINCREMENT, task TEXT,name TEXT,started INTEGER,
                duration INTEGER,status TEXT,source TEXT,output BLOB);
            CREATE INDEX IF NOT EXISTS logs.by_task ON runs(task,id);
            CREATE INDEX IF NOT EXISTS logs.running ON runs(task) WHERE status='running';
            UPDATE logs.runs SET status='interrupted' WHERE status='running';")?;
        let row: Option<(String, String)> = sql
            .query_row("SELECT body,root FROM config WHERE id=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let (config, root) = match row {
            Some((body, dir)) => {
                ensure!(identifier(&dir), "脚本目录异常");
                (serde_json::from_str(&body)?, data.join(dir))
            }
            None => (Config::default(), data.join("scripts")),
        };
        fs::create_dir_all(&root)?;
        let db = Self {
            sql,
            config,
            installs: packages::Installs::default(),
            root,
            key: Cipher::load(data)?,
            revision: u32::from_ne_bytes(auth::random()) as u64,
        };
        db.check(&db.config)?;
        Ok(db)
    }

    pub fn check(&self, cfg: &Config) -> Result<()> {
        cfg.validate()?;
        self.install_proxy(cfg)?;
        for v in &cfg.variables {
            v.decrypt(&self.key)?;
        }
        for c in &cfg.channels {
            auth::endpoint(
                &self
                    .key
                    .open(&format!("url:{}", c.id), c.url.as_deref().unwrap())?,
            )?;
        }
        Ok(())
    }

    pub fn install_proxy(&self, cfg: &Config) -> Result<Option<reqwest::Url>> {
        cfg.install_proxy
            .as_deref()
            .map(|s| packages::proxy_url(&self.key.open("install:proxy", s)?))
            .transpose()
    }

    pub fn replace(&mut self, cfg: Config, root: PathBuf) -> Result<()> {
        self.check(&cfg)?;
        let body = serde_json::to_string(&cfg)?;
        ensure!(body.len() <= 2_000_000, "配置过大");
        let tx = self.sql.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO config VALUES(1,?1,?2)",
            params![body, root.file_name().and_then(|s| s.to_str())],
        )?;
        trim(&tx, &cfg)?;
        tx.commit()?;
        self.config = cfg;
        self.root = root;
        self.revision += 1;
        Ok(())
    }
    fn update(&mut self, mut cfg: Config, revision: u64) -> Result<()> {
        ensure!(revision == self.revision, "配置已更新，请刷新后再试");
        cfg.install_proxy = match cfg.install_proxy.as_deref() {
            None => self.config.install_proxy.clone(),
            Some("") => None,
            Some(s) => Some(
                self.key
                    .seal("install:proxy", packages::proxy_url(s)?.as_str())?,
            ),
        };
        for v in &mut cfg.variables {
            v.value = match &v.value {
                Some(s) => Some(self.key.seal(&v.binding(), s)?),
                None => self
                    .config
                    .variables
                    .iter()
                    .find(|x| x.id == v.id && x.name == v.name)
                    .and_then(|x| x.value.clone()),
            };
        }
        for c in &mut cfg.channels {
            c.url = match &c.url {
                Some(s) => Some(self.key.seal(&format!("url:{}", c.id), s)?),
                None => self
                    .config
                    .channels
                    .iter()
                    .find(|x| x.id == c.id)
                    .and_then(|x| x.url.clone()),
            };
        }
        for t in &cfg.tasks {
            files::check_task(&self.root, t)?;
        }
        self.replace(cfg, self.root.clone())
    }
    pub fn finish_run(
        &mut self,
        id: i64,
        task: &Task,
        ms: i64,
        status: &str,
        output: &[u8],
    ) -> Result<()> {
        let mut save = |output: Option<&[u8]>| -> rusqlite::Result<()> {
            let tx = self.sql.transaction()?;
            tx.execute(
                "UPDATE logs.runs SET duration=?,status=?,output=? WHERE id=?",
                (ms, status, output, id),
            )?;
            if task.keep > 0 {
                tx.execute(
                    "DELETE FROM logs.runs WHERE task=?1 AND status!='running' AND id<=(
                        SELECT id FROM logs.runs WHERE task=?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                    (&task.id, task.keep),
                )?;
            }
            trim(&tx, &self.config)?;
            tx.commit()
        };
        match save(Some(output)) {
            Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) => save(None)?,
            result => result?,
        }
        Ok(())
    }

    pub fn message(&mut self, kind: &str, body: &str) -> Result<()> {
        let tx = self.sql.transaction()?;
        tx.execute(
            "INSERT INTO messages(created,kind,body) VALUES(unixepoch(),?,?)",
            (kind, body),
        )?;
        tx.execute("DELETE FROM messages WHERE id <= (SELECT id FROM messages ORDER BY id DESC LIMIT 1 OFFSET ?)",[self.config.message_limit])?;
        tx.commit()?;
        Ok(())
    }
}

fn trim(sql: &Connection, cfg: &Config) -> rusqlite::Result<()> {
    sql.execute(
        "DELETE FROM logs.runs WHERE id <= (SELECT id FROM logs.runs ORDER BY id DESC LIMIT 1 OFFSET ?) AND status!='running'",
        [cfg.history_limit],
    )?;
    trim_bytes(sql, HISTORY_BYTES)
}

fn trim_bytes(sql: &Connection, bytes: i64) -> rusqlite::Result<()> {
    let read = |pragma| {
        sql.prepare_cached(pragma)?
            .query_row([], |row| row.get::<_, i64>(0))
    };
    let limit = bytes / read("PRAGMA logs.page_size")?;
    while read("PRAGMA logs.page_count")? - read("PRAGMA logs.freelist_count")? > limit {
        let deleted = sql.execute(
            "DELETE FROM logs.runs WHERE id=(SELECT min(id) FROM logs.runs WHERE status!='running')",
            [],
        )?;
        if deleted == 0 {
            break;
        }
    }
    Ok(())
}

pub struct Snapshot {
    user: String,
    event: u64,
    second: i64,
    data: Bytes,
}
pub async fn state(
    State(app): State<App>,
    Extension(user): Extension<auth::User>,
) -> Api<impl IntoResponse> {
    let mut cache = app.snapshot.lock().await;
    let event = *app.events.borrow();
    let second = chrono::Utc::now().timestamp();
    let header = [(header::CONTENT_TYPE, "application/json")];
    if let Some(s) = cache.as_ref()
        && s.event == event
        && s.user == user.id
        && s.second == second
    {
        return Ok((header, s.data.clone()));
    }
    let identity = user.id.clone();
    let provider = app.auth.provider().to_owned();
    let callback = app.auth.callback.clone();
    let data=app.query(move|db|{
        let mut config=db.config.clone();
        let proxy = db.install_proxy(&config)?.map(|url| url.origin().ascii_serialization());
        config.install_proxy = None;
        for v in &mut config.variables {v.value=None;}
        for c in &mut config.channels {c.url=None}
        let now=Local::now();
        let mut next=serde_json::Map::new();
        for task in &config.tasks {
            if task.enabled && let Some(cron)=jobs::parse(&task.cron)? && let Ok(n)=cron.find_next_occurrence(&now,false){
                next.insert(task.id.clone(),json!(n.timestamp()));
            }
        }
        let mut last=db.sql.prepare_cached("SELECT task,id,started,status,duration FROM logs.runs WHERE id IN (SELECT max(id) FROM logs.runs GROUP BY task)")?;
        let last=last.query_map([],|r|Ok((r.get::<_,String>(0)?,json!({"id":r.get::<_,i64>(1)?,"started":r.get::<_,i64>(2)?,
            "status":r.get::<_,String>(3)?,"duration":r.get::<_,i64>(4)?}))))?.collect::<rusqlite::Result<serde_json::Map<_,_>>>()?;
        let stats=db.sql.query_row("SELECT count(*),count(*) FILTER(WHERE status='success'),count(*) FILTER(WHERE status IN ('failure','timeout','interrupted')),
            (SELECT count(*) FROM messages WHERE seen=0) FROM logs.runs WHERE started>=unixepoch()-86400",[],|r|Ok(json!({
            "total":r.get::<_,i64>(0)?,"success":r.get::<_,i64>(1)?,"failed":r.get::<_,i64>(2)?,"unread":r.get::<_,i64>(3)?
        })))?;
        let mut bins=db.sql.prepare_cached("SELECT (unixepoch()-started)/3600, count(*),count(*) FILTER(WHERE status='success') FROM logs.runs WHERE started>unixepoch()-86400 GROUP BY 1")?;
        let mut trend=[[0u32;2];24];
        for result in bins.query_map([], |r|Ok((r.get::<_,i64>(0)?,[r.get::<_,u32>(1)?,r.get::<_,u32>(2)?])))? {
            let (i,counts)=result?;
            if (0..24).contains(&i){trend[23-i as usize]=counts;}
        }
        let mut running=db.sql.prepare_cached("SELECT id,task FROM logs.runs WHERE status='running'")?;
        let running=running.query_map([],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"task":r.get::<_,String>(1)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Bytes::from(serde_json::to_vec(&json!({"config":config,"installs":db.installs,"install_script_status":db.installs.script_status(&config),
            "install_proxy":proxy,"install_uid":unsafe { libc::geteuid() },"landlock":jobs::sandbox::abi().ok(),"event":event,"timezone":std::env::var("TZ").ok(),"revision":db.revision,"provider":provider,"callback":callback,"user":user.id,
            "trend":trend,"next":next,"last":last,"stats":stats,"running":running,"zone":now.format("%:z").to_string()}))?))
    }).await?;
    *cache = Some(Snapshot {
        user: identity,
        event,
        second,
        data: data.clone(),
    });
    Ok((header, data))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableRequest {
    key: String,
    revision: u64,
}

pub async fn variable_value(
    State(app): State<App>,
    Json(req): Json<VariableRequest>,
) -> Api<Json<String>> {
    Ok(Json(
        app.query(move |db| db.variable_value(&req.key, req.revision))
            .await?,
    ))
}

#[derive(Deserialize)]
pub struct Update {
    config: Config,
    revision: u64,
}

pub async fn save(State(app): State<App>, Json(req): Json<Update>) -> Api<StatusCode> {
    app.query(move |db| db.update(req.config, req.revision))
        .await?;
    app.schedule.notify_one();
    app.changed();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Filter {
    page: u32,
    q: String,
    status: String,
    task: String,
}

pub async fn history(State(app): State<App>, Query(f): Query<Filter>) -> Api {
    app.query(move |db|{
        let size=db.config.page_size;
        let offset=f.page.saturating_mul(size);
        let mut sql=db.sql.prepare_cached("SELECT id,task,name,started,duration,status,source FROM logs.runs
            WHERE (?1='' OR instr(lower(name),lower(?1))) AND (?2='' OR status=?2) AND (?3='' OR task=?3)
            ORDER BY id DESC LIMIT ?4 OFFSET ?5")?;
        let mut rows=sql.query_map(params![f.q,f.status,f.task,size+1,offset],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"task":r.get::<_,String>(1)?,"name":r.get::<_,String>(2)?,"started":r.get::<_,i64>(3)?,
            "duration":r.get::<_,i64>(4)?,"status":r.get::<_,String>(5)?,"source":r.get::<_,String>(6)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let more=rows.len()>size as usize;
        rows.truncate(size as usize);
        Ok(Json(json!({"rows":rows,"more":more})))
    }).await
}

pub async fn messages(State(app): State<App>, Query(f): Query<Filter>) -> Api {
    app.query(move|db|{
        let size=db.config.page_size;
        let mut sql=db.sql.prepare_cached("SELECT id,created,kind,body,seen FROM messages WHERE instr(body,?1) OR ?1='' ORDER BY id DESC LIMIT ?2 OFFSET ?3")?;
        let rows=sql.query_map(params![f.q,size+1,f.page.saturating_mul(size)],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"created":r.get::<_,i64>(1)?,"kind":r.get::<_,String>(2)?,"body":r.get::<_,String>(3)?,"seen":r.get::<_,bool>(4)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Json(json!({"more":rows.len()>size as usize,"rows":&rows[..rows.len().min(size as usize)]})))
    }).await
}

async fn change(app: App, sql: &'static str) -> Api<StatusCode> {
    app.query(move |db| Ok(db.sql.execute(sql, [])?)).await?;
    app.changed();
    Ok(StatusCode::NO_CONTENT)
}
pub async fn read_messages(State(app): State<App>) -> Api<StatusCode> {
    change(app, "UPDATE messages SET seen=1 WHERE seen=0").await
}
pub async fn clear_messages(State(app): State<App>) -> Api<StatusCode> {
    change(app, "DELETE FROM messages").await
}
pub async fn clear(State(app): State<App>) -> Api<StatusCode> {
    change(app, "DELETE FROM logs.runs WHERE status!='running'").await
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_grants_are_explicit_and_tags_are_not_grants() -> Result<()> {
        let mut cfg = Config::default();
        let task: Task = serde_json::from_value(
            json!({"id":"t","name":"job","path":"test.py","cron":"","enabled":true,
            "parallel":false,"pinned":false,"note":"","timeout":0,"retries":0,"interval":0,
            "jitter":0,"args":[],"before":"","after":"","cwd":"","keep":0}),
        )?;
        assert!(task.vars.is_empty() && task.read_dirs.is_empty());
        cfg.tasks.push(task);
        for name in ["ONE", "TWO"] {
            cfg.variables.push(Variable {
                id: None,
                name: name.into(),
                tags: vec!["daily".into()],
                value: Some("test".into()),
                enabled: true,
                note: String::new(),
            });
        }
        cfg.tasks[0].vars.push("ONE".into());
        cfg.validate()?;
        assert!(cfg.tasks[0].allows(&cfg.variables[0]));
        assert!(!cfg.tasks[0].allows(&cfg.variables[1]));
        cfg.variables[0].enabled = false;
        assert!(!cfg.tasks[0].allows(&cfg.variables[0]));
        cfg.tasks[0].vars.push("missing".into());
        assert!(cfg.validate().is_err());
        cfg.tasks[0].vars.clear();
        cfg.tasks[0].read_dirs.push("../work".into());
        assert!(cfg.validate().is_err());
        Ok(())
    }

    #[test]
    fn ciphertext_is_bound_to_its_name() -> Result<()> {
        let key = Cipher(LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &auth::random::<32>()).unwrap(),
        ));
        let encrypted = key.seal("API_KEY", "abc")?;
        assert_ne!(encrypted, key.seal("API_KEY", "abc")?);
        assert_eq!(key.open("API_KEY", &encrypted)?, "abc");
        assert!(key.open("OTHER", &encrypted).is_err());
        assert!(key.open("API_KEY", "bad").is_err());
        Ok(())
    }

    #[test]
    fn byte_limit_preserves_running_and_newest_records() -> Result<()> {
        let sql = Connection::open_in_memory()?;
        sql.execute_batch("ATTACH ':memory:' AS logs;
            CREATE TABLE logs.runs(id INTEGER PRIMARY KEY, status TEXT, output BLOB);
            INSERT INTO logs.runs(status,output) VALUES ('running',NULL),('success',zeroblob(65536)),('failure',zeroblob(65536));")?;
        trim_bytes(&sql, 100 * 1024)?;
        let kept: String = sql.query_row(
            "SELECT group_concat(id ORDER BY id) FROM logs.runs",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(kept, "1,3");
        Ok(())
    }

    #[test]
    fn log_reset_preserves_config_and_messages() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let logs = dir.join("tmpfs");
        fs::create_dir(&dir)?;
        let mut db = Store::open(&dir, &logs)?;
        db.sql
            .execute_batch("INSERT INTO logs.runs(status) VALUES('success');")?;
        db.message("登录", "test")?;
        db.update(
            Config {
                page_size: 30,
                ..Config::default()
            },
            db.revision,
        )?;
        drop(db);
        fs::remove_dir_all(&logs)?;
        let db = Store::open(&dir, &logs)?;
        assert_eq!(db.config.page_size, 30);
        let counts: (i64, i64) = db.sql.query_row(
            "SELECT (SELECT count(*) FROM logs.runs),(SELECT count(*) FROM messages)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(counts, (0, 1));
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn same_name_variables_join_only_authorized_rows_in_list_order() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        fs::create_dir(&dir)?;
        let mut db = Store::open(&dir, &dir.join("tmpfs"))?;
        let mut task: Task = serde_json::from_value(json!({
            "id":"t","name":"job","command":"true","cron":"","enabled":true,
            "parallel":false,"pinned":false,"note":"","timeout":0,"retries":0,"interval":0,
            "jitter":0,"args":[],"before":"","after":"","cwd":"","keep":0,
            "vars":["third","off","second","first"]
        }))?;
        let mut cfg = Config::default();
        for (id, value) in [
            ("first", "A"),
            ("other", "private"),
            ("off", "disabled"),
            ("second", "B"),
            ("third", "A"),
        ] {
            cfg.variables.push(Variable {
                id: Some(id.into()),
                name: "TOKEN".into(),
                value: Some(value.into()),
                enabled: id != "off",
                tags: vec![],
                note: String::new(),
            });
        }
        cfg.tasks.push(task.clone());
        db.update(cfg, db.revision)?;
        let (env, masks) = db.environment(&task)?;
        assert_eq!(env.len(), 1);
        assert_eq!(env["TOKEN"], "A&B&A");
        assert_eq!(masks, ["A&B&A", "A", "B"]);
        let revision = db.revision;
        assert_eq!(db.variable_value("second", revision)?, "B");
        assert_eq!(db.variable_value("off", revision)?, "disabled");
        assert!(db.variable_value("TOKEN", revision).is_err());

        let mut edit = db.config.clone();
        for v in &mut edit.variables {
            v.value = None;
        }
        edit.variables[3].value = Some("C".into());
        db.update(edit, db.revision)?;
        assert!(db.variable_value("second", revision).is_err());
        assert_eq!(db.variable_value("second", db.revision)?, "C");
        assert_eq!(db.environment(&task)?.0["TOKEN"], "A&C&A");
        task.vars = vec!["second".into()];
        assert_eq!(db.environment(&task)?.0["TOKEN"], "C");
        task.vars = vec!["off".into()];
        assert!(db.environment(&task)?.0.is_empty());

        let mut bad = db.config.clone();
        bad.variables[1].value = bad.variables[0].value.clone();
        assert!(db.check(&bad).is_err());
        bad.variables[1].id = bad.variables[0].id.clone();
        assert!(bad.validate().is_err());
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn variable_values_remain_encrypted_on_tag_changes() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        fs::create_dir(&dir)?;
        let mut db = Store::open(&dir, &dir.join("tmpfs"))?;
        let mut config = Config::default();
        let value = "test-token-value";
        config.variables.push(Variable {
            id: None,
            name: "TOKEN".into(),
            value: Some(value.into()),
            note: String::new(),
            enabled: true,
            tags: vec![],
        });
        db.update(config, db.revision)?;
        let mut edited = db.config.clone();
        edited.variables[0].value = None;
        edited.variables[0].tags.push("test".into());
        db.update(edited, db.revision)?;
        let stored: String = db
            .sql
            .query_row("SELECT body FROM config WHERE id=1", [], |r| r.get(0))?;
        assert!(!stored.contains(value));
        assert_eq!(db.variable_value("TOKEN", db.revision)?, value);
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn download_proxy_is_encrypted_preserved_and_clearable() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        fs::create_dir(&dir)?;
        let mut db = Store::open(&dir, &dir.join("logs"))?;
        let address = "http://user:test-password@proxy.local:7890/";
        let mut cfg = db.config.clone();
        cfg.install_proxy = Some(address.into());
        db.update(cfg, db.revision)?;
        assert!(!serde_json::to_string(&db.config)?.contains("test-password"));
        let mut edit = db.config.clone();
        edit.install_proxy = None;
        db.update(edit.clone(), db.revision)?;
        drop(db);
        let mut db = Store::open(&dir, &dir.join("logs"))?;
        let proxy = db.install_proxy(&db.config)?.unwrap();
        assert_eq!(proxy.as_str(), address);
        assert_eq!(
            proxy.origin().ascii_serialization(),
            "http://proxy.local:7890"
        );
        edit.install_proxy = Some(String::new());
        db.update(edit, db.revision)?;
        assert!(db.config.install_proxy.is_none());
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn system_commands_distinguish_defaults_from_an_empty_list() -> Result<()> {
        let mut old = serde_json::to_value(Config::default())?;
        old.as_object_mut().unwrap().remove("system_commands");
        let mut config: Config = serde_json::from_value(old)?;
        assert_eq!(config.system_commands, ["/usr/bin", "/usr/local/bin"]);
        config.system_commands.clear();
        config.validate()?;
        let empty: Config = serde_json::from_value(serde_json::to_value(&config)?)?;
        assert!(empty.system_commands.is_empty());
        config.system_commands = vec![
            "Xvfb".into(),
            "/usr/local/bin/tool-2.0".into(),
            "/bin/sh".into(),
        ];
        config.validate()?;
        for invalid in [
            "",
            "Xvfb",
            "/",
            "/tmp",
            "/data/key",
            "/usr/bin/..",
            "/usr/bin/../bin/id",
            "/usr/bin/",
            "bin/id",
            ".",
            "..",
            "cat -n",
            "a;b",
            "*",
            "a\0b",
        ] {
            config.system_commands.push(invalid.into());
            assert!(config.validate().is_err(), "{invalid:?}");
            config.system_commands.pop();
        }
        config.system_commands = (0..129).map(|n| format!("command{n}")).collect();
        assert!(config.validate().is_err());
        Ok(())
    }

    #[test]
    fn install_script_is_optional_and_bounded() -> Result<()> {
        let mut old = serde_json::to_value(Config::default())?;
        old.as_object_mut().unwrap().remove("install_script");
        let mut config: Config = serde_json::from_value(old)?;
        assert!(config.install_script.is_empty());
        for script in ["echo\0bad".to_string(), "a".repeat(16385)] {
            config.install_script = script;
            assert!(config.validate().is_err());
        }
        Ok(())
    }

    #[test]
    fn changes_are_atomic_and_old_revisions_fail() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        fs::create_dir(&dir)?;
        let mut db = Store::open(&dir, &dir.join("tmpfs"))?;
        let mut config = db.config.clone();
        config.system_packages.push("libxml2".into());
        config.system_commands = vec!["ffmpeg".into()];
        config.install_script = "playwright install chromium".into();
        let old = db.revision;
        db.update(config.clone(), old)?;
        assert!(db.update(Config::default(), old).is_err());
        config.system_packages.push("libxml2".into());
        assert!(db.update(config, db.revision).is_err());
        db.sql
            .execute("INSERT INTO logs.runs(status) VALUES('running')", [])?;
        drop(db);
        let db = Store::open(&dir, &dir.join("tmpfs"))?;
        assert_eq!(db.config.system_packages, ["libxml2"]);
        assert_eq!(db.config.system_commands, ["ffmpeg"]);
        assert_eq!(db.config.install_script, "playwright install chromium");
        let status: String = db
            .sql
            .query_row("SELECT status FROM logs.runs", [], |r| r.get(0))?;
        assert_eq!(status, "interrupted");
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
