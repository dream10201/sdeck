# SDeck

Rust 脚本调度面板，支持 Node.js 和 Python。基于 [Baihu Panel 白虎面板](https://github.com/engigu/baihu-panel) 重构。Copyright 2025 engigu。

## 容器

`ghcr.io/dream10201/sdeck:latest` · `linux/amd64` / `linux/arm64`

```sh
docker run -d --name sdeck --restart unless-stopped \
  -p 127.0.0.1:8052:8052 -v sdeck-data:/data \
  --env-file .env ghcr.io/dream10201/sdeck:latest
```

## OAuth 2.0

授权码模式，支持 PKCE S256。回调地址为 `SDECK_URL` 加 `/oauth/callback`。除回环地址外，所有地址均须使用 HTTPS。

### OIDC 自动发现（Logto）

```dotenv
SDECK_URL=https://sdeck.example.com
OAUTH_DISCOVERY_URL=https://auth.example.com/oidc/.well-known/openid-configuration
OAUTH_CLIENT_ID=
OAUTH_CLIENT_SECRET=
OAUTH_ALLOWED_IDS=
TZ=Asia/Shanghai
```

启动时读取一次发现文档，校验 `issuer` 并加载授权、令牌和用户信息端点。发现失败时启动失败。默认 `OAUTH_SCOPE=openid`、`OAUTH_ID_FIELD=sub`，可显式覆盖。支持 `client_secret_post` 和 `client_secret_basic`。

### 手动端点（GitHub）

将 `OAUTH_DISCOVERY_URL` 替换为以下配置。

```dotenv
OAUTH_AUTHORIZE_URL=https://github.com/login/oauth/authorize
OAUTH_TOKEN_URL=https://github.com/login/oauth/access_token
OAUTH_USERINFO_URL=https://api.github.com/user
OAUTH_ID_FIELD=id
OAUTH_SCOPE=read:user
```

手动模式使用 `client_secret_post`，默认身份字段为 `id`，授权范围可选。配置了自动发现时忽略手动端点。

### 登录权限

`OAUTH_ALLOWED_IDS` 为逗号分隔的固定用户 ID。使用 Logto 时填写用户的 `sub`。`OAUTH_ID_FIELD` 指向用户信息 JSON 字段，支持点分路径。

所有获准登录的身份均有管理和执行代码的权限。脚本、依赖和面板以同一容器用户运行，只使用可信脚本、依赖与备份。

## 数据

- `/data` 包含 SQLite 数据库、脚本、依赖和机密密钥。容器用户 UID 为 1000。
- 执行记录和输出默认存放在 `/dev/shm` 的 tmpfs 中，容器重启后清空。日志库按条数和 24 MiB 容量清理最旧的已结束记录，运行中的记录保留。`SDECK_LOG_DIR` 可指定其他日志目录。
- 登录、调度和通知消息仍保存在 `/data/sdeck.db`。升级前的执行记录保留在原库中，不再出现在面板里。
- 面板 ZIP 备份包含配置和 UTF-8 脚本文件，不包含密钥、历史和依赖。跨实例恢复加密数据需要原 `/data/key`。
- SDeck 使用独立数据格式，不直接读取白虎面板数据库或备份。
- Cron 支持五段和含秒的六段表达式。超时、重试间隔和随机延迟的单位为秒。

## 本地运行

Linux，Rust、Node.js、npm、Python 3 和 venv。配置同上，`SDECK_LISTEN` 默认为 `127.0.0.1:8052`，`SDECK_DATA` 默认为 `./data`。

```sh
cargo test --locked
cargo run --locked --release
```
