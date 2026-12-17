# SDeck

Rust 脚本调度面板，支持 Node.js 和 Python。基于 [Baihu Panel 白虎面板](https://github.com/engigu/baihu-panel) 重构。Copyright 2025 engigu。

## 容器

`ghcr.io/dream10201/sdeck:latest` · `linux/amd64` / `linux/arm64`

```sh
docker run -d --name sdeck --restart unless-stopped \
  -p 127.0.0.1:8052:8052 -v sdeck-data:/data \
  --env-file .env ghcr.io/dream10201/sdeck:latest
```

每次发布时拉取 Node.js Current 和 Python 3 的最新稳定镜像。Python 虚拟环境按主次版本隔离，跨版本升级后需要为新环境安装依赖。

### 系统库

在「语言与依赖 → 系统库」中填写 Debian 包名，每行一个。保存时立即安装，启动时自动补装缺失的包。清单随配置持久化，软件包由 APT 安装到容器系统。移出清单不会卸载软件包。

系统库安装需要可写的容器根文件系统、root 用户（`--user 0:0`）和 APT 所需的权限。默认容器用户为 UID 1000。

## OAuth 2.0

选择一组配置写入 `.env`，替换示例域名并填入应用凭据和用户 ID。以下示例的回调地址均为 `https://sdeck.example.com/oauth/callback`。除回环地址外，所有地址均须使用 HTTPS。

### GitHub OAuth App

在 GitHub OAuth App 中填写回调地址。使用应用的 Client ID 和 Client Secret，`OAUTH_ALLOWED_IDS` 填写 GitHub 用户的数字 ID。

```dotenv
SDECK_URL=https://sdeck.example.com
OAUTH_AUTHORIZE_URL=https://github.com/login/oauth/authorize
OAUTH_TOKEN_URL=https://github.com/login/oauth/access_token
OAUTH_USERINFO_URL=https://api.github.com/user
OAUTH_CLIENT_ID=
OAUTH_CLIENT_SECRET=
OAUTH_ALLOWED_IDS=
OAUTH_ID_FIELD=id
OAUTH_SCOPE=read:user
TZ=Asia/Shanghai
```

手动模式使用 `client_secret_post`，默认身份字段为 `id`，授权范围可选。

### OIDC Discovery（Logto）

在 Logto 的传统 Web 应用中填写回调地址。使用应用的 App ID 和 App Secret，`OAUTH_ALLOWED_IDS` 填写 Logto 用户 ID（`sub`）。

```dotenv
SDECK_URL=https://sdeck.example.com
OAUTH_DISCOVERY_URL=https://auth.example.com/oidc/.well-known/openid-configuration
OAUTH_CLIENT_ID=
OAUTH_CLIENT_SECRET=
OAUTH_ALLOWED_IDS=
TZ=Asia/Shanghai
```

配置 `OAUTH_DISCOVERY_URL` 后，SDeck 忽略手动端点，启动时读取一次发现文档并校验 `issuer`。发现失败会阻止服务启动。默认使用 `OAUTH_SCOPE=openid` 和 `OAUTH_ID_FIELD=sub`，支持 `client_secret_post` 和 `client_secret_basic`。

### 登录权限

授权码模式支持 PKCE S256。`OAUTH_ALLOWED_IDS` 可填写多个用户 ID，以英文逗号分隔。`OAUTH_ID_FIELD` 指向用户信息 JSON 字段，支持点分路径。

所有获准登录的身份均有管理和执行代码的权限。脚本、依赖和面板以同一容器用户运行，只使用可信脚本、依赖与备份。

## 数据

- `/data` 包含 SQLite 数据库、脚本、语言依赖和机密密钥。
- 新任务默认注入全部启用的变量与机密。升级前已限制变量范围的任务沿用原配置。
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
