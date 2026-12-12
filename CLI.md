# Nodus CLI 命令契约

`nodus` 仅负责 Linux Mesh 节点部署，非 Linux 目标编译时拒绝。主机进程、配置和身份文件由 CLI 管理；组网、授权、连接和控制资源语义由 Core 提供。系统安装见 [README.md](README.md)。

## 版本与升级

本文描述未发布的开发版（IPC v9）。[发布版 v2.0.0](https://github.com/teaoea/Nodus-CLI/blob/v2.0.0/CLI.md) 使用 IPC v8，支持 `mesh admin`，没有 `mesh connect`。开发版移除 `mesh admin`（调用退出 2），保留 `mesh admins` 查询。远程管理要求目标节点主私钥认证。

升级前私密备份配置、设备表、节点身份和凭据。逐个检查共享 YAML 和设备表内嵌配置中的 Nodus 节点，删除整个 `peers` 字段，包括 `peers: []`。新内核会拒绝含该字段的配置，不自动迁移，无需替代字段。配套升级客户端、守护进程和随包 Core，重启守护进程。

## 当前命令

| 命令 | 部署用途 |
| --- | --- |
| `help`、`version` | 帮助、版本、Core 来源与构建能力 |
| `config init/check/summary` | 创建宿主配置、离线校验与摘要；`--kind main` 为 Core 主 YAML，`--kind mesh` 仅离线校验 Tailscale/Headscale 配置，不表示已接入该节点部署 |
| `run`、`daemon` | 持有单个 Core 的 Mesh 节点宿主 |
| `status`、`stop` | 查询宿主或等待其关闭完成 |
| `config current/apply/reload` | 查询或更新宿主主配置，失败保留旧代次 |
| `mesh start/connect/status/stop` | 独立 Nodus 私有配置创建、加载、状态、节点授权和停用 |
| `logs status`、`diag export <FILE>` | Core 日志状态和私有脱敏宿主诊断 |

已移除代理、路由、节点测速、连接管理、DNS 缓存、TUN、透明网关、设备控制、MitM 和代理服务端命令，以及 `--connection-limit`、`--enable-tun` 和 `--kind gateway/server`。这些旧用法退出 2。当前为开发接口，IPC v9 客户端和守护进程必须配套升级。协议版本不一致时，在发送控制请求前返回 `ProtocolIncompatible`（退出 7）。

CLI 的帮助、错误和恢复提示统一使用英文。未知或已移除的命令返回 `UsageError`，退出 2，提示 `Unrecognized command` 和 `Run nodus --help to see available commands.`。已支持命令的参数错误保留具体原因。默认错误写 stderr，JSON 模式只写 stdout。Core 返回本地化错误时，机器名称使用 `CoreError` 加原始错误码。未单独翻译的错误使用英文分类说明。原始错误码、参数、字段位置和用户数据保留。

## 1. 全局约定

### 1.1 二进制与全局参数

```text
nodus [全局选项] <子命令> [子命令选项] [参数]
```

| 选项 | L0 行为 | 默认值或来源 |
| --- | --- | --- |
| `--config <FILE>` | 可在命令前指定。离线 `config check/summary` 也可用位置参数，`run` 也接受命令名后的 `--config`。全局路径与位置参数或 `run` 内的路径冲突时退出 `2`。 | 调用方提供 |
| `--memory-budget <SIZE>` | 在 `status` 前指定时核对运行实例的字节数，未设限或不匹配时退出 1，阶段为 `status-budget`。启动与离线 `config check/summary` 均可选；默认不设置 Core 内存上限。有效值交给 Core 根预算池。支持字节整数及 `B`、`K/KB/KiB`、`M/MB/MiB`、`G/GB/GiB`，带 K、M、G 的单位按 1024 进位。非法值退出 `2`。 | 调用方提供 |
| `--socket <PATH>` | 接受并校验显式路径。系统安装默认使用 `/usr/local/etc/nodus/run/nodus.sock`。 | 路径解析规则为 root 使用 `/run/nodus/nodus.sock`，非 root 使用 `$XDG_RUNTIME_DIR/nodus/nodus.sock`。非 root 未设置该变量或留空时需显式传路径。 |
| `--timeout <DURATION>` | 在命令前接受并校验正整数时长，支持 `ms`、`s`、`m`，无后缀按秒处理。用于本地 IPC 的连接与收发截止时间。 | `10s` |
| `--json` | 输出机器可读结果。可在参数终止符 `--` 之前的全局或子命令位置传入（含与顶层 `-h`／`--help` 或 `-V`／`--version` 任意顺序连用）。 | 关闭 |
| `-q, --quiet` | 简化支持精简输出的命令。与 `--verbose` 互斥。 | 关闭 |
| `-v, --verbose` | 已接受参数并检查冲突。L0 渲染路径尚未使用该选项输出附加信息。 | 关闭 |
| `-h, --help`／`-V, --version` | `-V`／`--version` 只作为顶层快捷项。顶层也支持帮助快捷项。`version --help`、`config --help`、`config check --help` 和 `config summary --help` 支持子命令帮助。 | 无 |

`run`（含 `daemon`）和离线 `config check/summary` 的内存预算选项可放在命令前，或放在 `run/daemon`、`config check/summary` 后。同一字段重复时，以命令行从左到右最后一次赋值为准。CLI 合并后校验，将内存预算交给 Core 根预算池。

### 1.2 执行模式与阶段标记

- **`[离线]`**：无需守护进程。配置操作调用 Core 的适用接口。
- **`[守护]`**：常驻前台进程，可由 `systemd` 托管，持有活动 Core 实例与控制 Socket。
- **`[IPC]`**：通过受保护的 Unix Socket 向运行中的守护进程发送版本化请求。权限以[《守护进程与本地控制规范》](agents/守护进程与本地控制规范.md)为准。
- **`[特权]`**：涉及 Linux 运行组件所需的宿主权限。具体授权按对应能力设计。
- **`L0`／`L1`**：工程和 Mesh 宿主的历史阶段标记，当前部署路线见本地 `TODO.md`。

职责外及未知命令返回用法错误（退出码 `2`）。Core 使用 mesh-node 集合，不编译本地代理、LAN 共享入口和系统 TUN/VPN 接管；C ABI 版本与能力位为 0 表示此产品不提供完整 C ABI。

Mesh 部署输入不受支持时返回结构化 `Unsupported`（退出码 `7`）。参数、路径和权限错误保留实际原因。

### 1.3 密钥与凭据

禁止在命令行参数中直接传递私钥、PSK、Tailscale Auth Key、管理 API Token 或 CA 私钥。L0 对参数终止符前已登记的明文凭据选项拒绝调用，退出 `5`。密钥文件、私有目录和受控环境变量的规范见[《守护进程与本地控制规范》](agents/守护进程与本地控制规范.md#四密钥与受控诊断)。L0 在适用的前置路径核验密钥文件和私有目录，尚未启用的操作不会向守护进程交付密钥。

### 1.4 退出码契约

退出码按失败阶段及结构化错误映射。配置类命令的具体分支见[配置管理](#32-配置管理nodus-config)。

| 退出码 | 含义 |
| --- | --- |
| `0` | 达到该命令的成功条件 |
| `1` | Core 业务或通用操作错误 |
| `2` | 参数或用法错误，例如无效的预算参数 |
| `3` | 配置校验失败，位置和字段信息在 Core 提供时返回 |
| `4` | 守护进程未运行或本地 IPC 不可达，供在线操作使用 |
| `5` | 权限拒绝，例如密钥文件权限过宽 |
| `6` | 超时或操作已取消 |
| `7` | 当前阶段、平台或协议不支持操作 |
| `8` | 操作可能已提交但确认丢失，供在线操作使用 |

### 1.5 JSON 输出契约

机器模式下，CLI 将单次结果写为 stdout 上的一行 UTF-8 JSON，CLI 的结果和错误渲染保持 stderr 为空。参数终止符 `--` 之前，独立的 `--json` 使用机器模式，包括参数解析失败的调用。当前命令接受的带值选项把紧随其后的参数作为值，即使它形如 `--json`。单独的 `--` 始终结束选项识别，带值选项紧接 `--` 时会报缺少值。终止符之后的参数按位置参数处理。帮助入口接受一个帮助主题，额外位置参数返回退出码 `2`。例如 `nodus --json --help version -- extra` 将 JSON 用法错误写到 stdout。

离线命令成功示例：

```json
{"ok":true,"schema_version":1,"revision":null,"data":{"topic":"nodus","help":"Usage: nodus [global options] <command> ..."}}
```

参数错误示例：

```json
{"ok":false,"schema_version":1,"error":{"code":null,"name":"UsageError","message":"Unrecognized command","recovery_hint":"Run nodus --help to see available commands.","phase":"cli-parse","origin":"cli","exit_code":2}}
```

成功对象包含 `ok`、`schema_version`、`revision` 和 `data`，其中 `data` 的结构随命令而定。离线命令的 `revision` 为 `null`。失败对象包含 `ok`、`schema_version` 和 `error`，其中 `error` 始终包含示例中的六个字段。无 Core 错误码时 `code` 为 `null`。存在相应信息时输出 `params`、`issues` 和 `recovery_hint`，仅在诊断被截断时输出 `issues_truncated: true`。由 Core 提供的问题位置可包含 `field`、`line`、`column` 和 `utf16_offset`。自动化应依据机器字段及退出码判断结果。

---

## 2. Mesh 部署宿主

### 2.1 守护进程与基础观测

#### `nodus run`（L1 前台守护）

```text
nodus [--socket <PATH>] run [--config <FILE>] [--memory-budget <SIZE>] [--log-dir <DIR>]
```

`run` 与 `daemon` 等价。守护进程用主 YAML 及可选根内存预算创建 Core；未指定预算时不设上限。宿主只部署 Mesh，主配置必须关闭 `system-proxy`、`lan-share` 和 `tun`。启动及热更新拒绝启用这些能力的配置，拒绝热更新时保留旧配置和节点。未指定主配置时读取默认路径。

`SIGINT`、`SIGTERM` 与 `stop` 共用关闭流程，`SIGHUP` 对当前配置源执行热重载。启用监听、端口或认证的变更由 Core 判定是否需要重启，拒绝热更新时保留旧修订。

协调服务要求预授权注册时，在私有 Mesh 启动部署文件中加入 Core 契约的 `registration` 对象。CLI 在启动时将文件交付 Core，并通过 `mesh status` 呈现注册或目录错误。登记密钥保存在该私有文件中。

宿主应用主配置后，按该配置的绝对路径查询私有设备表。仅启动启用自启的节点，启动前由 Core 校验名称和预期公钥，失败则启动失败。未启用自启或尚无设备时只启动宿主。

---

### 2.2 配置管理（`nodus config`）

| 命令 | 模式／阶段 | 说明 |
| --- | --- | --- |
| `nodus config path [--service UNIT]` | 本机查询 | 查看下次启动的配置路径，不启动服务。指定 UNIT 时查询该服务，不能同时指定全局 `--config` |
| `nodus config check [FILE] [--kind <main\|mesh>]` | `[离线][L0 已实现]` | 使用对应类型的离线校验入口，返回实际结果 |
| `nodus config summary [FILE] [--kind <main\|mesh>]` | `[离线][L0 已实现]` | 通过同一校验后返回该类型的只读摘要 |
| `nodus config apply <FILE> [--expected-revision <N>]` | `[IPC][L1]` | 原子发布新配置；若修订不匹配或校验失败，保留当前运行快照且不断开旧连接 |
| `nodus config reload` | `[IPC][L1]` | 重读当前活动配置路径并原子发布 |
| `nodus config current` | `[IPC][L1]` | 查看当前生效配置路径、修订代次、生效时间与摘要 |

安装版显式路径优先。省略路径时，`config init/check/summary`、`run` 及默认 Mesh 操作使用 systemd 已加载的 `nodus.service` 启动参数，包括覆盖项。首次安装的路径为 `/usr/local/etc/nodus/config.yaml`。通过 `/usr/bin/busctl` 读取结构化参数，要求单条 ExecStart、唯一的 `--config /绝对路径` 或 `--config=/绝对路径`，不解析 shell 或环境变量。用户修改后先执行 `systemctl daemon-reload`，重启后运行实例才切换。服务停止时仍可查询。非安装版的 check 和 summary 仍需显式文件。

`config path` 成功退出 0，普通 stdout 仅输出路径，JSON 输出 `data.path`。无法确定服务路径时退出 1（`service-config`），不回退到初始路径。用户输入参数冲突退出 2。当前运行态以 `config current` 为准。热更新不会改写 systemd 单元。设备表按配置路径隔离，改路径不会自动复制旧设备身份。

离线命令可用 `nodus --config <FILE> config check` 或 `nodus --config <FILE> config summary` 代替位置参数。两种方式同时提供时须指向同一规范化路径。两条命令均接受 `--memory-budget <SIZE>`，位置和重复规则见第 1.1 节。

| `--kind` | L0 输入与机器摘要 |
| --- | --- |
| `main`（默认） | Core 主配置 YAML。JSON 成功结果的 `data.main_summary` 包含路由模式、监听端口、节点和规则数量等。 |
| `mesh` | 严格校验当前 local／remote YAML，私密文件由宿主按0600打开；摘要放在 `data.mesh_summary`，不输出秘密。 |

参数或预算值非法时退出 `2`。将有效预算提交到 Core 失败时，按原始 Core 错误映射，并标记阶段 `budget-apply`。主配置校验返回错误集合时，首项为文件权限拒绝则退出 `5`，其余情况退出 `3`，包括作为主配置问题返回的预算错误。其他配置类型的文件读取或 Core 校验失败沿各自的错误映射。主配置问题保留原始 Core 错误码，字段位置与截断状态见第 1.5 节。

---

### 2.3 Linux Mesh 节点部署（`nodus mesh`）

已实现操作通过同 UID 的本地 IPC 管理指定实例，或离线生成私有节点配置。节点协议和授权由 Core 决定。

| 命令 | 模式 | 成功条件 |
| --- | --- | --- |
| `mesh init [--profile YAML] [--name NAME] [--bind IP]` | 离线 | 默认将 Core 生成的身份保存到设备表。显式指定 --profile 时始终按独立文件处理，初始化、查看、编辑和启动均无需查询服务路径。以 0600 发布，已有文件一律拒绝覆盖，即使路径等于主配置也不会创建设备身份。回执含 profile、name、public_key 和 running=false |
| `mesh inspect [--profile YAML]` | 离线 | 查看公开节点信息，不输出私钥 |
| `mesh autostart [--enabled true\|false]` | 离线 | 查询或设置主配置对应设备的自启状态。下次服务启动生效 |
| `mesh remote-set [--profile YAML] --name NAME --public-key KEY --domain HOST [--port PORT]` | 离线 | 在同一 YAML 按公钥身份追加或更新本机的候选节点；固定 WSS，默认端口443；保留托管节点私钥；完整 Core 校验通过后原子保存 |
| `mesh tunnel-fetch [--profile YAML] --name NAME --hostname HOST --account-id ID --tunnel-id UUID --api-token-file FILE` | 单次联网准备及本地保存 | Core 调用官方 API 获取并核验 Token，准备完整私有候选；CLI 原子保存，不应用运行态 |
| `mesh tunnel-set [--profile YAML] --name NAME --hostname HOST --token-file FILE` | 离线 | 为本设备绑定且名称一致的节点配置内建 Cloudflare Tunnel；凭据从当前用户所有的私有文件读取；完整校验后原子保存 |
| `mesh tunnel-disable [--profile YAML] --name NAME` | 离线 | 移除指定 local 的 cloudflare_tunnel；保留身份、监听及其他节点 |
| `mesh connect --name NAME [--profile YAML]` | IPC变更 | 每次连接共享文件都须显式指定 --profile。省略时读取设备表内嵌配置，不沿用上次文件路径。Core 用目标主私钥发起独立出站认证，不改本机绑定。返回 data.network_id 后用 mesh status 查询或 mesh stop 停止，`static_nodus.authenticated_peers` 为 1 表示认证完成 |
| `mesh start [--profile YAML] [--name NAME] [--bind IP]` | IPC变更 | 读取设备表或显式指定的私有文件，Core 按名称选择公钥并确认节点启动；data为Core启动回执 |
| `mesh status --network HANDLE` | IPC查询 | 返回当前节点真实状态；公开身份位于data.static_nodus.local_node_public_key |
| `mesh peer --network HANDLE --public-key KEY [--endpoint IP:PORT] --allow true\|false` | IPC变更 | 委派Core peer_set，仅操作配置已固定的远端；所有参数按表中顺序；不隐式授予管理、转发、出口或中继权限 |
| `mesh handshake --network HANDLE --public-key KEY` | IPC变更 | 只提交Core握手；认证完成另查状态，不以请求成功冒充连通 |
| `mesh admins --network HANDLE` | IPC查询 | 返回 `data.administrators`，每项含 public_key 和 generation。连接授权本身不授予管理权限 |
| `mesh access-status --network HANDLE` | IPC查询 | 查询本机 SSH／远程桌面服务状态及当前有效访客密钥指纹（不含明文） |
| `mesh access-set --network HANDLE --service ssh\|remote_desktop --enabled true\|false [--target IP:PORT] [--protocol rdp\|vnc] [--allow-peer KEY]...` | IPC变更 | 显式开启或关闭本机 SSH／远程桌面代理；配置变更立即断开旧代次活动会话 |
| `mesh guest-grant --network HANDLE --service ssh\|remote_desktop --ttl-minutes N --output FILE` | IPC变更 | 按正整数分钟签发，仅写入新建的 0600 私有文件，公开回执不含密钥 |
| `mesh guest-renew --network HANDLE --service ssh\|remote_desktop --fingerprint FP --extend-minutes N` | IPC变更 | 按指纹对未过期的临时访客密钥原地顺延有效期并同步延长活动访客会话（不断链） |
| `mesh guest-revoke --network HANDLE --service ssh\|remote_desktop [--fingerprint FP]` | IPC变更 | 按指纹（缺省为该服务全部）撤销临时访客密钥并立即断开对应访客会话，不影响默认节点公钥会话 |
| `mesh access-query --network HANDLE --public-key KEY [--timeout-ms MS]` | IPC查询 | 查询远端节点已开启的 SSH／远程桌面服务清单（默认 3000ms，允许 1–5000ms，全局 --timeout 至少多留 2 秒，否则在连接前退出 2） |
| `mesh forward-start --network HANDLE --public-key KEY --service ssh\|remote_desktop --bind 127.0.0.1:PORT [--access-key-file FILE]` | IPC变更 | 启动本地回环 TCP 转发器供系统 `ssh`／RDP／VNC 客户端接入；访客密钥仅通过 0600 私有文件传入，禁止命令行明文 `--access-key`／`--guest-key` |
| `mesh forward-stop --network HANDLE --id ID` / `mesh forwards --network HANDLE` | IPC变更／查询 | 停止或列出活动本地回环转发器 |
| `mesh stop --network HANDLE` | IPC变更 | Core确认节点关闭及资源释放；不删除配置或身份 |

`mesh init` 的名称默认 local、监听 IP 默认 0.0.0.0；其他要求必填的命令保持各自语义，配置解析及名称校验由Core负责。输出文件存在、目录权限不符、生成失败均不覆盖旧文件。发布后同步失败可能返回UnconfirmedOutcome，须检查原目标，不自动重试生成身份。HANDLE是Core本次启动返回的network_id，不是共享网络名称或可跨实例使用的身份。

### 远程管理的权限与回执

这些命令要求访问本机守护进程的同 UID 控制端点。`--network` 使用运行句柄，`--public-key` 使用已配置的对端公钥。授权与撤销经 Core 确认后返回 0。授权限于当前连接代次。服务默认关闭，启用时提供 `--target IP:PORT`，远程桌面协议默认 RDP。`access-set`、`access-status`、续期及撤销返回 `data.remote_access`，含当前有效指纹。`access-query` 成功返回 `data.remote_access_services`。

`guest-grant` 要求输出目录由服务账号所有且仅该账号可访问。已有目标在签发前拒绝。成功回执为 `data.network_id` 和 `data.remote_access_guest` 的 `service`、`fingerprint`、`ttl_minutes`。授权过期、撤销或节点关闭后文件仍存在，须按凭据保管。

守护进程在输出目录中以 `O_TMPFILE` 创建匿名文件，写入并同步后经 `/proc/self/fd` 和 `linkat` 发布。文件系统不支持匿名文件时，在签发前失败。签发期间若出现同名文件，发布会失败并保留该文件。成功前同步父目录并核对目标身份和权限。

Core 已签发但交付失败时退出 1。人类模式在 stderr 提示失败步骤、主因和精确撤销命令。JSON 的 `error.phase` 为 `guest-delivery`，`error.params` 包含 `network_id`、`service`、`fingerprint`、`issued`、`published`、`step`、`os_error` 和 `cleanup`。`published=true` 表示已建立文件链接，后续目录同步或目标核验可能仍失败，不能据此认定文件可用。未发布时关闭匿名文件，已发布时不按路径删除。两种情况都不会自动撤销授权。

按本次回执填写下列三个参数，只撤销新增授权。若未取得指纹，先运行 `mesh access-status` 核对。切勿省略 `--fingerprint`，否则会撤销该服务的全部访客密钥。结果未确认时不要直接重签。

```bash
nodus mesh guest-revoke --network HANDLE --service SERVICE --fingerprint FP
```

`forward-start` 仅接受回环地址。`data.remote_access_forward` 返回 `forward_id`、`listen_addr`、`peer_id`、`service`，仅确认本机监听成功。`forwards` 返回 `data.remote_access_forwards`。停止时传入 `--id`。明文密钥选项退出 5。已发送变更但丢失回执时退出 8，先查询原实例。业务拒绝保留 Core 码，按第 1 节映射退出码。

旧`mesh start --network`、`--state-dir`、`--purge-identity`及目录登记JSON已移除，不提供兼容层。初始化不代表连接成功，节点连接授权不等于管理员授权。主配置修订与节点生命周期分别管理。

---

## 3. 部署诊断

`logs status` 返回 Core 的日志状态。`diag export <FILE>` 导出实例、配置代次、根内存预算、日志状态与配置摘要，不包含身份、私钥或启动部署文件正文。新导出文件采用私有权限；目标已存在时拒绝覆盖。当前 Mesh 日志不落盘，不导出历史日志文件。

```sh
nodus logs enable --channel diagnostic
nodus logs enable --channel access
nodus logs status
nodus logs read --channel diagnostic
nodus logs follow --channel access --interval 500ms --duration 30s
nodus logs disable --channel access
nodus logs disable --channel diagnostic
```

两路默认关闭，开启不补录历史；关闭清空该路队列且不影响另一通道。`follow` 不自动开启日志，可用 Ctrl+C 结束，通道关闭时自动结束；`--duration` 限定跟踪时长。读取会消费队列，多个读取方分摊记录。队列满时舍弃日志，不阻断节点通信，丢弃计数见日志状态。CLI 的 diagnostic/access 分别映射 Core 的 mesh_diagnostic/mesh_access，不开启全局代理日志。重启实例后开关恢复关闭。诊断通道只记录真实失败；正常授权、认证、地址协商、握手和关闭事件进入访问／审计通道。业务访问记录包含源/目标 IP、包长、对端标识，不含包正文和密钥，应按网络隐私数据处理输出。packet_queued 表示正文排队，handshake_sent 表示握手发送，packet_sent 仅表示业务密文实际发送成功。

## 4. 普通用户部署示例

在当前用户独占的 `0700` 工作目录内初始化配置并运行宿主。配置目录须由运行用户所有且为 `0700`。

```bash
nodus --config /private/path/config.yaml config init
nodus --socket /private/path/nodus.sock run --config /private/path/config.yaml --memory-budget 128MiB
```

另一个终端查询同一实例：

```bash
nodus mesh init --name lab --bind 0.0.0.0 --profile /private/path/lab.yaml --json
nodus --socket /private/path/nodus.sock mesh start --name lab --profile /private/path/lab.yaml --json
nodus --socket /private/path/nodus.sock mesh status --network <Core返回的HANDLE> --json
nodus --socket /private/path/nodus.sock stop --json
```

`start` 建立本机监听；实际连接须固定双方公开身份并显式授权，查询实际状态。

## 3. 节点邀请与二维码

```text
nodus invite create --id ID --node-id N --ipv4 IP --ipv6 IP --endpoint IP:PORT --expires-in SECONDS --output FILE [--rendezvous IP:PORT] [--listen IP:PORT] [--qr-output SVG]
nodus invite export --id ID --output FILE [--rendezvous IP:PORT] [--listen IP:PORT] [--qr-output SVG]
nodus invite revoke --id ID
nodus mesh qr --input PRIVATE_JSON --output PRIVATE_SVG
```

`invite` 委派已部署的协调服务工具。默认工具为 `/usr/local/libexec/nodus-coordinator.py`，数据库为 `/var/lib/nodus-coordinator/registry.sqlite`，分别可由 `--coordinator`、`--database` 显式指定。root 自动以专用 `nodus-coordinator` 账号操作；普通用户只能操作自身拥有的部署。需要 Python 3 和 OpenSSL 3。输出父目录须事先创建为执行账号所有的 `0700` 私有目录。

`create` 创建尚未绑定公钥的预授权邀请：节点标识、正整数节点号、私有 IPv4、ULA IPv6、初始可达 UDP 端点与首次认领有效秒数均须明确提供；不自动选择地址、覆盖节点或扩大授权。`--listen` 默认 `0.0.0.0:48889`，是导入设备的本机监听地址。`--rendezvous` 是协调服务 UDP 地址。节点身份由导入设备在本机生成，不进入邀请或二维码。新设备以邀请密钥对自身公钥对应 URL 生成登记证明；服务器验证后在签名目录提交事务中绑定公钥。错误证明、到期或另一身份不能消耗或复用邀请。同一已绑定节点的登记重试幂等；首次认领期限不代替节点后续撤销。

`export` 重新导出未撤销的邀请，或已有节点的登记配置。已绑定邀请及旧式预授权节点的配置只属于原节点身份，不能给另一设备克隆身份。`revoke` 撤销邀请；若已绑定，同时撤销其节点并推进签名目录修订。其他实例按既有目录授权规则处理，不清除其宿主身份文件。

`--output` 保存 App 可导入的 JSON；`--qr-output` 可同时生成 SVG 二维码。配置与二维码含登记凭据，均为 `0600`，不覆盖已有文件。正常 stdout/JSON 回执只包含标识、输出路径、有效期、绑定状态及二维码尺寸等元数据，不返回密钥或二维码正文。邀请创建成功而二维码失败时保留邀请，使用 `mesh qr` 或 `invite export` 的新输出路径恢复，不能盲目重新创建。

`mesh qr` 是无需守护进程的离线导出，可读取 App 入网 JSON 或 Core 启动部署 JSON，投影为既有 App 导入字段。它过滤节点私钥及控制计划等字段，只生成二维码，不代表服务可达、HTTPS 受信任、已完成登记或节点已就绪。私有 CA 需要由设备另外信任，扫码不关闭证书验证。输出容量遵循 QR Code 编码能力，超出时明确拒绝。原节点配置必须以原身份使用。

Nodus 安装脚本支持 `--join-config FILE [--qr-output SVG]`：服务部署与本地就绪确认成功后导出二维码，缺省 SVG 与输入同目录同名。二维码失败会报告该独立步骤失败，已经成功部署的服务保持运行；不因导出失败回滚节点。未提供输入时不导出凭据。

## 4. 官方 Tailscale / Headscale 节点共存

```text
nodus tailnet install --instance ID --kind tailscale|headscale [--login-server HTTPS] [--tailscale-bin FILE --tailscaled-bin FILE] [--port N]
nodus tailnet status|start|stop|down|uninstall --instance ID
nodus tailnet up --instance ID [--auth-key-file FILE]
```

需要 root、Linux/systemd、Python 3 和同版本的官方 `tailscale`/`tailscaled` 二进制；可显式提供，也可从系统 PATH 定位。本工具不下载或隐式升级运行组件。实例名为 1–16 位小写字母、数字及连字符，以字母开头。各实例使用 `/usr/local/etc/nodus-tailnets/<ID>`，单独的非 root 账号 `nodus-ts-<ID>`、服务 `nodus-tailnet-<ID>.service`、状态目录及控制 Socket。

使用官方 `userspace-networking` 模式，UDP 端口默认 0（组件自动选择），可用 `--port` 显式指定。Nodus、Tailscale 及 Headscale 节点可同时运行，不共享身份、Socket、端口租约或配置。它不创建系统 TUN、改写宿主路由或 DNS，也不提供代理端口；用户态节点的网络行为由官方运行组件负责。此处 Headscale 指接入已有 Headscale 控制服务器的节点，不安装 Headscale 服务器。

`install` 安装独立服务，启用自启并确认官方本地控制接口可查询；`node_ready` 仅在组件 `BackendState` 为 `Running` 时为 true。`NeedsLogin` 表示服务已部署但尚未登记。Headscale 可先部署而不提供地址，此时 `requires_login_server: true`，`up` 明确拒绝；在未配置的实例上重新安装并显式设置 `--login-server` 后再登记。已有非空控制服务器不能静默替换。重复安装默认保留已保存的控制服务器和 UDP 端口。

`up` 启动登记，拒绝命令行明文 Auth Key。`--auth-key-file` 只接受 root 所有、0600、无符号或硬链接的普通文件，临时以服务账号私有权限交付官方组件后清理。没有密钥时官方组件可能返回网页登录地址，仅在该显式操作的结果中交付；不登记真实账户时只运行 `install/status`。禁用接受系统 DNS 与对端路由。Headscale 使用其 HTTPS 控制地址。

`stop/start` 仅停止或启动指定服务；`down` 委派指定官方节点下线，不影响其他实例。升级失败恢复旧二进制、单元、自启与启停状态，并核对旧本地接口恢复。`uninstall` 核对归属并停止服务后移除受管程序及单元，保留专用账号、配置与身份，重新安装可恢复；不清理系统自带 tailscaled 或其他实例。归属不明时拒绝接管。

这些管理命令支持全局 `--json`，输出为同一 CLI 成功/失败信封。参数错误退出 2，明确权限拒绝退出 5，实际部署步骤失败以宿主 `DeploymentFailed`（`origin: cli`、无伪造 Core 数字码）退出 1；包含阶段及安全恢复提示。状态查询区分服务状态、已启用自启、运行组件登记状态与节点就绪。


Nodus Core 部署文档的 `name` 是必填设备名，独立于 `network_id`；签名目录的每个节点同样须带 name，不兼容旧无名称节点。扫码导出会保留已提供的 name；未登记邀请尚无设备名时，App 要求用户填写后才提交。完整部署示例见 Core 的 `examples_config/mesh_nodus_deployment.json`。主 YAML 的代理节点 name 与 Mesh 设备名称无关。


### 部署失败协议与恢复边界

邀请协调工具的 argparse／参数校验退出 2 映射 CLI `UsageError`/2，明确的文件权限策略退出 77 映射 `PermissionDenied`/5；实际运行失败返回 `DeploymentFailed`/1。二维码子 nodus 使用原 JSON 错误信封，父进程保留其退出分类、错误标识、实际阶段和原因；邀请已创建时追加恢复提示，保留配置与邀请，不建议重新创建。

Mesh 配置更新由 Core mesh-node 在解析出实际候选 Document 后、发布前校验 system-proxy/lan-share/tun 均关闭。CLI 不再先校验文件后仅凭路径提交另一份内容；原始配置来源与相对资源语义保持。

官方 tailnet 首次发布前失败时，仅允许重试带本工具 root 归属标记、没有已发布程序和配置、且私有目录为空的准备状态；专用账号按 home/shell 核对后复用。发现未知文件、链接、身份数据或归属冲突时保留现场并拒绝接管。

Nodus 安装器回滚原本 active 的实例时，以有界等待同时核对旧服务 active 和本地 IPC status；原本 inactive 的实例不因检查而启动。恢复未确认时保留旧二进制、单元及恢复目录，原始升级失败仍以非零状态返回。只有确认恢复的路径清理恢复材料。

## 独立 Core 进程边界

CLI 禁止链接 Core crate。`version`、离线配置校验及守护进程通过随包 Core 可执行文件取得真实回执。资源目录为执行文件旁的 `core/1.0.0/`，启动时验证所有者、写入权限、SHA-256、协议版本、Linux 架构与 mesh-node 能力。显式 `NODUS_CORE_BINARY` 必须是绝对路径并有同目录 manifest.json；无效时失败，不搜索私有项目目录。

默认根预算无上限；显式预算随打开会话或离线配置请求交给 Core，不在 CLI 进程设置全局 Core 状态。预算摘要的 target_object 为 `core.root_registered_budget`。配置摘要、Core 六位错误码、原参数及问题位置通过协议保留；CLI 仅按 Core 返回的结构化类别映射退出码。管道断开、超时或响应损坏时返回结果未确认（退出码 8），不能解释为操作未执行。握手协议、架构或能力不匹配时拒绝启动（退出码 7）。通信缓冲最大 12 MiB，每次请求读写共享 30 秒截止时间；关闭确认丢失时不得报告关闭成功。

系统安装只接受预构建发布包，成对校验、安装和回滚 CLI 与 Core；不在服务器调用 Cargo 或私有 Core 构建脚本。离线帮助、二维码转换等不调用 Core 的命令仍可独立执行。配置校验虽无需守护进程，仍需要随包 Core。

### Core 通道故障后的停止结果

Core 管道断开、超时或响应结构损坏后，通道立即停用并保留原始失败。后续查询和停止返回结果未确认（退出码 8），即使强制终止并回收了子进程，也不转换为正常关闭成功。错误的 recovery_hint 区分强制终止请求、已核实的进程回收及未确认的回收；实例退出仍清理其宿主端点。正常 Core 业务拒绝保留原码，同一通道可继续处理其他操作。只有取得 Core 关闭回执并确认成功退出，才报告正常停止。

`status` 的 `data.nodes` 为本宿主创建／启动加载的当前节点清单，每次查询均重新读取 Core 状态；不会返回过期启动回执。停止节点后移除此句柄，配置文件仍保留。

## 5. 域名节点与内建 Cloudflare Tunnel 配置

以下命令默认编辑设备表中的私有节点记录，显式传入 `--profile` 时编辑独立的私有 YAML，不连接守护进程，不依赖 cloudflared、外部 YAML 编辑器或额外 Tunnel 客户端。共享 nodus 列表仅包含连接定义；本机按设备绑定的名称选择，Core 解析对应公钥，不接受 type、bind 或授权字段，不兼容旧格式。

NAS 本地节点：

```sh
nodus mesh init --name nas --bind 0.0.0.0 --profile /private/path/nas.yaml --json
nodus mesh tunnel-set --profile /private/path/nas.yaml --name nas --hostname nas.example.com --token-file /private/path/tunnel-token --json
```

另一台主机创建自己的本地身份，并将 NAS 公钥固定为远程节点：

```sh
nodus mesh init --name laptop --bind 0.0.0.0 --profile /private/path/laptop.yaml --json
nodus mesh remote-set --profile /private/path/laptop.yaml --name nas --public-key '<NAS公开身份>' --domain nas.example.com --json
nodus config check /private/path/laptop.yaml --kind mesh --json
```

HOST 是规范化主机名，不包含 URL scheme、路径或端口；PORT 为1至65535，默认443。Tunnel hostname 使用 Core 接受的规范域名。名称必填、全配置唯一；同一公钥身份不重复追加，其他托管节点的私钥和引用保留；重复身份、错误域名、无效凭据由 Core 明确拒绝，原文件保持。tunnel-disable 只操作本设备绑定节点。

目标父目录必须是运行用户所有的0700私有目录；节点文件与凭据文件须通过现有私有文件检查，拒绝符号链接、多重硬链接、非当前用户所有及组/其他用户可读写的文件。凭据不得以命令行明文传入。身份和 Tunnel token 仅保存在该私有节点 YAML，普通主配置不新增凭据字段；输出不包含私钥、token或完整文档。

保存会将完整文档规范化为 YAML 支持的 JSON 流式语法，保留字段值和节点身份，不保留注释与原排版。沿用私有文件64KiB读取边界，输出超过边界时拒绝保存。CLI 编辑使用同目录互斥锁避免并发覆盖；忙时立即失败，不等待或自动重试。发布前复核原内容，临时文件0600，写入同步后同目录原子替换并同步目录。校验或发布前失败保留原文件；发布后同步失败返回 UnconfirmedOutcome，须核对磁盘文件，不推断已回滚。

成功 JSON 的 data 包含 profile（绝对路径）、name、changed（磁盘字节是否变化）、applied:false（本命令未应用运行态）。重复相同配置返回 changed:false。命令不自动重启、授权或连接。使用 mesh start 启动对应节点；已运行节点须显式 stop/start，连接授权另用 mesh peer --allow true；WSS 对端省略 --endpoint，由已固定的 YAML 域名选择，服务端也需固定并授权客户端公钥。

Cloudflare 账号、Tunnel token、域名 DNS 与发布主机名规则需事先配置。本命令不创建 Cloudflare 平台资源、不修改其他 Web 服务，也不证明边缘注册或公网可达。实际 Tunnel 连接由 Core 内建连接器负责。真实 Cloudflare 公网域名验收需对应账号和域名资源。

### Core 自动获取并保存 Tunnel Token

```sh
nodus mesh tunnel-fetch --profile /private/path/nas.yaml --name nas --hostname nas.example.com --account-id 0123456789abcdef0123456789abcdef --tunnel-id 00112233-4455-6677-8899-aabbccddeeff --api-token-file /private/path/cloudflare-api-token --json
```

API Token首次由用户授予，文件必须通过当前用户私有凭据检查；不能以明文参数提供。账号和Tunnel必须已存在，具备官方获取接口要求的管理权限。本命令只获取现有Token，不创建Tunnel、DNS或轮换云端秘密；无需cloudflared、curl或额外Cloudflare客户端。

Cloudflare请求、响应验证、Token归属核对及候选YAML合并全部在Core内，App可调用同一mesh_cloudflare_tunnel_prepare命令；CLI只读取授权文件并执行既有私有原子保存。API Token不会写入节点YAML，获得的Tunnel Token保存到已有local.cloudflare_tunnel.token。日常启动和重连复用已保存Token，无需再次获取。

--timeout沿用CLI全局选项，默认10秒，交付Core本次网络请求；Core私有管道仍受既有30秒交换期限约束，指定更长时间不意味着延长管道确认期限。无后台刷新或自动重试。保存成功data新增fetched:true、persisted:true，applied:false；changed继续表示磁盘字节变化。Core只返回候选时persisted:false，不能把获取成功误报为已落盘。失败不删除旧凭据；发布后同步失败按既有UnconfirmedOutcome处理。

新命令继承上述YAML排版规范化、目录互斥、权限、来源文件复核及失败隔离。Core固定官方HTTPS地址且不跟随重定向，禁止自定义API服务或跳过证书校验。原始Core错误码保留，普通输出不含API授权、Tunnel Token或候选正文。


## 设备表与自启

```sh
nodus mesh init
nodus mesh inspect
nodus mesh start
nodus mesh autostart --enabled true
nodus mesh autostart
nodus mesh autostart --enabled false
nodus mesh stop --network '<本次启动返回的运行句柄>'
```

安装版默认使用 `nodus.service` 的 `ExecStart --config` 指定的主配置，由服务用户执行命令。非安装版沿用 `$XDG_CONFIG_HOME/nodus/config.yaml` 或 `~/.config/nodus/config.yaml`。默认初始化保留已有主配置，不存在时按宿主模板创建，节点名默认 local，监听 IP 默认 0.0.0.0。重复初始化拒绝覆盖设备身份。默认节点的私有文档、名称、监听 IP、预期公钥及自启开关按主配置绝对路径保存在设备表。安装版设备表为 `/usr/local/etc/nodus/state/nodus/mesh-bindings.json`，非安装版位于用户配置目录。设备表含私钥，须限制为服务账号独占的 0600 文件，不得作为普通日志或公开配置分享。

`mesh autostart` 返回设备表中的状态。加 `--enabled true` 时先校验身份，`false` 关闭自启。设置不启动或停止当前节点，初始化时自启关闭。未初始化时查询返回 false，设置退出 2。公钥不符退出 1。成功退出 0，JSON stdout 返回 `data.config` 和 `data.autostart`，JSON 错误写 stdout，人类错误写 stderr。安装器以服务用户在停服前执行同一查询。

通过 `--config` 指定宿主配置，或通过 `--profile` 独立管理共享 YAML，两者互斥。独立文件不参与服务自启。独立 YAML 要求名称唯一，不含 type、bind 或授权字段，授权不按同名继承。启动成功后记录名称和监听 IP，停止只释放本次运行句柄。

初始化不得占用绑定表路径。完整绑定表上限为 64 KiB，超限退出 1 并保留旧表。若 Core 已启动但保存失败，CLI 尝试关闭该节点，保留原错误和退出码。`error.phase` 为 `mesh-binding-save`，`error.params` 含 `binding_phase`、`network_id` 和 `compensation`。其中 `confirmed=true` 表示已确认关闭，`false` 时查看 `compensation.error` 并用 `status` 核对该句柄。
