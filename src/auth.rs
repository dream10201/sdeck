use crate::{Api, App, Error};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    extract::{Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use reqwest::Url;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    env,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("系统随机数不可用");
    bytes
}

pub fn endpoint(value: &str) -> Result<Url> {
    let url = Url::parse(value).context("地址无效")?;
    ensure!(
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && (url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))),
        "地址须为 HTTPS 或本机 HTTP"
    );
    Ok(url)
}

#[derive(Clone)]
pub struct User {
    pub id: String,
    until: Instant,
    active: Arc<AtomicBool>,
}

impl User {
    pub fn valid(&self) -> bool {
        self.until > Instant::now() && self.active.load(Ordering::Relaxed)
    }
}

pub struct OAuth {
    pub authorize: Url,
    token: Url,
    profile: Url,
    client: String,
    secret: String,
    pub callback: String,
    field: String,
    scope: String,
    allowed: Vec<String>,
    pending: Mutex<HashMap<String, (Instant, String)>>,
    sessions: Mutex<HashMap<String, User>>,
}

impl OAuth {
    pub fn load() -> Result<Self> {
        let required = |name: &str| {
            env::var(name)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .with_context(|| format!("未配置 {name}"))
        };
        let base = endpoint(&required("SDECK_URL")?)?;
        ensure!(
            base.path() == "/" && base.query().is_none(),
            "SDECK_URL 仅包含协议、主机和端口"
        );
        let allowed: Vec<_> = required("OAUTH_ALLOWED_IDS")?
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
            .collect();
        ensure!(!allowed.is_empty(), "请指定允许登录的身份 ID");
        Ok(Self {
            authorize: endpoint(&required("OAUTH_AUTHORIZE_URL")?)?,
            token: endpoint(&required("OAUTH_TOKEN_URL")?)?,
            profile: endpoint(&required("OAUTH_USERINFO_URL")?)?,
            client: required("OAUTH_CLIENT_ID")?,
            secret: required("OAUTH_CLIENT_SECRET")?,
            callback: base.join("oauth/callback")?.into(),
            field: env::var("OAUTH_ID_FIELD").unwrap_or_else(|_| "id".into()),
            scope: env::var("OAUTH_SCOPE").unwrap_or_default(),
            allowed,
            pending: Mutex::default(),
            sessions: Mutex::default(),
        })
    }

    fn cookie(&self, name: &str, value: &str, seconds: u64) -> String {
        let secure = if self.callback.starts_with("https:") {
            "; Secure"
        } else {
            ""
        };
        format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={seconds}{secure}")
    }

    async fn exchange(
        &self,
        client: &reqwest::Client,
        code: &str,
        verifier: &str,
    ) -> Result<String> {
        let token: Value = client
            .post(self.token.clone())
            .header(header::ACCEPT, "application/json")
            .form(&[
                ("client_id", self.client.as_str()),
                ("client_secret", &self.secret),
                ("code", code),
                ("redirect_uri", &self.callback),
                ("grant_type", "authorization_code"),
                ("code_verifier", verifier),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let token = token["access_token"].as_str().context("授权失败")?;
        let info: Value = client
            .get(self.profile.clone())
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let mut id = &info;
        for key in self.field.split('.') {
            id = &id[key];
        }
        match id {
            Value::String(s) if !s.is_empty() => Ok(s.clone()),
            Value::Number(n) => Ok(n.to_string()),
            _ => bail!("缺少身份字段"),
        }
    }
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

pub async fn login(State(app): State<App>) -> Api<Response> {
    let auth = &app.auth;
    let state = BASE64.encode(random::<32>());
    let verifier = BASE64.encode(random::<32>());
    let challenge = BASE64.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    let mut pending = auth.pending.lock().unwrap();
    pending.retain(|_, (expires, _)| *expires > Instant::now());
    if pending.len() >= 512 {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "请稍后再试".into()));
    }
    pending.insert(
        state.clone(),
        (Instant::now() + Duration::from_secs(300), verifier),
    );
    let mut url = auth.authorize.clone();
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &auth.client)
        .append_pair("redirect_uri", &auth.callback)
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    if !auth.scope.is_empty() {
        url.query_pairs_mut().append_pair("scope", &auth.scope);
    }
    Ok((
        [(header::SET_COOKIE, auth.cookie("oauth", &state, 300))],
        Redirect::to(url.as_str()),
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
}

pub async fn callback(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<Callback>,
) -> Api<Response> {
    let auth = &app.auth;
    let deny = || Redirect::to("/?denied").into_response();
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return Ok(deny());
    };
    if cookie(&headers, "oauth") != Some(state.as_str()) {
        return Ok(deny());
    }
    let Some((until, verifier)) = auth.pending.lock().unwrap().remove(&state) else {
        return Ok(deny());
    };
    if until <= Instant::now() {
        return Ok(deny());
    }
    let Ok(id) = auth.exchange(&app.http, &code, &verifier).await else {
        return Ok(deny());
    };
    if !auth.allowed.contains(&id) {
        return Ok(deny());
    }
    let name = id.clone();
    let seconds = app
        .query(move |db| {
            db.message("登录", &format!("OAuth 2.0 · {name}"))?;
            Ok(db.config.session_hours * 3600)
        })
        .await?;
    app.changed();
    let sid = BASE64.encode(random::<32>());
    let mut sessions = auth.sessions.lock().unwrap();
    sessions.retain(|_, u| u.valid());
    if sessions.len() >= 1024 {
        return Ok(deny());
    }
    sessions.insert(
        sid.clone(),
        User {
            id,
            until: Instant::now() + Duration::from_secs(seconds),
            active: Arc::new(AtomicBool::new(true)),
        },
    );
    Ok((
        [
            (header::SET_COOKIE, auth.cookie("oauth", "", 0)),
            (header::SET_COOKIE, auth.cookie("sid", &sid, seconds)),
        ],
        Redirect::to("/"),
    )
        .into_response())
}

pub async fn require_user(
    State(app): State<App>,
    mut request: Request,
    next: Next,
) -> Api<Response> {
    if request.method() != Method::GET && request.headers().get("x-sdeck").is_none_or(|v| v != "1")
    {
        return Err(Error(StatusCode::FORBIDDEN, "请求来源无效".into()));
    }
    let user = cookie(request.headers(), "sid")
        .and_then(|s| app.auth.sessions.lock().unwrap().get(s).cloned())
        .filter(User::valid)
        .ok_or_else(|| Error(StatusCode::UNAUTHORIZED, "请登录".into()))?;
    request.extensions_mut().insert(user);
    Ok(next.run(request).await)
}

pub async fn logout(State(app): State<App>, headers: HeaderMap) -> impl IntoResponse {
    if let Some(user) =
        cookie(&headers, "sid").and_then(|s| app.auth.sessions.lock().unwrap().remove(s))
    {
        user.active.store(false, Ordering::Relaxed);
        app.changed();
    }
    (
        [(header::SET_COOKIE, app.auth.cookie("sid", "", 0))],
        StatusCode::NO_CONTENT,
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_allows_plain_http() {
        for u in [
            "http://127.0.0.1:8052",
            "http://[::1]/me",
            "https://identity.example/token",
        ] {
            assert!(endpoint(u).is_ok());
        }
        for u in [
            "http://localhost.example",
            "http://10.0.0.1",
            "https://x:y@example.com",
            "file:///tmp",
        ] {
            assert!(endpoint(u).is_err());
        }
    }

    #[test]
    fn exact_session_cookie() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            "other_sid=a; sid=one; oauth=two".parse().unwrap(),
        );
        assert_eq!(cookie(&h, "sid"), Some("one"));
        assert_eq!(cookie(&h, "id"), None);
    }
}
