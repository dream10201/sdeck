mod auth;
mod files;
mod jobs;
mod packages;
mod runner;
mod store;

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    env, fs,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, watch};
use tokio_stream::{StreamExt, wrappers::WatchStream};

type App = Arc<Panel>;
type Api<T = Json<Value>> = Result<T, Error>;

struct Panel {
    auth: auth::OAuth,
    http: reqwest::Client,
    data: PathBuf,
    db: Mutex<store::Store>,
    jobs: Mutex<HashMap<i64, jobs::Job>>,
    schedule: Notify,
    events: watch::Sender<u64>,
    snapshot: tokio::sync::Mutex<Option<store::Snapshot>>,
}

impl Panel {
    fn changed(&self) {
        self.events.send_modify(|n| *n = n.saturating_add(1));
    }

    async fn query<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut store::Store) -> Result<T> + Send + 'static,
    ) -> Api<T> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || f(&mut app.db.lock().unwrap()))
            .await
            .map_err(anyhow::Error::from)?
            .map_err(Error::from)
    }
}

struct Error(StatusCode, String);

impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        if e.chain().any(|cause| {
            cause.is::<rusqlite::Error>()
                || cause.is::<std::io::Error>()
                || cause.is::<tokio::task::JoinError>()
        }) {
            eprintln!("{e:#}");
            Self(
                StatusCode::INTERNAL_SERVER_ERROR,
                "操作失败，请检查服务日志".into(),
            )
        } else {
            Self(StatusCode::BAD_REQUEST, e.to_string())
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}

async fn events(
    State(app): State<App>,
    axum::Extension(user): axum::Extension<auth::User>,
) -> impl IntoResponse {
    let stream = WatchStream::new(app.events.subscribe())
        .take_while(move |n| *n != u64::MAX && user.valid())
        .map(|n| Ok::<_, Infallible>(Event::default().data(n.to_string())));
    Sse::new(stream).keep_alive(Default::default())
}

async fn security(req: axum::extract::Request, next: middleware::Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert("no-store".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert("x-accel-buffering", "no".parse().unwrap());
    headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    headers.insert(header::CONTENT_SECURITY_POLICY, "default-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'; object-src 'none'".parse().unwrap());
    res
}

fn asset(mime: &'static str, raw: &'static [u8]) -> axum::routing::MethodRouter<App> {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(raw).unwrap();
    let compressed = Bytes::from(encoder.finish().unwrap());
    let tag = format!(r#"W/"{}""#, files::hash(raw));
    get(move |headers: HeaderMap| {
        let tag = tag.clone();
        let compressed = compressed.clone();
        async move {
            let mut response = if headers
                .get(header::IF_NONE_MATCH)
                .is_some_and(|v| v == tag.as_str())
            {
                StatusCode::NOT_MODIFIED.into_response()
            } else if headers
                .get(header::ACCEPT_ENCODING)
                .and_then(|s| s.to_str().ok())
                .is_some_and(|s| s.split(',').any(|v| v.trim() == "gzip"))
            {
                ([(header::CONTENT_ENCODING, "gzip")], compressed).into_response()
            } else {
                Bytes::from_static(raw).into_response()
            };
            let h = response.headers_mut();
            h.insert(header::CONTENT_TYPE, mime.parse().unwrap());
            h.insert(header::ETAG, tag.parse().unwrap());
            h.insert(header::VARY, "Accept-Encoding".parse().unwrap());
            h.insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
            response
        }
    })
}

fn router(app: App) -> Router {
    let api = Router::new()
        .route("/state", get(store::state))
        .route("/config", post(store::save))
        .route("/variables/value", post(store::variable_value))
        .route("/history", get(store::history).delete(store::clear))
        .route(
            "/messages",
            get(store::messages)
                .post(store::read_messages)
                .delete(store::clear_messages),
        )
        .route(
            "/files",
            get(files::list)
                .post(files::edit)
                .layer(DefaultBodyLimit::max(files::MAX_TEXT * 6 + 4096)),
        )
        .route("/file", get(files::read).put(files::upload))
        .route("/download", get(files::download))
        .route("/backup", get(files::backup))
        .route("/restore", post(files::restore))
        .route("/extract", post(files::extract))
        .route("/packages", get(packages::list).post(packages::change))
        .route("/packages/system", post(packages::apply_system))
        .route("/run/{id}", post(jobs::run))
        .route("/stop/{id}", post(jobs::stop))
        .route("/output/{id}", get(jobs::output))
        .route("/notify/{id}", post(jobs::test_notice))
        .route("/events", get(events))
        .route("/logout", post(auth::logout))
        .route_layer(middleware::from_fn_with_state(
            app.clone(),
            auth::require_user,
        ));
    Router::new()
        .nest("/api", api)
        .route(
            "/api/v1/ping",
            get(|| async { Json(json!({"message":"pong"})) }),
        )
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .route("/oauth/login", get(auth::login))
        .route("/oauth/callback", get(auth::callback))
        .route(
            "/",
            asset(
                "text/html; charset=utf-8",
                include_bytes!("../web/index.html"),
            ),
        )
        .route(
            "/app.js",
            asset(
                "text/javascript; charset=utf-8",
                include_bytes!("../web/app.js"),
            ),
        )
        .route(
            "/style.css",
            asset(
                "text/css; charset=utf-8",
                include_bytes!("../web/style.css"),
            ),
        )
        .layer(middleware::from_fn(security))
        .with_state(app)
}

fn main() -> Result<std::process::ExitCode> {
    if env::args_os().nth(1).is_some_and(|arg| arg == "--task") {
        return runner::supervise();
    }
    anyhow::ensure!(
        unsafe { libc::geteuid() } == 0,
        "面板需要以 root 启动以切换任务用户"
    );
    serve()?;
    Ok(std::process::ExitCode::SUCCESS)
}

#[tokio::main(worker_threads = 2)]
async fn serve() -> Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("sdeck")
        .build()?;
    let auth = auth::OAuth::load(&http).await?;
    let data = PathBuf::from(env::var_os("SDECK_DATA").unwrap_or_else(|| "data".into()));
    fs::create_dir_all(&data)?;
    let data = data.canonicalize()?;
    let logs = PathBuf::from(env::var_os("SDECK_LOG_DIR").unwrap_or_else(|| "/dev/shm".into()));
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(data.join(".lock"))?;
    lock.try_lock().context("已有实例正在使用该目录")?;
    files::protect_panel(&data)?;
    let db = store::Store::open(&data, &logs)?;
    files::prepare_tasks(&data, &db.root)?;
    let app = Arc::new(Panel {
        auth,
        http,
        db: Mutex::new(db),
        data,
        jobs: Mutex::default(),
        schedule: Notify::new(),
        events: watch::channel(0).0,
        snapshot: tokio::sync::Mutex::new(None),
    });
    let addr = env::var("SDECK_LISTEN").unwrap_or_else(|_| "127.0.0.1:8052".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("SDeck {addr}");
    let install = packages::startup(&app)?;
    let startup = app.clone();
    let scheduler = tokio::spawn(async move {
        if let Some(install) = install
            && let Err(e) = install.await
        {
            eprintln!("启动安装异常 {e}");
        }
        jobs::scheduler(startup).await
    });
    let shutdown = app.clone();
    axum::serve(listener, router(app.clone()))
        .with_graceful_shutdown(async move {
            use tokio::signal::unix::{SignalKind, signal};
            let mut term = signal(SignalKind::terminate()).unwrap();
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
            scheduler.abort();
            shutdown.events.send_replace(u64::MAX);
            for job in shutdown.jobs.lock().unwrap().values() {
                job.stop();
            }
        })
        .await?;
    for _ in 0..100 {
        if app.jobs.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}
