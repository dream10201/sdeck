# SDeck

Rust 任务调度面板，支持脚本、Linux 可执行文件、JAR 和自定义命令。基于 [Baihu Panel 白虎面板](https://github.com/engigu/baihu-panel) 重构。Copyright 2025 engigu。

## 容器

`ghcr.io/dream10201/sdeck:latest` · `linux/amd64` / `linux/arm64`

```sh
docker run -d --name sdeck --restart unless-stopped \
  -p 127.0.0.1:8052:8052 -v sdeck-data:/data \
  --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
  --env-file .env ghcr.io/dream10201/sdeck:latest
```

每次发布时拉取 Node.js Current 和 Python 3 的最新稳定镜像。`/tmp` 需要允许执行程序，并有足够空间容纳依赖、下载缓存和浏览器。

### 下载代理与后台安装

「语言与依赖 → 下载代理」可设置 HTTP 或 HTTPS 代理，支持 `http://[用户名:密码@]主机:端口`。地址加密保存，面板只显示协议、主机和端口。代理在操作开始时生效，APT、安装脚本、npm 和 pip 可读取代理环境变量，普通任务不会继承该设置。

依赖操作提交后在后台依次执行。「语言与依赖」显示队列、当前阶段和最近的执行结果，完成后自动刷新清单。失败信息写入消息记录。刷新或关闭页面不影响安装，服务重启会清空队列。

面板安装、重装或卸载成功后，`sdeck.db` 保存 npm 的 `package.json`、`package-lock.json` 和 Python 包的具体版本。容器启动时使用 `npm ci` 和 pip 恢复依赖，需要能访问包源。恢复失败时保留原清单，可在「语言与依赖」中重试启动安装。

### 启动安装

「语言与依赖 → 启动安装」可分别填写系统库和 Bash 安装脚本。服务启动时先补装缺失的系统库，再恢复面板管理的 Node.js 和 Python 依赖，最后运行脚本。两项均可留空，总限时 10 分钟。启动安装期间面板可用，调度器等待安装结束。

- 系统库每行填写一个 Debian 包名。APT 安装需要可写的容器根文件系统和 APT 所需的权限。移出清单不会卸载软件包。
- 安装脚本、APT、npm 和 pip 以面板的 root 身份运行，可读写面板数据库和密钥。仅使用可信脚本和依赖。恢复备份会清除脚本的确认状态。标记为「待确认」的脚本需在「启动安装」中确认后才会执行。
- 脚本使用 Bash 的 `-e -o pipefail`，工作目录为 `/tmp/sdeck-deps/browsers`，`HOME` 为 `/tmp/sdeck-deps`。启动时清空继承的环境变量，优先使用 Python 虚拟环境和 `node_modules/.bin` 中的命令。面板变量不注入安装脚本。
- 安装 Python 或 Node.js 的 `playwright` 包后，在启动安装脚本中填写 `playwright install chromium`，每次容器启动时重新下载浏览器。具备 APT 安装权限时，`playwright install --with-deps chromium` 可同时安装系统依赖。安装脚本和任务共用 `PLAYWRIGHT_BROWSERS_PATH=/tmp/sdeck-deps/browsers`，任务对该目录只有读取和执行权限。

## 运行命令

选择任务文件后自动填入命令，也可直接填写非交互式 Bash 命令。自定义命令中，`"$SDECK_FILE"` 表示所选文件的绝对路径，`"$@"` 表示逐行填写的任务参数。不绑定文件时 `SDECK_FILE` 为空。

前置和后置命令选填，支持多行 Bash，可使用同样的任务文件和参数。每次尝试按前置命令、主任务、后置命令的顺序执行。前置命令以非零状态退出时跳过主任务。前置命令或主任务以非零状态退出后仍执行后置命令。任一阶段失败则本次尝试失败。超时或手动停止会中断整个流程。

| 文件 | 默认运行方式 |
| --- | --- |
| `.py` | `python3 -u -B "$SDECK_FILE" "$@"` |
| `.js`、`.mjs`、`.cjs` | `node "$SDECK_FILE" "$@"` |
| `.sh`、`.bash` | `bash "$SDECK_FILE" "$@"` |
| `.jar` | `java -jar "$SDECK_FILE" "$@"` |
| 其他文件 | `"$SDECK_FILE" "$@"` |

镜像内置 Bash、Node.js 和 Python。JAR 需要 Java 运行环境，可在启动安装中添加 `default-jre-headless`。Linux 程序需匹配容器架构和运行库，文件所在挂载点须允许执行。

脚本编辑器和任务文件选择器按目录加载，每页最多 100 项。搜索只匹配当前目录。新建文件、上传和解压默认使用当前目录。

上传支持任意文件类型，单文件上限 1 GiB。ELF 和带 `#!` 首行的文件自动获得所有者执行权限。4 MiB 以内的 UTF-8 文本可在线编辑。ZIP 解压和备份最多包含 65,534 个文件及目录，文件总量上限为 2 GiB。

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

所有获准登录的身份均有管理和执行代码的权限。只使用可信的身份源、依赖和备份。

## 任务运行用户

面板以容器内的 root 身份运行。所有普通任务、自定义命令和前后置命令均切换到 `sdeck-task`（UID 和 GID 均为 10001），清空附加组和继承的环境变量，禁止通过执行程序提权。切换用户失败时任务无法启动。

- 任务按 Linux 用户权限访问系统软件、配置文件、网络和 `/tmp`。数据库、密钥和执行日志由面板用户独占。
- 所有任务共用同一个用户，可以互相读写脚本和临时目录，也可能读取其他运行中任务的环境变量。仅运行可信脚本。不同信任范围的任务应使用独立容器和数据卷。
- 选择任务文件后，默认从文件所在目录运行。纯命令默认从 `/tmp/sdeck/<任务 ID>` 运行。工作子目录相对于默认目录，不存在时自动创建。
- 前置命令、主任务和后置命令各自启动独立进程，使用相同的初始工作目录和变量授权。`HOME` 默认为 `/tmp/sdeck/<任务 ID>`，`TMPDIR` 默认为 `/tmp`。命令优先从 Python 虚拟环境和 `node_modules/.bin` 查找。
- 新建任务默认不授予面板变量。按标签或名称筛选后可以批量勾选。每条变量独立授权，新增同名项或更改标签不会扩大授权范围。
- 同名变量只合并任务已选且启用的项。按环境变量列表顺序用 `&` 连接，保留重复值。单项直接使用原值，没有符合条件的项则不注入。
- 变量值加密存储，列表隐藏原值。编辑时显示所选变量的原值，留空保存时保留原值。日志遮盖已注入变量的原值。

## 数据

- `/data` 必须是专用数据卷，支持 Linux 所有者、权限设置和目录锁。升级前先停止旧实例。
- 数据库中没有依赖清单时，首次启动会导入旧卷中的 npm 清单、锁文件和当前 Python 主次版本虚拟环境的已装包版本。导入时将旧的 `/data/node_modules` 改名为 `node_modules.old`，其他旧文件保留在原处。
- 使用上述 tmpfs 挂载时，容器重启会清空 `/tmp`，包括任务的 `HOME` 和 `/tmp/sdeck-deps` 下的 Node.js 依赖、Python 虚拟环境、npm 缓存和浏览器。升级后不再使用 `/data/work`。
- 执行记录和输出默认存放在 `/dev/shm` 的 tmpfs 中，容器重启后清空。日志库按条数和 24 MiB 容量清理最旧的已结束记录，运行中的记录保留。`SDECK_LOG_DIR` 可指定其他日志目录。
- 登录、调度和通知消息保存在 `/data/sdeck.db`。
- 面板 ZIP 备份包含配置和所有任务文件，不包含密钥、历史、临时目录和依赖清单。跨实例恢复加密数据需要原 `/data/key`。
- SDeck 使用独立数据格式，不直接读取白虎面板数据库或备份。
- Cron 支持五段和含秒的六段表达式。超时、重试间隔和随机延迟的单位为秒。

## 本地运行

Linux、Rust、Bash、Node.js、npm、Python 3 和 venv。服务需要以 root 启动，为任务预留 UID/GID 10001。配置同上，`SDECK_LISTEN` 默认为 `127.0.0.1:8052`，`SDECK_DATA` 默认为 `./data`。

```sh
cargo test --locked
cargo build --locked --release
./target/release/sdeck
```
