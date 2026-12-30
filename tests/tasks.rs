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
    data: PathBuf,
    process: Child,
}

impl Drop for Panel {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.data);
    }
}

#[test]
fn tasks_drop_privileges_and_reap_detached_processes() -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let data = std::env::temp_dir().join(format!("sdeck-uid-{}", std::process::id()));
    fs::create_dir(&data)?;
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
        for f in ../../key ../../sdeck.db ../../sdeck.db-wal ../../sdeck.db-shm ../../.lock private; do
            test -f "$f"
            test ! -r "$f"
            test ! -w "$f"
        done
        test "$(cat "$PLAYWRIGHT_BROWSERS_PATH/file")" = shared
        test ! -w "$PLAYWRIGHT_BROWSERS_PATH/file"
        test "$(cat "$HOME/old")" = old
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
    fs::create_dir_all(data.join("work/main"))?;
    fs::write(data.join("work/main/old"), "old")?;
    fs::create_dir(data.join("browsers"))?;
    fs::write(data.join("browsers/file"), "shared")?;
    fs::write(data.join("key"), [0u8; 32])?;
    fs::set_permissions(data.join("key"), fs::Permissions::from_mode(0o644))?;
    let task = json!({
        "id":"main","name":"job","path":"demo/main.sh","cron":"@startup","enabled":true,
        "parallel":false,"pinned":false,"note":"","timeout":5,"retries":0,"interval":0,
        "jitter":0,"args":["one two"],"before":"test $UID = 10001 && echo before > trace",
        "after":"test $UID = 10001 && echo after >> trace","cwd":"","keep":1,"read_dirs":[]
    });
    let mut timed = task.clone();
    timed["id"] = json!("timed");
    timed["path"] = json!("");
    timed["cwd"] = json!("nested/dir");
    timed["command"] = json!("setsid sleep 60 & echo $! > \"$HOME/detached\"; wait");
    timed["timeout"] = json!(1);
    let config = json!({
        "tasks":[task,timed],"variables":[],"channels":[],"session_hours":168,"page_size":20,
        "history_limit":10000,"message_limit":500,"system_commands":["/usr/bin"]
    });
    let db = Connection::open(data.join("sdeck.db"))?;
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
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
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
    let mut panel = Panel { data, process };
    let data = &panel.data;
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
        if count < 2 {
            continue;
        }
        for (id, expected) in [("main", "success"), ("timed", "timeout")] {
            let (status, bytes): (String, Vec<u8>) =
                logs.query_row("SELECT status,output FROM runs WHERE task=?", [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            let mut text = String::new();
            ZlibDecoder::new(&bytes[..]).read_to_string(&mut text)?;
            assert_eq!(status, expected, "{text}");
            let pid = fs::read_to_string(data.join("work").join(id).join("detached"))
                .context("后台进程未启动")?;
            while Path::new("/proc").join(pid.trim()).exists() {
                ensure!(Instant::now() < deadline, "后台进程未回收");
                sleep(Duration::from_millis(10));
            }
        }
        break;
    }
    assert_eq!(
        fs::read_to_string(project.join("trace"))?,
        "before\nmain\nafter\n"
    );
    assert_eq!(fs::metadata(data.join("work/main/created"))?.uid(), 10001);
    assert_eq!(fs::metadata(data.join("key"))?.uid(), 0);
    assert_eq!(
        fs::read_to_string(data.join("work/timed/nested/dir/trace"))?,
        "before\n"
    );
    Ok(())
}
