use crate::{Api, App, Error};
use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::process::Command;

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
    let (node, python) = tokio::try_join!(
        invoke(data, "node", &["--version"], &[]),
        invoke(data, "python3", &["--version"], &[])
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
    if data.join("venv/bin/python").is_file() {
        let deps: Vec<Value> = serde_json::from_str(
            &invoke(
                data,
                "venv/bin/python",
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
    Ok(Json(json!({"node":node,"python":python,"items":items})))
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
            if !data.join("venv/bin/pip").is_file() {
                invoke(data, "python3", &["-m", "venv", "venv"], &[]).await?;
            }
            let args: &[&str] = match req.action {
                Action::Install => &["-m", "pip", "install", "--upgrade"],
                Action::Reinstall => &["-m", "pip", "install", "--force-reinstall"],
                Action::Remove => &["-m", "pip", "uninstall", "-y"],
            };
            invoke(data, "venv/bin/python", args, &packages).await?;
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
