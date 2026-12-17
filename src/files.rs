use crate::{
    Api, App, auth,
    store::{Config, Task},
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json,
    body::Bytes,
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const MAX_ARCHIVE: usize = 32 * 1024 * 1024;
const MAX_FILE: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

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
pub fn script(name: &str) -> Result<()> {
    validate(name)?;
    ensure!(
        matches!(
            Path::new(name).extension().and_then(|e| e.to_str()),
            Some("py" | "js" | "mjs" | "cjs")
        ),
        "仅支持 Python 和 Node.js 脚本"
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

pub fn check_task(root: &Path, t: &Task) -> Result<()> {
    for name in [&t.path, &t.before, &t.after]
        .into_iter()
        .filter(|s| !s.is_empty())
    {
        script(name)?;
        ensure!(resolve(root, name)?.is_file(), "找不到脚本 {name}");
    }
    for dir in &t.read_dirs {
        ensure!(resolve(root, dir)?.is_dir(), "找不到授权目录 {dir}");
    }
    Ok(())
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    ensure!(!dir.is_symlink(), "不允许符号链接");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() || entry.file_name() == "__pycache__" {
            continue;
        }
        let name = path
            .strip_prefix(root)?
            .to_str()
            .context("文件名不是 UTF-8")?;
        validate(name)?;
        ensure!(out.len() < MAX_ENTRIES, "脚本文件过多");
        if kind.is_dir() {
            out.push(format!("{name}/"));
            walk(root, &path, out)?;
        } else if kind.is_file() {
            out.push(name.to_owned());
        }
    }
    Ok(())
}

fn entries(root: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

pub async fn list(State(app): State<App>) -> Api {
    app.query(|db| Ok(Json(json!(entries(&db.root)?)))).await
}

#[derive(Deserialize)]
pub struct Name {
    path: String,
}

fn content(path: &Path) -> Result<String> {
    ensure!(
        path.is_file() && path.metadata()?.len() <= MAX_FILE as u64,
        "仅支持 1 MiB 以内的文本文件"
    );
    String::from_utf8(fs::read(path)?).context("文件不是 UTF-8 文本")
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
        let text = content(&resolve(&db.root, &name.path)?)?;
        Ok(Json(json!({"hash":hash(text.as_bytes()),"text":text})))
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
    },
}

fn atomic_save(path: &Path, text: &str, expected: Option<String>) -> Result<()> {
    ensure!(text.len() <= MAX_FILE, "文件超过 1 MiB");
    if let Some(expected) = expected {
        ensure!(
            hash(content(path)?.as_bytes()) == expected,
            "文件已修改，请重新打开"
        );
    } else {
        ensure!(!path.try_exists()?, "文件已存在")
    }
    let parent = path.parent().context("无效路径")?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".sdeck-{:x}", u64::from_ne_bytes(auth::random())));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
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
                Edit::Mkdir { path } => fs::create_dir(resolve(root, &path)?)?,
                Edit::Delete { path } => {
                    let target = resolve(root, &path)?;
                    for t in &db.config.tasks {
                        ensure!(
                            ![&t.path, &t.before, &t.after].contains(&&path)
                                && !t.read_dirs.contains(&path),
                            "任务「{}」正在使用此路径",
                            t.name
                        );
                    }
                    if target.is_dir() {
                        ensure!(target.read_dir()?.next().is_none(), "目录非空");
                        fs::remove_dir(target)?
                    } else {
                        fs::remove_file(target)?
                    }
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
                        for s in [&mut task.path, &mut task.before, &mut task.after]
                            .into_iter()
                            .chain(&mut task.read_dirs)
                        {
                            if s == &path || s.starts_with(&format!("{path}/")) {
                                s.replace_range(..path.len(), &to);
                            }
                        }
                    }
                    db.check(&cfg)?;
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

fn archive(root: &Path, cfg: Option<&Config>) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let prefix = if let Some(cfg) = cfg {
        zip.start_file("config.json", opts)?;
        serde_json::to_writer(&mut zip, cfg)?;
        "scripts/"
    } else {
        ""
    };
    let mut total = 0;
    for name in entries(root)? {
        let dest = format!("{prefix}{name}");
        if name.ends_with('/') {
            zip.add_directory(dest, opts)?;
        } else {
            let text = content(&resolve(root, &name)?)?;
            total += text.len();
            ensure!(total <= MAX_ARCHIVE - 2_000_000, "脚本总大小超过备份限制");
            zip.start_file(dest, opts)?;
            zip.write_all(text.as_bytes())?;
        }
    }
    let bytes = zip.finish()?.into_inner();
    ensure!(bytes.len() <= MAX_ARCHIVE, "压缩包过大");
    Ok(bytes)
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
    let bytes = tokio::task::spawn_blocking(move || archive(&root, cfg.as_ref()))
        .await
        .map_err(anyhow::Error::from)??;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=sdeck.zip",
            ),
        ],
        bytes,
    ))
}

fn unpack(bytes: Bytes, dir: &Path, restore: bool) -> Result<Option<Config>> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).context("无法打开 ZIP")?;
    ensure!(zip.len() <= MAX_ENTRIES + 1, "文件过多");
    let mut budget = MAX_ARCHIVE;
    let mut cfg = None;
    for i in 0..zip.len() {
        let file = zip.by_index(i)?;
        ensure!(
            !file.is_symlink() && file.enclosed_name().is_some(),
            "压缩包路径无效"
        );
        let name = file.name()?.into_owned();
        let config = restore && name == "config.json";
        let limit = if config { 2_000_000 } else { MAX_FILE };
        ensure!(file.size() <= budget.min(limit) as u64, "解压后文件过大");
        let path = if restore && !config {
            name.strip_prefix("scripts/").context("备份格式无效")?
        } else {
            &name
        };
        if file.is_dir() {
            fs::create_dir_all(resolve(dir, path.trim_end_matches('/'))?)?;
            continue;
        }
        let mut text = String::new();
        file.take(limit as u64 + 1)
            .read_to_string(&mut text)
            .context("ZIP 中包含非文本或损坏的文件")?;
        ensure!(
            text.len() <= limit && text.len() <= budget,
            "解压后文件过大"
        );
        budget -= text.len();
        if config {
            ensure!(cfg.is_none(), "配置重复");
            cfg = Some(serde_json::from_str(&text)?);
        } else {
            let dest = resolve(dir, path)?;
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(dest)?
                .write_all(text.as_bytes())?;
        }
    }
    if restore && cfg.is_none() {
        bail!("缺少 config.json")
    }
    Ok(cfg)
}

async fn import(app: App, bytes: Bytes, folder: Option<String>) -> Api<StatusCode> {
    let temp = app
        .data
        .join(format!("scripts-{:x}", u64::from_ne_bytes(auth::random())));
    let jobs = app.clone();
    app.query(move |db| {
        fs::create_dir(&temp)?;
        let result = (|| {
            let cfg = unpack(bytes, &temp, folder.is_none())?;
            if let Some(cfg) = cfg {
                ensure!(
                    jobs.jobs.lock().unwrap().is_empty(),
                    "请先停止正在执行的任务"
                );
                for task in &cfg.tasks {
                    check_task(&temp, task)?;
                }
                db.replace(cfg, temp.clone())?;
            } else {
                let target = resolve(&db.root, &folder.unwrap())?;
                ensure!(!target.try_exists()?, "目录已存在");
                fs::rename(&temp, target)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(temp);
        }
        result
    })
    .await?;
    app.schedule.notify_one();
    app.changed();
    Ok(StatusCode::NO_CONTENT)
}
pub async fn restore(State(app): State<App>, body: Bytes) -> Api<StatusCode> {
    import(app, body, None).await
}
pub async fn extract(
    State(app): State<App>,
    Query(q): Query<Name>,
    body: Bytes,
) -> Api<StatusCode> {
    import(app, body, Some(q.path)).await
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn paths_are_confined() {
        for path in [
            "", ".", "a/..", "../root", "a//b", "/key", "C:\\key", "a/./b",
        ] {
            assert!(validate(path).is_err(), "{path}");
        }
        for path in ["demo.py", "示例/main.js", "dir/mod.cjs", "x.mjs"] {
            assert!(script(path).is_ok());
        }
        assert!(script("demo.txt").is_err());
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
        assert_eq!(content(&file)?, "first");
        let bytes = archive(&dir, Some(&Config::default()))?;
        let dst = dir.join("copy");
        fs::create_dir(&dst)?;
        assert!(unpack(bytes.into(), &dst, true)?.is_some());
        assert_eq!(content(&dst.join("ok.py"))?, "first");
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn reject_archive_traversal() -> Result<()> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("../outside", SimpleFileOptions::default())?;
        zip.write_all(b"test")?;
        assert!(
            unpack(
                zip.finish()?.into_inner().into(),
                Path::new("missing"),
                false
            )
            .is_err()
        );
        Ok(())
    }
}
