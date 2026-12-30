use crate::{
    Api, App, Error, auth,
    runner::UID,
    store::{Config, Task},
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json,
    body::{Body, Bytes, HttpBody},
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs,
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown},
        },
    },
    path::{Path, PathBuf},
};
use tokio::io::AsyncWriteExt;
use tokio_stream::{StreamExt, wrappers::ReceiverStream};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_TOTAL: u64 = 2 * MAX_FILE;
const MAX_ARCHIVE: u64 = MAX_TOTAL + 16 * 1024 * 1024;
pub const MAX_TEXT: usize = 4 * 1024 * 1024;
pub const TASK_TMP: &str = "/tmp/sdeck";
const CHUNK: usize = 64 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 65_534;
const PAGE_SIZE: usize = 100;

pub fn validate(name: &str) -> Result<()> {
    ensure!(
        name.len() <= 512
            && !name.contains(['\\', ':'])
            && !name.chars().any(char::is_control)
            && name
                .split('/')
                .all(|s| !matches!(s, "" | "." | "..") && s.trim() == s && s.len() <= 255)
            && name.split('/').count() <= 24,
        "无效的相对路径"
    );
    Ok(())
}
pub fn resolve(root: &Path, name: &str) -> Result<PathBuf> {
    validate(name)?;
    let mut path = root.to_path_buf();
    ensure!(!root.is_symlink(), "脚本根目录不能是符号链接");
    for part in name.split('/') {
        path.push(part);
        ensure!(!path.is_symlink(), "不允许符号链接");
    }
    Ok(path)
}

// A running task can replace a path component between validation and open.
pub fn open_no_links(path: &Path, flags: i32) -> io::Result<fs::File> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            path.as_ptr(),
            &how,
            size_of::<libc::open_how>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { fs::File::from_raw_fd(fd as i32) })
}

fn fd_path(dir: &fs::File) -> PathBuf {
    format!("/proc/self/fd/{}", dir.as_raw_fd()).into()
}

fn task_owner(file: &fs::File) -> io::Result<()> {
    #[cfg(test)]
    if unsafe { libc::geteuid() } != 0 {
        return fchown(
            file,
            Some(unsafe { libc::geteuid() }),
            Some(unsafe { libc::getegid() }),
        );
    }
    fchown(file, Some(UID), Some(UID))
}

fn migrate_tree(path: &Path, writable: bool) -> Result<()> {
    let file = open_no_links(path, libc::O_RDONLY | libc::O_NONBLOCK)?;
    let meta = file.metadata()?;
    if meta.is_dir() {
        for item in fs::read_dir(fd_path(&file))? {
            let item = item?;
            let kind = item.file_type()?;
            if kind.is_dir() || kind.is_file() {
                migrate_tree(&path.join(item.file_name()), writable)?;
            }
        }
    } else {
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "不能迁移特殊文件或硬链接 {}",
            path.display()
        );
    }
    let executable = meta.is_dir() || meta.mode() & 0o111 != 0;
    let mode = if writable {
        task_owner(&file)?;
        if executable { 0o700 } else { 0o600 }
    } else {
        fchown(&file, Some(0), Some(UID))?;
        if executable { 0o750 } else { 0o640 }
    };
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    Ok(())
}

pub fn protect_panel(data: &Path) -> Result<()> {
    ensure!(
        data.parent().is_some() && data.metadata()?.mode() & 0o1000 == 0,
        "SDECK_DATA 必须使用专用数据目录"
    );
    for name in [
        "key",
        "sdeck.db",
        "sdeck.db-shm",
        "sdeck.db-wal",
        "sdeck.db-journal",
        ".lock",
    ] {
        let file = match open_no_links(&data.join(name), libc::O_RDONLY | libc::O_NONBLOCK) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let info = file.metadata()?;
        ensure!(info.is_file() && info.nlink() == 1, "面板文件无效：{name}");
        if info.uid() != 0 {
            fchown(&file, Some(0), Some(0))?;
        }
        if info.mode() & 0o7777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

pub fn prepare_tasks(data: &Path, root: &Path) -> Result<()> {
    let base = open_no_links(data, libc::O_RDONLY | libc::O_DIRECTORY)?;
    let meta = base.metadata()?;
    let tmp = directory(Path::new(TASK_TMP), true)?.metadata()?;
    ensure!(
        tmp.uid() == UID && tmp.mode() & 0o077 == 0,
        "{TASK_TMP} 必须由任务用户独占"
    );
    let browsers = data.join("browsers");
    if !browsers.try_exists()? {
        fs::create_dir(&browsers)?;
        fs::set_permissions(&browsers, fs::Permissions::from_mode(0o755))?;
    }
    let info = root.symlink_metadata()?;
    ensure!(info.is_dir(), "无效的脚本目录 {}", root.display());
    if info.uid() != UID {
        migrate_tree(root, true)?;
    }
    if meta.gid() != UID || meta.uid() != 0 || meta.mode() & 0o7777 != 0o710 {
        for entry in fs::read_dir(data)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if matches!(
                name.as_ref(),
                "browsers" | "node_modules" | "venv" | "package.json"
            ) || name.starts_with("venv-")
            {
                migrate_tree(&entry.path(), false)?;
            }
        }
        fchown(&base, Some(0), Some(UID))?;
        base.set_permissions(fs::Permissions::from_mode(0o710))?;
    }
    Ok(())
}

fn create_task_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)?;
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    task_owner(&dir)
}

pub fn directory(path: &Path, create: bool) -> Result<fs::File> {
    let flags = libc::O_PATH | libc::O_DIRECTORY;
    match open_no_links(path, flags) {
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
            let (_parent, target) = pinned(path, true)?;
            if let Err(e) = create_task_dir(&target)
                && e.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(e.into());
            }
            Ok(open_no_links(path, flags)?)
        }
        result => Ok(result?),
    }
}

fn pinned(path: &Path, create_parents: bool) -> Result<(fs::File, PathBuf)> {
    let dir = directory(path.parent().context("无效路径")?, create_parents)?;
    let target = fd_path(&dir).join(path.file_name().context("无效路径")?);
    Ok((dir, target))
}

pub fn check_task(root: &Path, t: &Task) -> Result<()> {
    if !t.path.is_empty() {
        ensure!(
            resolve(root, &t.path)?.is_file(),
            "找不到任务文件 {}",
            t.path
        );
    }
    Ok(())
}

fn archive_entries(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(fd_path(&directory(dir, false)?))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() || entry.file_name() == "__pycache__" {
            continue;
        }
        let path = dir.join(entry.file_name());
        let name = path
            .strip_prefix(root)?
            .to_str()
            .context("文件名不是 UTF-8")?;
        validate(name)?;
        ensure!(out.len() < MAX_ARCHIVE_ENTRIES, "超出 ZIP 条目上限");
        if kind.is_dir() {
            out.push(format!("{name}/"));
            archive_entries(root, &path, out)?;
        } else if kind.is_file() {
            out.push(name.to_owned());
        }
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Directory {
    path: String,
    q: String,
    page: usize,
}

fn list_directory(root: &Path, query: Directory) -> Result<Value> {
    let dir = if query.path.is_empty() {
        root.to_path_buf()
    } else {
        resolve(root, &query.path)?
    };
    ensure!(!dir.is_symlink() && dir.is_dir(), "目录不存在或不可访问");
    let search = query.q.trim().to_lowercase();
    let mut entries = Vec::new();
    for entry in fs::read_dir(fd_path(&directory(&dir, false)?))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if !kind.is_dir() && !kind.is_file() {
            continue;
        }
        let Ok(mut name) = entry.file_name().into_string() else {
            continue;
        };
        if name == "__pycache__" || (!search.is_empty() && !name.to_lowercase().contains(&search)) {
            continue;
        }
        let path = dir.join(&name);
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("文件名不是 UTF-8")?;
        if validate(relative).is_err() {
            continue;
        }
        if kind.is_dir() {
            name.push('/');
        }
        entries.push((kind.is_file(), name));
    }
    let total = entries.len();
    let pages = total.div_ceil(PAGE_SIZE).max(1);
    let page = query.page.min(pages - 1);
    let start = page * PAGE_SIZE;
    if start > 0 {
        entries.select_nth_unstable(start);
    }
    let visible = &mut entries[start..];
    if visible.len() > PAGE_SIZE {
        visible.select_nth_unstable(PAGE_SIZE);
    }
    let visible = &mut visible[..(total - start).min(PAGE_SIZE)];
    visible.sort_unstable();
    let items: Vec<_> = visible.iter().map(|(_, name)| name).collect();
    Ok(json!({"items":items, "total":total, "page":page, "pages":pages}))
}

pub async fn list(State(app): State<App>, Query(query): Query<Directory>) -> Api {
    let result = tokio::task::spawn_blocking(move || {
        let root = app.db.lock().unwrap().root.clone();
        list_directory(&root, query)
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(result))
}

#[derive(Deserialize)]
pub struct Name {
    path: String,
}

fn open_file(path: &Path) -> Result<(fs::File, u64)> {
    let file = open_no_links(path, libc::O_RDONLY | libc::O_NONBLOCK)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "文件不存在");
    Ok((file, meta.len()))
}

fn content(path: &Path) -> Result<(u64, Option<String>)> {
    let (file, size) = open_file(path)?;
    if size > MAX_TEXT as u64 {
        return Ok((size, None));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_TEXT as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_TEXT, "文件过大");
    if bytes
        .iter()
        .any(|&b| b < 32 && !matches!(b, b'\r' | b'\n' | b'\t' | 12))
    {
        return Ok((size, None));
    }
    Ok((size, String::from_utf8(bytes).ok()))
}

fn prepare_script(file: &fs::File) -> Result<()> {
    let mut magic = [0; 4];
    let n = file.read_at(&mut magic, 0)?;
    if magic[..n].starts_with(b"#!") || &magic == b"\x7fELF" {
        file.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    task_owner(file)?;
    Ok(())
}

pub(crate) struct Staged(pub PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

async fn receive(data: &Path, body: Body, limit: u64) -> Api<Staged> {
    let too_large = || {
        Error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("上传超过 {} MiB", limit >> 20),
        )
    };
    if body.size_hint().lower() > limit {
        return Err(too_large());
    }
    let path = data.join(format!(".upload-{:x}", u128::from_ne_bytes(auth::random())));
    let raw = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .await
        .context("无法创建上传文件")?;
    let staged = Staged(path);
    let mut file = tokio::io::BufWriter::with_capacity(CHUNK, raw);
    let mut stream = body.into_data_stream();
    let mut size = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("上传中断")?;
        size += chunk.len() as u64;
        if size > limit {
            return Err(too_large());
        }
        file.write_all(&chunk).await.context("上传写入失败")?;
    }
    file.flush().await.context("上传写入失败")?;
    file.get_ref().sync_all().await.context("上传保存失败")?;
    Ok(staged)
}

pub async fn upload(State(app): State<App>, Query(q): Query<Name>, body: Body) -> Api<StatusCode> {
    let root = app.db.lock().unwrap().root.clone();
    ensure_available(&resolve(&root, &q.path)?)?;
    let staged = receive(&app.data, body, MAX_FILE).await?;
    app.query(move |db| {
        ensure!(db.root == root, "脚本目录已切换，请重新上传");
        let dest = resolve(&root, &q.path)?;
        ensure_available(&dest)?;
        let (_parent, dest) = pinned(&dest, true)?;
        prepare_script(&fs::File::open(&staged.0)?)?;
        fs::hard_link(&staged.0, &dest)?;
        Ok(())
    })
    .await?;
    app.changed();
    Ok(StatusCode::NO_CONTENT)
}

fn ensure_available(path: &Path) -> Result<()> {
    ensure!(!path.try_exists()?, "文件已存在");
    Ok(())
}

struct StreamWriter(tokio::sync::mpsc::Sender<io::Result<Bytes>>);

impl Write for StreamWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len().min(CHUNK);
        self.0
            .blocking_send(Ok(Bytes::copy_from_slice(&buf[..len])))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn stream_file(
    write: impl FnOnce(&mut io::BufWriter<StreamWriter>) -> Result<()> + Send + 'static,
) -> Body {
    let (tx, rx) = tokio::sync::mpsc::channel(2);
    tokio::task::spawn_blocking(move || {
        let mut writer = io::BufWriter::with_capacity(CHUNK, StreamWriter(tx));
        if let Err(err) = write(&mut writer).and_then(|_| Ok(writer.flush()?)) {
            let _ = writer.get_ref().0.blocking_send(Err(io::Error::other(err)));
        }
    });
    Body::from_stream(ReceiverStream::new(rx))
}

pub async fn download(State(app): State<App>, Query(q): Query<Name>) -> Api<impl IntoResponse> {
    let name = q
        .path
        .rsplit('/')
        .next()
        .unwrap()
        .as_bytes()
        .iter()
        .map(|b| format!("%{b:02X}"))
        .collect::<String>();
    let (mut src, size) = app
        .query(move |db| open_file(&resolve(&db.root, &q.path)?))
        .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{name}"),
            ),
            (header::CONTENT_LENGTH, size.to_string()),
        ],
        stream_file(move |out| {
            io::copy(&mut src, out)?;
            Ok(())
        }),
    ))
}

pub fn hash(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

pub async fn read(State(app): State<App>, Query(name): Query<Name>) -> Api {
    app.query(move |db| {
        let path = resolve(&db.root, &name.path)?;
        let (size, text) = content(&path)?;
        Ok(Json(match text {
            Some(text) => json!({"size":size,"hash":hash(text.as_bytes()),"text":text}),
            None => json!({"size":size,"text":null,"large":size>MAX_TEXT as u64}),
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Edit {
    Save {
        path: String,
        text: String,
        hash: Option<String>,
    },
    Mkdir {
        path: String,
    },
    Rename {
        path: String,
        to: String,
    },
    Delete {
        path: String,
        #[serde(default)]
        recursive: bool,
    },
}

fn atomic_save(path: &Path, text: &str, expected: Option<String>) -> Result<()> {
    ensure!(
        text.len() <= MAX_TEXT && !text.contains('\0'),
        "仅支持编辑 4 MiB 以内的文本"
    );
    if let Some(expected) = expected {
        ensure!(
            hash(content(path)?.1.context("文件不支持在线编辑")?.as_bytes()) == expected,
            "文件已修改，请重新打开"
        );
    } else {
        ensure_available(path)?;
    }
    let (_parent, path) = pinned(path, true)?;
    let parent = path.parent().context("无效路径")?;
    let tmp = parent.join(format!(".sdeck-{:x}", u64::from_ne_bytes(auth::random())));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let tmp = Staged(tmp);
    file.write_all(text.as_bytes())?;
    prepare_script(&file)?;
    file.sync_all()?;
    fs::rename(&tmp.0, path)?;
    Ok(())
}

fn delete(root: &Path, tasks: &[Task], path: &str, recursive: bool) -> Result<()> {
    let target = resolve(root, path)?;
    for task in tasks {
        ensure!(
            !Path::new(&task.path).starts_with(path),
            "任务「{}」正在使用此路径",
            task.name
        );
    }
    let (_parent, target) = pinned(&target, false)?;
    if recursive {
        fs::remove_dir_all(target)?;
    } else {
        fs::remove_file(target)?;
    }
    Ok(())
}

pub async fn edit(State(app): State<App>, Json(op): Json<Edit>) -> Api {
    let result = app
        .query(move |db| {
            let root = &db.root;
            match op {
                Edit::Save {
                    path,
                    text,
                    hash: expected,
                } => {
                    atomic_save(&resolve(root, &path)?, &text, expected)?;
                    return Ok(json!({"hash":hash(text.as_bytes())}));
                }
                Edit::Mkdir { path } => {
                    let (_parent, target) = pinned(&resolve(root, &path)?, false)?;
                    create_task_dir(&target)?;
                }
                Edit::Delete { path, recursive } => {
                    delete(root, &db.config.tasks, &path, recursive)?
                }
                Edit::Rename { path, to } => {
                    let old = resolve(root, &path)?;
                    let new = resolve(root, &to)?;
                    ensure!(
                        !new.try_exists()? && !new.starts_with(&old),
                        "目标已存在或无效"
                    );
                    let mut cfg = db.config.clone();
                    for task in &mut cfg.tasks {
                        if Path::new(&task.path).starts_with(&path) {
                            task.path.replace_range(..path.len(), &to);
                        }
                    }
                    db.check(&cfg)?;
                    let (_from, old) = pinned(&old, false)?;
                    let (_to, new) = pinned(&new, false)?;
                    fs::rename(&old, &new)?;
                    if let Err(e) = db.replace(cfg, root.clone()) {
                        fs::rename(new, old)?;
                        return Err(e);
                    }
                }
            }
            Ok(Value::Null)
        })
        .await?;
    app.changed();
    Ok(Json(result))
}

fn archive(root: &Path, cfg: Option<&Config>, out: impl Write) -> Result<()> {
    let mut zip = ZipWriter::new_stream(out);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let prefix = if let Some(cfg) = cfg {
        zip.start_file("config.json", opts)?;
        serde_json::to_writer(&mut zip, cfg)?;
        "scripts/"
    } else {
        ""
    };
    let mut total = 0;
    let mut entries = Vec::new();
    archive_entries(root, root, &mut entries)?;
    for name in entries {
        let dest = format!("{prefix}{name}");
        if name.ends_with('/') {
            zip.add_directory(dest, opts)?;
        } else {
            let (mut source, size) = open_file(&resolve(root, &name)?)?;
            total += size;
            ensure!(size <= MAX_FILE && total <= MAX_TOTAL, "文件超出备份限制");
            zip.start_file(dest, opts)?;
            ensure!(
                io::copy(&mut source, &mut zip)? == size,
                "文件在备份时发生变化"
            );
        }
    }
    zip.finish()?.flush()?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Backup {
    scripts: Option<bool>,
}
pub async fn backup(State(app): State<App>, Query(q): Query<Backup>) -> Api<impl IntoResponse> {
    let scripts = q.scripts.unwrap_or(false);
    let (root, cfg) = app
        .query(move |db| Ok((db.root.clone(), (!scripts).then(|| db.config.clone()))))
        .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=sdeck.zip",
            ),
        ],
        stream_file(move |out| archive(&root, cfg.as_ref(), out)),
    ))
}

fn unpack(input: impl Read + Seek, dir: &Path, restore: bool) -> Result<Option<Config>> {
    let mut zip = ZipArchive::new(input).context("无法打开 ZIP")?;
    ensure!(
        zip.len() <= MAX_ARCHIVE_ENTRIES + usize::from(restore),
        "超出 ZIP 条目上限"
    );
    let mut budget = MAX_TOTAL;
    let mut cfg = None;
    for i in 0..zip.len() {
        let file = zip.by_index(i)?;
        ensure!(
            !file.is_symlink() && file.enclosed_name().is_some(),
            "压缩包路径无效"
        );
        let name = file.name()?.into_owned();
        let size = file.size();
        if restore && name == "config.json" {
            ensure!(
                size <= 2_000_000 && cfg.is_none() && !file.is_dir(),
                "备份配置无效"
            );
            let mut bytes = Vec::new();
            file.take(size + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 == size, "备份配置大小不匹配");
            let mut config: Config = serde_json::from_slice(&bytes)?;
            config.install_script_confirmed = false;
            cfg = Some(config);
            continue;
        }
        let path = if restore {
            name.strip_prefix("scripts/").context("备份格式无效")?
        } else {
            &name
        };
        if file.is_dir() {
            directory(&resolve(dir, path.trim_end_matches('/'))?, true)?;
            continue;
        }
        ensure!(size <= MAX_FILE.min(budget), "解压后文件过大");
        budget -= size;
        let dest = resolve(dir, path)?;
        directory(dest.parent().context("无效路径")?, true)?;
        let mut out = fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(dest)?;
        ensure!(
            io::copy(&mut file.take(size + 1), &mut out)? == size,
            "解压后文件大小不匹配"
        );
        prepare_script(&out)?;
    }
    if restore && cfg.is_none() {
        bail!("缺少 config.json")
    }
    Ok(cfg)
}

async fn import(app: App, body: Body, folder: Option<String>) -> Api<StatusCode> {
    if let Some(name) = &folder {
        validate(name)?
    }
    let staged = receive(&app.data, body, MAX_ARCHIVE).await?;
    let temp = app
        .data
        .join(format!("scripts-{:x}", u64::from_ne_bytes(auth::random())));
    let restore = folder.is_none();
    tokio::task::spawn_blocking(move || -> Result<()> {
        fs::create_dir(&temp)?;
        let result = (|| -> Result<()> {
            let file = fs::File::open(&staged.0)?;
            let cfg = unpack(io::BufReader::new(file), &temp, restore)?;
            task_owner(&fs::File::open(&temp)?)?;
            let mut db = app.db.lock().unwrap();
            if let Some(cfg) = cfg {
                ensure!(
                    app.jobs.lock().unwrap().is_empty(),
                    "请先停止正在执行的任务"
                );
                for task in &cfg.tasks {
                    check_task(&temp, task)?;
                }
                db.replace(cfg, temp.clone())?;
                app.schedule.notify_one();
            } else {
                let target = resolve(&db.root, &folder.context("缺少解压目录")?)?;
                ensure!(!target.try_exists()?, "目录已存在");
                let (_parent, target) = pinned(&target, false)?;
                fs::rename(&temp, target)?;
            }
            app.changed();
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&temp);
        }
        result
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn restore(State(app): State<App>, body: Body) -> Api<StatusCode> {
    import(app, body, None).await
}
pub async fn extract(State(app): State<App>, Query(q): Query<Name>, body: Body) -> Api<StatusCode> {
    import(app, body, Some(q.path)).await
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, os::unix::fs::symlink};

    #[test]
    fn browsing_is_shallow_paginated_and_confined() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let sub = root.join("sub");
        fs::create_dir_all(sub.join("nested"))?;
        fs::write(root.join("a.js"), "")?;
        symlink(&sub, root.join("linked"))?;
        for i in 0..=PAGE_SIZE {
            fs::write(sub.join(format!("job-{i:03}.py")), "")?;
        }
        let browse = |path: &str, page, q: &str| {
            list_directory(
                &root,
                Directory {
                    path: path.into(),
                    page,
                    q: q.into(),
                },
            )
        };
        assert_eq!(browse("", 0, "")?["items"], json!(["sub/", "a.js"]));
        let first = browse("sub", 0, "")?;
        assert_eq!(first["total"], PAGE_SIZE + 2);
        assert_eq!(first["items"].as_array().unwrap().len(), PAGE_SIZE);
        assert_eq!(first["items"][0], "nested/");
        assert_eq!(
            browse("sub", 1, "")?["items"],
            json!(["job-099.py", "job-100.py"])
        );
        assert_eq!(browse("sub", 0, "JOB-100")?["items"], json!(["job-100.py"]));
        for invalid in ["linked", "../", "sub/../", "a.js", "/tmp"] {
            assert!(browse(invalid, 0, "").is_err());
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn recursive_delete_respects_task_paths_and_symlinks() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        fs::create_dir_all(root.join("app/lib"))?;
        fs::write(root.join("app/lib/main.py"), "")?;
        fs::create_dir(root.join("app-old"))?;
        fs::write(root.join("app-old/keep"), "ok")?;
        symlink("../app-old", root.join("app/link"))?;
        let mut tasks: [Task; 1] = serde_json::from_value(json!([{
            "id":"t","name":"job","path":"app/lib/main.py","cron":"","enabled":true,
            "parallel":false,"pinned":false,"note":"","timeout":0,"retries":0,"interval":0,
            "jitter":0,"args":[],"before":"","after":"","cwd":"","keep":0
        }]))?;
        assert!(delete(&root, &tasks, "app", true).is_err());
        tasks[0].path = "app-old/keep".into();
        assert!(delete(&root, &tasks, "app", false).is_err());
        assert!(root.join("app/lib/main.py").is_file());
        delete(&root, &tasks, "app", true)?;
        assert!(!root.join("app").exists());
        assert_eq!(fs::read_to_string(root.join("app-old/keep"))?, "ok");
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn paths_are_confined() {
        for path in [
            "", ".", "a/..", "../root", "a//b", "/key", "C:\\key", "a/./b",
        ] {
            assert!(validate(path).is_err(), "{path}");
        }
        for path in [
            "demo.py",
            "示例/main.js",
            "dir/run.sh",
            "job.jar",
            "app.bin",
            "no_extension",
        ] {
            assert!(validate(path).is_ok());
        }
    }

    #[test]
    fn task_link_cannot_redirect_panel_file_access() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        let file = dir.join("project/cache/result");
        let (_parent, target) = pinned(&file, true)?;
        fs::rename(dir.join("project"), dir.join("moved"))?;
        fs::create_dir_all(dir.join("private/cache"))?;
        fs::write(dir.join("private/cache/result"), "secret")?;
        symlink("private", dir.join("project"))?;
        assert!(content(&file).is_err());
        assert!(pinned(&file, true).is_err());
        fs::write(target, "ok")?;
        assert_eq!(fs::read_to_string(dir.join("moved/cache/result"))?, "ok");
        assert_eq!(
            fs::read_to_string(dir.join("private/cache/result"))?,
            "secret"
        );
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn reject_symlinks_and_stale_edits() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        fs::create_dir(&dir)?;
        symlink("..", dir.join("up"))?;
        assert!(resolve(&dir, "up/out.py").is_err());
        let file = dir.join("ok.py");
        atomic_save(&file, "first", None)?;
        assert!(atomic_save(&file, "second", None).is_err());
        assert!(atomic_save(&file, "stale", Some(hash(b"old"))).is_err());
        assert_eq!(content(&file)?.1.as_deref(), Some("first"));
        let raw = [0x7f, b'E', b'L', b'F', 0, 255, 128, 2];
        fs::write(dir.join("raw"), raw)?;
        assert!(content(&dir.join("raw"))?.1.is_none());
        let mut bytes = Vec::new();
        let config = Config {
            install_script: "playwright install chromium".into(),
            install_script_confirmed: true,
            ..Config::default()
        };
        archive(&dir, Some(&config), &mut bytes)?;
        let dst = dir.join("copy");
        fs::create_dir(&dst)?;
        let restored = unpack(Cursor::new(bytes), &dst, true)?.unwrap();
        assert_eq!(restored.install_script, config.install_script);
        assert!(!restored.install_script_confirmed);
        assert_eq!(content(&dst.join("ok.py"))?.1.as_deref(), Some("first"));
        assert_eq!(fs::read(dst.join("raw"))?, raw);
        assert_eq!(
            fs::metadata(dst.join("raw"))?.permissions().mode() & 0o700,
            0o700
        );
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[tokio::test]
    async fn uploads_are_bounded_and_cleaned_up() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sdeck-{}", u64::from_ne_bytes(auth::random())));
        fs::create_dir(&dir)?;
        let raw = vec![0xff; CHUNK + 1];
        let staged = receive(&dir, Body::from(raw.clone()), MAX_FILE)
            .await
            .map_err(|e| anyhow::anyhow!(e.1))?;
        assert_eq!(fs::read(&staged.0)?, raw);
        drop(staged);
        let stream = tokio_stream::iter([
            Ok::<_, io::Error>(Bytes::from_static(b"first")),
            Ok(Bytes::from_static(b"second")),
        ]);
        let result = receive(&dir, Body::from_stream(stream), 5).await;
        assert!(matches!(
            result,
            Err(Error(StatusCode::PAYLOAD_TOO_LARGE, _))
        ));
        assert_eq!(fs::read_dir(&dir)?.count(), 0);
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn reject_archive_traversal() -> Result<()> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("../outside", SimpleFileOptions::default())?;
        zip.write_all(b"test")?;
        assert!(unpack(zip.finish()?, Path::new("missing"), false).is_err());
        Ok(())
    }
}
