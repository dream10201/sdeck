use anyhow::{Context, Result, ensure};
use flate2::read::ZlibDecoder;
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};

struct Panel {
    temp: PathBuf,
    process: Child,
    homes: Vec<PathBuf>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.temp);
        for home in &self.homes {
            let _ = fs::remove_dir_all(home);
        }
    }
}

#[test]
fn tasks_drop_privileges_and_reap_detached_processes() -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let temp = std::env::temp_dir().join(format!("sdeck-uid-{}", std::process::id()));
    fs::create_dir(&temp)?;
    fs::set_permissions(&temp, fs::Permissions::from_mode(0o755))?;
    let data = temp.join("data");
    let project = data.join("scripts/demo");
    fs::create_dir_all(&project)?;
    let script = project.join("main.sh");
    fs::write(
        &script,
        r#"
        set -eu
        test "$(id -u)" = 10001 && test "$(id -G)" = 10001 || exit 1
        test -z "${OAUTH_CLIENT_SECRET+x}"
        test "$TMPDIR" = /tmp
        test "$1" = 'one two'
        test "$(cat trace)" = before
        for f in ../../key ../../sdeck.db ../../sdeck.db-wal ../../sdeck.db-shm private; do
            test -f "$f"
            test ! -r "$f"
            test ! -w "$f"
        done
        test "$(cat "$PLAYWRIGHT_BROWSERS_PATH/file")" = shared
        test ! -w "$PLAYWRIGHT_BROWSERS_PATH/file"
        test "$(cat "$NODE_PATH/version")" = locked
        test ! -w "$NODE_PATH"
        touch "$HOME/created"
        chmod 600 "$HOME/created"
        echo main >> trace
        setsid sleep 60 &
        echo $! > "$HOME/detached"
        sleep 0.05
    "#,
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o600))?;
    symlink("../../key", project.join("private"))?;
    fs::write(data.join("scripts/root.sh"), "echo main >> trace")?;
    let npm = temp.join("npm");
    fs::write(
        &npm,
        r#"#!/bin/sh
        set -eu
        test "$*" = "--prefix $PWD ci"
        test "$npm_config_cache" = "$PWD/.npm"
        test "$(cat package.json)" = manifest
        mkdir node_modules
        cp package-lock.json node_modules/version
        chmod 644 node_modules/version
    "#,
    )?;
    fs::set_permissions(npm, fs::Permissions::from_mode(0o755))?;
    fs::write(data.join("key"), [0u8; 32])?;
    fs::set_permissions(data.join("key"), fs::Permissions::from_mode(0o644))?;
    let id = |name: &str| format!("test-{}-{name}", std::process::id());
    let home = |name: &str| Path::new("/tmp/sdeck").join(id(name));
    let cases = [
        ("main", "demo/main.sh", "", ""),
        ("root", "root.sh", "", ""),
        ("custom", "demo/main.sh", "output/sub", "echo main >> trace"),
        (
            "plain",
            "",
            "",
            r#"test "$PWD" = "$HOME" && echo main >> trace"#,
        ),
        (
            "timed",
            "",
            "nested/dir",
            r#"setsid sleep 60 & echo $! > "$HOME/detached"; wait"#,
        ),
    ];
    let tasks = cases.map(|(name, path, cwd, command)| json!({
        "id":id(name),"name":name,"path":path,"command":command,"cron":"@startup","enabled":true,
        "parallel":false,"pinned":false,"note":"","timeout":if name == "timed" { 1 } else { 5 },"retries":0,"interval":0,
        "jitter":0,"args":["one two"],"before":"test $UID = 10001 && echo before > trace",
        "after":"test $UID = 10001 && echo after >> trace","cwd":cwd,"keep":1,"read_dirs":[]
    }));
    let homes: Vec<_> = cases.iter().map(|case| home(case.0)).collect();
    for dir in &homes {
        ensure!(!dir.try_exists()?, "测试目录已存在");
    }
    let config = json!({
        "tasks":tasks,"variables":[],"channels":[],"session_hours":168,"page_size":20,
        "install_script_confirmed":true,"install_script":"test -f \"$NODE_PATH/version\" && echo shared > file",
        "history_limit":10000,"message_limit":500,"system_commands":["/usr/bin"]
    });
    let db = Connection::open(data.join("sdeck.db"))?;
    db.execute_batch("CREATE TABLE dependencies(id INTEGER PRIMARY KEY, manifest TEXT, lockfile TEXT, python TEXT NOT NULL DEFAULT '');
        INSERT INTO dependencies VALUES(1,'manifest','locked','');")?;
    db.execute(
        "CREATE TABLE config(id INTEGER PRIMARY KEY, body TEXT NOT NULL, root TEXT NOT NULL)",
        [],
    )?;
    db.execute(
        "INSERT INTO config VALUES(1,?,'scripts')",
        [config.to_string()],
    )?;
    drop(db);
    let process = Command::new(env!("CARGO_BIN_EXE_sdeck"))
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/local/bin:/usr/bin:/bin", temp.display()),
        )
        .env("TMPDIR", &temp)
        .env("SDECK_DATA", &data)
        .env("SDECK_LOG_DIR", data.join("logs"))
        .env("SDECK_LISTEN", "127.0.0.1:0")
        .env("SDECK_URL", "https://example.test")
        .env("OAUTH_AUTHORIZE_URL", "https://example.test/auth")
        .env("OAUTH_TOKEN_URL", "https://example.test/token")
        .env("OAUTH_USERINFO_URL", "https://example.test/user")
        .env("OAUTH_CLIENT_ID", "test")
        .env("OAUTH_CLIENT_SECRET", "test")
        .env("OAUTH_ALLOWED_IDS", "1")
        .spawn()?;
    let mut panel = Panel {
        temp,
        process,
        homes,
    };
    let info = fs::metadata(data.join("sdeck.db"))?;
    let path = data.join(format!("logs/sdeck-{}-{}/runs.db", info.dev(), info.ino()));
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        ensure!(Instant::now() < deadline, "任务未按时结束");
        ensure!(panel.process.try_wait()?.is_none(), "面板提前退出");
        sleep(Duration::from_millis(25));
        if !path.exists() {
            continue;
        }
        let logs = Connection::open(&path)?;
        if !logs.table_exists(None, "runs")? {
            continue;
        }
        let count: i64 = logs.query_row(
            "SELECT count(*) FROM runs WHERE status!='running'",
            [],
            |r| r.get(0),
        )?;
        if count < cases.len() as i64 {
            continue;
        }
        for (name, ..) in cases {
            let expected = if name == "timed" {
                "timeout"
            } else {
                "success"
            };
            let (status, bytes): (String, Vec<u8>) = logs.query_row(
                "SELECT status,output FROM runs WHERE task=?",
                [id(name)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut text = String::new();
            ZlibDecoder::new(&bytes[..]).read_to_string(&mut text)?;
            assert_eq!(status, expected, "{name}: {text}");
            assert_eq!(fs::metadata(home(name))?.uid(), 10001);
        }
        for name in ["main", "timed"] {
            let pid = fs::read_to_string(home(name).join("detached")).context("后台进程未启动")?;
            while Path::new("/proc").join(pid.trim()).exists() {
                ensure!(Instant::now() < deadline, "后台进程未回收");
                sleep(Duration::from_millis(10));
            }
        }
        break;
    }
    for name in [
        "work",
        ".lock",
        "browsers",
        "node_modules",
        "package.json",
        "package-lock.json",
        ".npm",
        "venv",
    ] {
        assert!(!data.join(name).exists());
    }
    assert!(matches!(
        fs::File::open(&data)?.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    for dir in [
        data.join("scripts"),
        project.join("output/sub"),
        project,
        home("plain"),
    ] {
        assert_eq!(
            fs::read_to_string(dir.join("trace"))?,
            "before\nmain\nafter\n"
        );
    }
    assert_eq!(fs::metadata(home("main").join("created"))?.uid(), 10001);
    assert_eq!(fs::metadata(data.join("key"))?.uid(), 0);
    assert_eq!(
        fs::read_to_string(home("timed").join("nested/dir/trace"))?,
        "before\n"
    );
    Ok(())
}
