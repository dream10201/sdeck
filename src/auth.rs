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

struct Endpoints {
    authorize: Url,
    token: Url,
    profile: Url,
    basic_auth: bool,
}

impl Endpoints {
    async fn discover(http: &reqwest::Client, address: &str) -> Result<Self> {
        let url = endpoint(address).context("OAUTH_DISCOVERY_URL 无效")?;
        let issuer = address
            .strip_suffix("/.well-known/openid-configuration")
            .filter(|_| url.query().is_none())
            .context("OAUTH_DISCOVERY_URL 应以 /.well-known/openid-configuration 结尾")?;
        let mut response = http
            .get(url)
            .header(header::ACCEPT, "application/json")
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "发现端点返回 {}",
            response.status()
        );
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                body.len() + chunk.len() <= 128 * 1024,
                "发现文档超过 128 KiB"
            );
            body.extend_from_slice(&chunk);
        }
        Self::from_document(issuer, &body)
    }

    fn from_document(issuer: &str, body: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Metadata {
            issuer: String,
            authorization_endpoint: String,
            token_endpoint: String,
            userinfo_endpoint: String,
            token_endpoint_auth_methods_supported: Option<Vec<String>>,
        }
        let doc: Metadata = serde_json::from_slice(body).context("OIDC 发现文档无效")?;
        ensure!(
            doc.issuer.strip_suffix('/').unwrap_or(&doc.issuer) == issuer,
            "OIDC issuer 与发现地址不匹配"
        );
        let checked = |name: &str, value: &str| -> Result<Url> {
            let url = endpoint(value).with_context(|| format!("{name} 无效"))?;
            ensure!(
                url.scheme() == "https" || issuer.starts_with("http://"),
                "{name} 不能降级为 HTTP"
            );
            Ok(url)
        };
        let basic_auth = match doc.token_endpoint_auth_methods_supported {
            None => true,
            Some(methods) if methods.iter().any(|m| m == "client_secret_post") => false,
            Some(methods) if methods.iter().any(|m| m == "client_secret_basic") => true,
            _ => bail!("身份源不支持 client_secret_post 或 client_secret_basic"),
        };
        Ok(Self {
            authorize: checked("authorization_endpoint", &doc.authorization_endpoint)?,
            token: checked("token_endpoint", &doc.token_endpoint)?,
            profile: checked("userinfo_endpoint", &doc.userinfo_endpoint)?,
            basic_auth,
        })
    }
}

pub struct OAuth {
    endpoints: Endpoints,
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
    pub async fn load(http: &reqwest::Client) -> Result<Self> {
        let setting = |name: &str| env::var(name).ok().filter(|v| !v.trim().is_empty());
        let required = |name: &str| setting(name).with_context(|| format!("未配置 {name}"));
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
        let client = required("OAUTH_CLIENT_ID")?;
        let secret = required("OAUTH_CLIENT_SECRET")?;
        let (endpoints, field, scope) = if let Some(address) = setting("OAUTH_DISCOVERY_URL") {
            (
                Endpoints::discover(http, address.trim())
                    .await
                    .context("OIDC 自动发现失败")?,
                "sub",
                "openid",
            )
        } else {
            (
                Endpoints {
                    authorize: endpoint(&required("OAUTH_AUTHORIZE_URL")?)?,
                    token: endpoint(&required("OAUTH_TOKEN_URL")?)?,
                    profile: endpoint(&required("OAUTH_USERINFO_URL")?)?,
                    basic_auth: false,
                },
                "id",
                "",
            )
        };
        Ok(Self {
            endpoints,
            client,
            secret,
            callback: base.join("oauth/callback")?.into(),
            field: setting("OAUTH_ID_FIELD").unwrap_or_else(|| field.into()),
            scope: setting("OAUTH_SCOPE").unwrap_or_else(|| scope.into()),
            allowed,
            pending: Mutex::default(),
            sessions: Mutex::default(),
        })
    }

    pub fn provider(&self) -> &str {
        self.endpoints.authorize.host_str().unwrap_or_default()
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
        let mut request = client
            .post(self.endpoints.token.clone())
            .header(header::ACCEPT, "application/json");
        let mut form = vec![
            ("code", code),
            ("redirect_uri", &self.callback),
            ("grant_type", "authorization_code"),
            ("code_verifier", verifier),
        ];
        if self.endpoints.basic_auth {
            request = request.basic_auth(&self.client, Some(&self.secret));
        } else {
            form.extend([
                ("client_id", self.client.as_str()),
                ("client_secret", self.secret.as_str()),
            ]);
        }
        let token: Value = request
            .form(&form)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let token = token["access_token"].as_str().context("授权失败")?;
        let info: Value = client
            .get(self.endpoints.profile.clone())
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
    let mut url = auth.endpoints.authorize.clone();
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

    #[tokio::test]
    async fn discover_logto_endpoints() -> Result<()> {
        use axum::{Json, Router, routing::get};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let issuer = format!("http://{}/oidc", listener.local_addr()?);
        let metadata = serde_json::json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/auth"),
            "token_endpoint": format!("{issuer}/token"),
            "userinfo_endpoint": format!("{issuer}/me"),
            "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"]
        });
        let app = Router::new().route(
            "/oidc/.well-known/openid-configuration",
            get(|| async move { Json(metadata) }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let url = format!("{issuer}/.well-known/openid-configuration");
        let http = reqwest::Client::builder().no_proxy().build()?;
        let endpoints = Endpoints::discover(&http, &url).await?;
        server.abort();
        assert_eq!(endpoints.authorize.path(), "/oidc/auth");
        assert_eq!(endpoints.token.path(), "/oidc/token");
        assert_eq!(endpoints.profile.path(), "/oidc/me");
        assert!(!endpoints.basic_auth);
        Ok(())
    }

    #[test]
    fn validate_discovery_metadata() {
        let issuer = "https://auth.example.com/oidc";
        let mut doc = serde_json::json!({
            "issuer": issuer,
            "authorization_endpoint": "https://auth.example.com/auth",
            "token_endpoint": "https://auth.example.com/token",
            "userinfo_endpoint": "https://auth.example.com/me"
        });
        let parse = |doc: &Value| Endpoints::from_document(issuer, doc.to_string().as_bytes());
        assert!(parse(&doc).unwrap().basic_auth);
        for (key, value) in [
            (
                "issuer",
                serde_json::json!("https://auth.example.com/other"),
            ),
            (
                "token_endpoint",
                serde_json::json!("http://localhost/token"),
            ),
            ("authorization_endpoint", serde_json::json!("file:///tmp")),
            ("userinfo_endpoint", Value::Null),
            (
                "token_endpoint_auth_methods_supported",
                serde_json::json!(["none"]),
            ),
        ] {
            let old = doc[key].take();
            doc[key] = value;
            assert!(parse(&doc).is_err(), "{key}");
            doc[key] = old;
        }
    }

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
