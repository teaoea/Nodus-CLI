# Nodus CLI

Nodus CLI 用于在 Linux 服务器部署和管理 Mesh 节点，支持 Nodus 节点、入网邀请与二维码，以及官方 Tailscale／接入已有 Headscale 的独立节点实例。

已发布版本为 **2.0.0**（IPC v8）。从 [GitHub Releases](https://github.com/teaoea/Nodus-CLI/releases/tag/v2.0.0) 下载已编译的发布包，服务器无需安装 Rust、Cargo 或取得私有 Core 源码。

**从 1.x 升级前**，请先备份配置、节点身份及私有凭据。升级到 2.0.0 时，客户端和守护进程需要同步升级。旧 Mesh 配置不会自动迁移。升级后请核对服务启动参数、设备表和节点自启状态。

### 发布版与开发版的区别

下方下载和安装命令对应 [v2.0.0 命令契约](https://github.com/teaoea/Nodus-CLI/blob/v2.0.0/CLI.md)。该版本提供 `mesh admin`，没有 `mesh connect`。当前源码的[开发版命令契约](CLI.md)使用 IPC v9，新增 `mesh connect`，移除 `mesh admin`，保留只读查询 `mesh admins`。开发版尚未发布，仅看 `cli_version` 无法区分两者。

**切换到开发版前**，先私密备份配置、设备表、节点身份和凭据，保留原安装包。检查共享 YAML 和设备表内嵌的节点配置，从每个 Nodus 节点移除整个 `peers` 字段，包括 `peers: []`。新内核会拒绝仍含该字段的配置，无需替代字段。不要覆盖备份。

客户端、守护进程与随包 Core 应成套更新，并重启守护进程。v8 与 v9 混用时，客户端在发送控制请求前退出 7。升级后核对节点启动和绑定状态。

## 下载与安装（v2.0.0）

### 在线安装

在线入口会自动识别架构、下载并校验发布包，然后创建 `nodus.service`、安装及数据目录，生成默认配置，启动服务并启用开机自启。需要运行 systemd 的 GNU/glibc Linux；root 用户去掉 `sudo`。

```bash
curl --fail --location --output install-nodus.sh \
  https://raw.githubusercontent.com/teaoea/Nodus-CLI/main/install.sh &&
sudo bash install-nodus.sh
```

默认通过 GitHub `latest` 入口识别最新稳定版，不自动选择 dev／预发布。**首次安装和以后更新使用同一个命令**：`sudo bash install-nodus.sh`。仅在尚未初始化且配置不存在时生成默认配置；已有配置和身份保持。

可手动选择已发布版本，包括开发版：

```bash
sudo bash install-nodus.sh --version 2.0.0
sudo bash install-nodus.sh --version dev
sudo bash install-nodus.sh --version 1.1.0-dev.1
```

开发版须已发布对应标签、架构包及 `SHA256SUMS`。不存在时明确失败，不自动回退到其他版本。`--version` 选择 CLI 发布版本，配套 Core 由该发布包固定。安装完成后运行：

```bash
nodus version --json
sudo systemctl status nodus.service --no-pager
sudo -u nodus nodus --socket /usr/local/etc/nodus/run/nodus.sock status --json
```

如需显式内存预算，或安装成功后从已有私有配置生成二维码：

```bash
sudo bash install-nodus.sh --memory-budget 256MiB
sudo bash install-nodus.sh --join-config /private/join.json --qr-output /private/join.svg
```

默认不设内存预算上限。首次安装创建 `/usr/local/etc/nodus/config.yaml`；已有配置和身份不会被默认模板覆盖；已安装实例丢失配置时会拒绝更新，要求恢复原配置，不静默重新初始化。在线入口不从源码构建，服务、权限和升级回滚统一调用发布包内的 [系统安装器](tools/install.sh)。

也可按下面步骤手动下载和安装。

### 1. 选择服务器架构

运行 `uname -m` 查看架构：

| 输出 | 下载文件 |
| --- | --- |
| `x86_64`／`amd64`，Intel 或 AMD 64 位服务器 | [nodus-cli-2.0.0-linux-x86_64-gnu.tar.gz](https://github.com/teaoea/Nodus-CLI/releases/download/v2.0.0/nodus-cli-2.0.0-linux-x86_64-gnu.tar.gz) |
| `aarch64`／`arm64`，ARM64 服务器 | [nodus-cli-2.0.0-linux-arm64-gnu.tar.gz](https://github.com/teaoea/Nodus-CLI/releases/download/v2.0.0/nodus-cli-2.0.0-linux-arm64-gnu.tar.gz) |
| SHA-256 校验文件 | [SHA256SUMS](https://github.com/teaoea/Nodus-CLI/releases/download/v2.0.0/SHA256SUMS) |

系统安装需要 GNU/glibc Linux、运行中的 systemd 和管理权限，适用于具备这些条件的 Debian／Ubuntu 等服务器。准备 `curl`、`tar`、`sha256sum`、systemd 的 `/usr/bin/busctl`（支持 JSON 输出）及系统管理工具。Alpine／musl、macOS 和 Windows 不使用这些 Linux 发布包。

### 2. 下载、校验并安装

以下以 **x86_64** 为例；ARM64 服务器将 `nodus_arch=x86_64` 改为 `nodus_arch=arm64`。当前已是 root 时，去掉命令中的 `sudo`。

```bash
nodus_version=2.0.0
nodus_arch=x86_64
nodus_archive="nodus-cli-${nodus_version}-linux-${nodus_arch}-gnu.tar.gz"
nodus_release="https://github.com/teaoea/Nodus-CLI/releases/download/v${nodus_version}"

mkdir -p "$HOME/nodus-cli-downloads/$nodus_version"
cd "$HOME/nodus-cli-downloads/$nodus_version"

curl --fail --location --retry 3 --output "$nodus_archive" "$nodus_release/$nodus_archive" &&
curl --fail --location --retry 3 --output SHA256SUMS "$nodus_release/SHA256SUMS" &&
sha256sum --ignore-missing --check SHA256SUMS &&
tar --no-same-owner -xzf "$nodus_archive" &&
cd "${nodus_archive%.tar.gz}" &&
sudo bash tools/install.sh
```

完整发布包包含 `nodus`、`core/1.0.0/`、安装工具和许可材料。**保留解包目录，不要只复制单独的 `nodus` 文件。** 安装脚本会校验并安装 CLI 与配套 Core，生成默认配置，以非 root 的 `nodus` 账号启动 `nodus.service`，并启用开机自启。

安装只确认本地服务就绪；真实 Mesh 入网还需要网络配置及可用的协调服务／签名目录，见下文。

### 3. 确认安装结果

```bash
nodus version --json
sudo systemctl status nodus.service --no-pager
sudo -u nodus nodus --socket /usr/local/etc/nodus/run/nodus.sock status --json
```

`version` 中的 `cli_version` 应为 `2.0.0`。在线控制命令须使用与服务相同的 `nodus` 账号；下文都显式指定系统服务的 Socket。

## 常用操作

### 帮助与版本

命令帮助、错误及恢复提示均为英文。遇到 `Unrecognized command` 时运行 `nodus --help`。JSON 模式从 `error.recovery_hint` 读取帮助提示。

```bash
nodus --help
nodus version --json
nodus help config
nodus help qr
nodus help tailnet
nodus help invite
```

加 `--json` 输出机器可读结果。成功退出码为 `0`；失败原因、原始 Core 错误和恢复提示见结果中的 `error`。完整参数和退出码见 [CLI.md](CLI.md)。

### 管理服务

```bash
sudo systemctl restart nodus.service
sudo systemctl stop nodus.service
sudo systemctl start nodus.service
sudo systemctl is-enabled nodus.service
sudo journalctl -u nodus.service -n 100 --no-pager
```

日常服务启停使用 systemd。`nodus stop` 是直接请求指定实例关闭的控制命令；需要保持系统服务运行时，优先使用 `systemctl restart`。

### 查看和修改配置

首次安装时，安装器把 `/usr/local/etc/nodus/config.yaml` 写入 `nodus.service` 的 `ExecStart --config`。以后以 systemd 加载的启动参数为准。运行以下命令可分别查看服务下次启动的配置路径、当前实例正在使用的配置以及服务配置的校验结果。

```bash
sudo -u nodus nodus config path
sudo -u nodus nodus config current --json
sudo -u nodus nodus config check --json
```

若需换路径，先准备好由服务账号拥有的 `0600` 主配置。直接编辑服务文件，或通过 `sudo systemctl edit nodus.service` 覆盖启动行。覆盖时先写空的 `ExecStart=`，再复制原启动行并仅修改 `--config` 后的绝对路径。保留已有的 Socket、日志和预算参数。保存后执行以下命令。

```bash
sudo systemctl daemon-reload
sudo -u nodus nodus config path
sudo -u nodus nodus config check
sudo -u nodus nodus mesh autostart
```

设备表按配置的绝对路径查找身份。新路径不会自动继承旧路径的设备或自启设置。确认配置和设备选择后，执行 `sudo systemctl restart nodus.service` 切换启动路径。升级时安装器沿用服务设置。只修改当前配置的内容时，可用 `sudo -u nodus nodus config reload` 热更新。

`config check` 只校验文件，`config reload` 才提交运行态更新。校验或提交被拒绝时保留原有效配置。Mesh 宿主配置必须关闭本地系统代理、LAN 共享入口及系统 TUN 接管；安装生成的默认配置已关闭这些开关。

默认不设置 Core 内存预算上限。如需显式设置，在解包目录重新安装：

```bash
sudo bash tools/install.sh --memory-budget 256MiB
```

若覆盖文件重置了 `ExecStart`，安装器会在停服前拒绝显式预算。请在覆盖文件的有效启动行设置 `--memory-budget 128MiB`，执行 `sudo systemctl daemon-reload` 和 `sudo systemctl restart nodus.service`，再用 `sudo nodus --memory-budget 128MiB status` 核对。直接使用基础单元时，安装器会保留配置和身份，重启后核对显式预算，核对失败则尝试回滚。该参数限制 Core 登记的预算，不等于进程 RSS 上限。

## 使用 Nodus Mesh

### 创建及启动独立 Nodus 节点

安装版默认使用 `nodus.service` 选择的主配置。以下命令以服务账号运行。默认节点名称为 `local`，监听 IP 为 `0.0.0.0`。

```bash
sudo -u nodus nodus mesh init
sudo -u nodus nodus mesh start
sudo -u nodus nodus mesh autostart --enabled true
sudo -u nodus nodus mesh autostart
```

`mesh init` 离线初始化设备身份，保留已有主配置，成功返回 `running: false`。重复初始化会被拒绝。`mesh start` 需要守护进程就绪，成功表示 Core 已启动节点并保存设备选择。对端连接和授权需要另行核对。

**自启由设备表管理**，初始化时默认关闭。设置自启只影响下次服务启动。执行 `mesh autostart --enabled false` 关闭自启，执行 `mesh stop` 停止本次运行。两者都保留身份。

```bash
sudo -u nodus nodus mesh status --network '<本次启动的 network_id>' --json
sudo -u nodus nodus mesh stop --network '<本次启动的 network_id>'
```

设备表包含私钥及可能存在的 Tunnel 凭据，权限为 `0600`，备份时请按密钥保护。仅在需要独立共享配置时显式指定 `--profile`，共享配置不会自动加入服务自启。

### 域名与 Cloudflare Tunnel

CLI 默认编辑设备表中的私有节点记录，远程域名节点使用 `remote-set`，NAS 的本地节点使用 `tunnel-set`，不需要 cloudflared：

```sh
sudo -u nodus nodus mesh tunnel-set --name local --hostname nas.example.com --token-file /private/path/tunnel-token --json
sudo -u nodus nodus mesh remote-set --name nas --public-key '<NAS公开身份>' --domain nas.example.com --json
```

文件与凭据仅限当前用户私有访问；编辑保留身份并经 Core 完整校验，返回 applied:false，需显式加载并授权连接。显式指定独立 YAML 时会规范化排版，不保留注释。Cloudflare 账号、Tunnel 与 DNS 需预先配置。命令与失败语义见 [CLI 契约第5节](CLI.md#5-域名节点与内建-cloudflare-tunnel-配置)。`src/mesh_profile_store.rs` 负责私有节点配置生成、受约束编辑与原子发布，协议解析与校验复用 Core 私有管道。

首次提供私有 Cloudflare API 授权后，也可让 Core 自动获取并由 CLI 保存 Tunnel Token：

```sh
sudo -u nodus nodus mesh tunnel-fetch --name local --hostname nas.example.com --account-id '<账号ID>' --tunnel-id '<Tunnel UUID>' --api-token-file /private/path/cloudflare-api-token --json
```

Core统一完成官方API调用、凭据归属和候选配置准备；App也可调用同一Core接口。CLI只负责私有文件操作，不保存API Token到节点YAML。普通启动复用已保存的Tunnel Token。详见[命令契约](CLI.md#core-自动获取并保存-tunnel-token)。

### 远程管理

发布版 v2.0.0（IPC v8）使用 `mesh admin` 单独授予或撤销管理员权限。开发版（IPC v9）已删除这项操作，远程管理仅接受目标节点主私钥认证，普通节点和服务密钥均不能获取管理权限。

两个版本都可用服务账号查询 `nodus mesh admins --network HANDLE` 和 `nodus mesh access-status --network HANDLE`。将 HANDLE 替换为启动返回的运行句柄，并沿用当前服务的 Socket 参数。

签发访客密钥时必须提供 `--output FILE`。选择服务账号拥有的私有目录，文件权限为 0600，已有文件不会被覆盖。输出文件系统需要支持 `O_TMPFILE`，守护进程需能访问 `/proc/self/fd`。命令只显示公开信息。若签发后交付失败，请使用错误提示中的运行句柄、服务和指纹精确撤销该条授权，勿省略 `--fingerprint` 或直接重签。密钥过期或撤销后，文件仍须妥善处理。授权、续期、撤销和回环转发的参数和结果见 [CLI 命令契约](CLI.md#远程管理的权限与回执)。

## 生成入网二维码

将已有私有入网 JSON 转为 SVG：

```bash
install -d -m 0700 "$HOME/nodus-invites"
install -m 0600 /path/to/join.json "$HOME/nodus-invites/phone.json"
nodus mesh qr --input "$HOME/nodus-invites/phone.json" --output "$HOME/nodus-invites/phone.svg"
```

输入须由调用账号所有且权限为 `0600`，输出目录须是该账号的私有目录，输出文件不得已存在。二维码可能包含登记凭据，应私密交付给目标设备。生成二维码不代表设备已入网。

如已部署 `nodus-coordinator`，可通过 CLI 创建、导出或撤销邀请：

```bash
sudo install -d -m 0700 -o nodus-coordinator -g nodus-coordinator /var/lib/nodus-coordinator/invitations
sudo nodus invite create --id phone --node-id 3 --ipv4 10.99.0.3 --ipv6 fd99::3 \
  --endpoint 192.0.2.30:48889 --expires-in 3600 --rendezvous 192.0.2.10:48444 \
  --output /var/lib/nodus-coordinator/invitations/phone.json \
  --qr-output /var/lib/nodus-coordinator/invitations/phone.svg
sudo nodus invite export --id phone --output /var/lib/nodus-coordinator/invitations/phone-copy.json
sudo nodus invite revoke --id phone
```

示例 IP、端口及网络参数须替换为实际部署值。默认协调工具路径为 `/usr/local/libexec/nodus-coordinator.py`，数据库为 `/var/lib/nodus-coordinator/registry.sqlite`；可通过 `--coordinator` 和 `--database` 显式指定。完整要求见 [邀请与二维码](CLI.md#3-节点邀请与二维码)。

## 与 Tailscale／Headscale 节点共存

准备同版本的官方 Linux `tailscale` 与 `tailscaled` 二进制，并确保服务器有 Python 3。以下两个实例可与 `nodus.service` 同时运行：

```bash
sudo nodus tailnet install --instance ts-main --kind tailscale \
  --tailscale-bin /path/to/tailscale --tailscaled-bin /path/to/tailscaled
sudo nodus tailnet up --instance ts-main
sudo nodus tailnet status --instance ts-main --json

sudo nodus tailnet install --instance hs-main --kind headscale \
  --login-server https://headscale.example.com \
  --tailscale-bin /path/to/tailscale --tailscaled-bin /path/to/tailscaled
sudo nodus tailnet up --instance hs-main
sudo nodus tailnet status --instance hs-main --json
```

按登录回执完成登记；Headscale 地址需替换为已有控制服务器。需要 Auth Key 时用 `--auth-key-file` 指向 root 所有的私有文件，不在命令行传入密钥原文。

这些实例使用独立账号、Socket、状态目录及用户态网络栈，不修改主机路由或 DNS。服务启动不代表已登录，Headscale 模式只负责接入已有服务器。更多生命周期操作见 [官方节点共存](CLI.md#4-官方-tailscale--headscale-节点共存)。

## 日志与诊断

```bash
sudo -u nodus nodus --socket /usr/local/etc/nodus/run/nodus.sock logs status --json
sudo -u nodus nodus --socket /usr/local/etc/nodus/run/nodus.sock diag export /usr/local/etc/nodus/logs/diagnostic.json --json
```

`logs status` 查询 Core 日志状态；`diag export` 导出脱敏的宿主状态和配置摘要，目标文件已存在时拒绝覆盖。服务日志可通过 `journalctl -u nodus.service` 查看。创建日志目录不等于已开启 Core 日志，当前 CLI 未提供日志 tail／export，完整契约见 [日志与诊断](CLI.md)。

Core 通道故障、请求超时或响应损坏后，操作可能返回退出码 `8`，表示结果未确认。后续停止也不会将强制回收伪装为正常关闭；应先核对服务状态与错误提示，再决定是否重试。

## 升级与卸载

在线安装和更新均运行 `sudo bash install-nodus.sh`，自动选择最新稳定版。手动下载用户可下载新版本的完整发布包、校验并解压，再执行其中的 `tools/install.sh`。脚本成对更新 CLI 与 Core，保留配置和节点身份；就绪失败时尝试恢复上一版及原服务状态。

安装器在停服前核验主配置和设备表中启用自启的节点。身份不符时停止升级并保留原进程。没有设备记录时允许启动空宿主。当前版本不读取或转换历史自启文件，也不兼容旧设备表格式。CLI 与守护进程需配套升级。

手动下载用户可在保留的解包目录执行卸载：

```bash
sudo bash tools/uninstall.sh
```

在线安装用户可单独下载同仓库的卸载脚本：

```bash
curl --fail --location --output uninstall-nodus.sh \
  https://raw.githubusercontent.com/teaoea/Nodus-CLI/main/tools/uninstall.sh &&
sudo bash uninstall-nodus.sh
```

默认保留配置、身份、日志及服务账号，以便重新安装后恢复。归属不明的文件不会被静默删除。

## 安装路径

| 项目 | 路径 |
| --- | --- |
| CLI | `/usr/local/etc/nodus/nodus`，入口为 `/usr/local/bin/nodus` |
| 配套 Core | `/usr/local/etc/nodus/core/1.0.0/` |
| 主配置 | 由服务的 `--config` 指定，首次安装为 `/usr/local/etc/nodus/config.yaml` |
| 设备表（身份与自启状态） | `/usr/local/etc/nodus/state/nodus/mesh-bindings.json` |
| systemd 服务 | `/usr/local/etc/nodus/nodus.service`，服务名为 `nodus.service` |
| 控制 Socket | `/usr/local/etc/nodus/run/nodus.sock` |
| 身份及状态 | `/usr/local/etc/nodus/state/` |
| 日志及诊断目录 | `/usr/local/etc/nodus/logs/` |

## 开发、许可与验证范围

CLI 独立构建，不链接 Core crate，也不要求私有 Core 项目目录。开发机安装 Rust Linux target、Zig 和 cargo-zigbuild 后，可运行：

```bash
python3 tools/package.py --arch arm64 --output /path/to/new-arm64-output
python3 tools/package.py --arch x86_64 --output /path/to/new-x86_64-output
```

服务器安装使用 Releases 预构建包，不走源码编译。随附 Core 资源版本目录为 `1.0.0`，实际构建版本为 `1.0.0-dev`，原始来源与固定哈希见 `core/1.0.0/manifest.json`。

发布包以 Linux GNU/glibc 2.28 为构建目标。实际验证环境和升级注意事项见对应版本的发布说明。

CLI 及随附 Core 自有部分采用 MIT；第三方原文、版权和适用声明保留于 `licence/`，按固定资产清单逐项核验。开发机可单独运行：

```bash
python3 tools/package.py --arch arm64 --check-resources
python3 tools/package.py --arch x86_64 --check-resources
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -p test_package_resources.py -v
```

完整命令见 [CLI.md](CLI.md)，许可登记见 [LICESE.md](LICESE.md)，开发约束见 [AGENTS.md](AGENTS.md)。

在线安装入口的下载、校验及解包边界回归在 Linux/systemd 环境运行，使用替身包内安装器，不操作主机服务：

```bash
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -p test_online_installer.py -v
```

独立 Nodus 配置持久化由 `src/mesh_profile_store.rs` 负责，替代旧的固定长度身份登记文件；协议与生命周期仍委派 Core。
