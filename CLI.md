# Nodus CLI 命令契约

`nodus` 仅负责 Linux Mesh 节点部署，非 Linux 目标编译时拒绝。主机进程、配置和身份文件由 CLI 管理；组网、授权、连接和控制资源语义由 Core 提供。系统安装见 [README.md](README.md)。

## 当前命令

| 命令 | 部署用途 |
| --- | --- |
| `help`、`version` | 帮助、版本、Core 来源与构建能力 |
| `config init/check/summary` | 创建宿主配置、离线校验与摘要；`--kind main` 为 Core 主 YAML，`--kind mesh` 仅离线校验 Tailscale/Headscale 配置，不表示已接入该节点部署 |
| `run`、`daemon` | 持有单个 Core 的 Mesh 节点宿主 |
| `status`、`stop` | 查询宿主或等待其关闭完成 |
| `config current/apply/reload` | 查询或更新宿主主配置，失败保留旧代次 |
| `mesh create/status/down` | 本地节点登记、真实 Mesh 状态和停用；可选择清除身份 |
| `logs status`、`diag export <FILE>` | Core 日志状态和私有脱敏宿主诊断 |

已移除代理、路由、节点测速、连接管理、DNS 缓存、TUN、透明网关、设备控制、MitM 和代理服务端命令，以及 `--connection-limit`、`--enable-tun` 和 `--kind gateway/server`。这些旧用法退出 2。当前为开发接口，IPC v4 客户端和守护进程必须配套升级。

## 1. 全局约定

### 1.1 二进制与全局参数

```text
nodus [全局选项] <子命令> [子命令选项] [参数]
```

| 选项 | L0 行为 | 默认值或来源 |
| --- | --- | --- |
| `--config <FILE>` | 可在命令前指定。离线 `config check/summary` 也可用位置参数，`run` 也接受命令名后的 `--config`。全局路径与位置参数或 `run` 内的路径冲突时退出 `2`。 | 调用方提供 |
| `--memory-budget <SIZE>` | 启动与离线 `config check/summary` 均可选；默认不设置 Core 内存上限。有效值交给 Core 根预算池。支持字节整数及 `B`、`K/KB/KiB`、`M/MB/MiB`、`G/GB/GiB`，带 K、M、G 的单位按 1024 进位。非法值退出 `2`。 | 调用方提供 |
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
{"ok":true,"schema_version":1,"revision":null,"data":{"topic":"nodus","help":"用法及可用命令"}}
```

参数错误示例：

```json
{"ok":false,"schema_version":1,"error":{"code":null,"name":"UsageError","message":"缺少子命令","phase":"cli-parse","origin":"cli","exit_code":2}}
```

成功对象包含 `ok`、`schema_version`、`revision` 和 `data`，其中 `data` 的结构随命令而定。离线命令的 `revision` 为 `null`。失败对象包含 `ok`、`schema_version` 和 `error`，其中 `error` 始终包含示例中的六个字段。无 Core 错误码时 `code` 为 `null`。存在相应信息时输出 `params`、`issues` 和 `recovery_hint`，仅在诊断被截断时输出 `issues_truncated: true`。由 Core 提供的问题位置可包含 `field`、`line`、`column` 和 `utf16_offset`。自动化应依据机器字段及退出码判断结果。

---

## 2. Mesh 部署宿主

### 2.1 守护进程与基础观测

#### `nodus run`（L1 前台守护）

```text
nodus [--socket <PATH>] run [--config <FILE>] [--memory-budget <SIZE>] [--log-dir <DIR>] [--state-dir <DIR>] [--mesh-bootstrap <FILE>]
```

`run` 与 `daemon` 等价。守护进程用主 YAML 及可选根内存预算创建 Core；未指定预算时不设上限。宿主只部署 Mesh，主配置必须关闭 `system-proxy`、`lan-share` 和 `tun`。启动及热更新拒绝启用这些能力的配置，拒绝热更新时保留旧配置和节点。未指定主配置时读取默认路径。

`SIGINT`、`SIGTERM` 与 `stop` 共用关闭流程，`SIGHUP` 对当前配置源执行热重载。启用监听、端口或认证的变更由 Core 判定是否需要重启，拒绝热更新时保留旧修订。

协调服务要求预授权注册时，在私有 Mesh 启动部署文件中加入 Core 契约的 `registration` 对象。CLI 在启动时将文件交付 Core，并通过 `mesh status` 呈现注册或目录错误。登记密钥保存在该私有文件中。

`--mesh-bootstrap <FILE>` 是可选的启动部署参数，须同时指定 `--state-dir <DIR>`，且仅接受一份文件。先在使用该状态目录的实例内执行 `nodus mesh create --network <ID>` 保存身份，再带部署参数启动。文件须为运行用户所有的 `0600` 或 `0400` 普通文件，使用 Core 的 `mesh_nodus_auto_start` JSON 请求格式及对应的 `network_id`，其中首次启动的 `directory.expected_revision` 使用 `null`。CLI 只在进程启动时交付该文件。文件或对应活动身份无效时守护进程启动失败，错误保留 Core 原因。目录与网络后续状态由 Core 管理，可通过 `nodus mesh status --network <ID> --json` 查询 `data.nodus_auto`。守护进程能受理查询时，签名授权及对端连接可能仍在等待。

需要在节点启动时发布受限 LAN 服务或预置操作授权，可在同一部署文件加入 Core 的 `control_setup` 对象。它包含 `schema_version: 1` 和 `setup` 数组。数组按顺序提交 `discover`、`confirm`，以及按需的 `allow_access`、`grant`。Core 使用当前签名目录核对对端公钥并校验整份配置。

```json
{
  "control_setup": {
    "schema_version": 1,
    "setup": [
      {"action":"discover","resource_id":"web","display_name":"LAN service","endpoint":"192.168.10.20:8080","transport":"tcp"},
      {"action":"confirm","resource_id":"web"}
    ]
  }
}
```

上述片段加入已有 `mesh_nodus_auto_start` 请求对象。确认资源后可用 `allow_access` 的 `resource_id` 和 `initiator_keys` 显式授予 LAN 访问。公钥可从各节点的 `mesh status` 获取。实例就绪后，现有 `mesh status --network <ID> --json` 的 `data.control_status` 直接显示 Core 回执。用 `transport_ready`、`setup_pending` 和登记数量判断部署进度。异步目录或配置失败仍从 `data.nodus_auto.last_error_code` 读取。修改启动计划后通过已有部署流程重启到新 Core 实例。本地 CLI 控制面继续使用 `mesh create`、`status`、`down`。

本地协议先交换版本和实例身份。每连接受理一个请求，使用 4 字节大端长度和 JSON 正文，请求最多 8 KiB、响应最多 512 KiB。收到完整请求后操作按实例串行执行。断开或超时可能丢失确认，有副作用的操作返回退出码 8，调用方可查询当前实例和配置修订。

#### `nodus stop` `[IPC][L1]`

向运行中的守护进程发出优雅停止指令，并等待其完成真实资源释放与系统网络还原后返回。

```text
nodus [--timeout <DURATION>] stop
```

#### `nodus status` `[IPC][L1]`

输出宿主实例 ID、运行时长、配置修订和摘要、根内存预算与最近重载错误，`root_memory_budget_bytes: null` 表示未设置上限。`root_memory_used_bytes` 为 `null` 表示暂无该观测，Mesh 授权和连接状态使用 `mesh status` 查询。

#### `nodus version` `[离线][L0 已实现]`

输出版本和当前支持状态，字段以文首登记及 `nodus version --json` 为准。

---

### 2.2 配置管理（`nodus config`）

| 命令 | 模式／阶段 | 说明 |
| --- | --- | --- |
| `nodus config check <FILE> [--kind <main\|mesh>]` | `[离线][L0 已实现]` | 使用对应类型的离线校验入口，返回实际结果 |
| `nodus config summary <FILE> [--kind <main\|mesh>]` | `[离线][L0 已实现]` | 通过同一校验后返回该类型的只读摘要 |
| `nodus config apply <FILE> [--expected-revision <N>]` | `[IPC][L1]` | 原子发布新配置；若修订不匹配或校验失败，保留当前运行快照且不断开旧连接 |
| `nodus config reload` | `[IPC][L1]` | 重读当前活动配置路径并原子发布 |
| `nodus config current` | `[IPC][L1]` | 查看当前生效配置路径、修订代次、生效时间与摘要 |

离线命令可用 `nodus --config <FILE> config check` 或 `nodus --config <FILE> config summary` 代替位置参数。两种方式同时提供时须指向同一规范化路径。两条命令均接受 `--memory-budget <SIZE>`，位置和重复规则见第 1.1 节。

| `--kind` | L0 输入与机器摘要 |
| --- | --- |
| `main`（默认） | Core 主配置 YAML。JSON 成功结果的 `data.main_summary` 包含路由模式、监听端口、节点和规则数量等。 |
| `mesh` | 解析 Tailscale 类型的 JSON 配置并校验。摘要放在 `data.mesh_network_kind`。 |

参数或预算值非法时退出 `2`。将有效预算提交到 Core 失败时，按原始 Core 错误映射，并标记阶段 `budget-apply`。主配置校验返回错误集合时，首项为文件权限拒绝则退出 `5`，其余情况退出 `3`，包括作为主配置问题返回的预算错误。其他配置类型的文件读取或 Core 校验失败沿各自的错误映射。主配置问题保留原始 Core 错误码，字段位置与截断状态见第 1.5 节。

---

### 2.3 Linux Mesh 节点部署（`nodus mesh`）

已实现的操作通过同 UID 本地 IPC 控制活动守护进程。每条操作都必须指定 `--network <ID>`。客户端和守护进程均使用 IPC v4，版本不匹配时在发送请求前拒绝。

| 命令 | 模式／阶段 | 说明 |
| --- | --- | --- |
| `nodus mesh create --network <ID>` | `[IPC][L1 已实现]` | 由 Core 生成 Nodus 节点身份并登记。同名活动节点返回 Core 错误。指定 `run --state-dir <DIR>` 时保存身份。 |
| `nodus mesh status --network <ID>` | `[IPC][L1 已实现]` | 查看指定活动节点、本机公钥、权限代次、活动对等节点数量和观测。 |
| `nodus mesh down --network <ID> [--purge-identity]` | `[IPC][L1 已实现]` | 停用指定节点并等待 Core 释放活动资源。显式指定 `--purge-identity` 时清除该节点保存的身份，也可用于已停用的节点。 |

`create` 与 `status` 的 JSON `data` 返回 `network_id`、`network_kind`（`nodus-self-hosted`）、`local_node_public_key`（`nodekey:` 字符串）、`authority_generation`、`active_peer_count` 和 `peers`。创建时对等节点数量为 `0`，列表为空。`down` 返回网络标识、类型及撤销后的代次。主配置修订号在这些操作中保持原值。

守护进程使用已存在的私有 `--state-dir <DIR>` 时，把由 Core 生成的身份保存为 `0600` 文件。重启时仅恢复活动节点。默认停用保留身份，再次 `mesh create` 复用原公钥。清除已停用身份的回执包含 `network_id` 与 `identity_purged: true`。缺省状态目录时，身份随守护进程退出而释放。创建成功表示完成本地登记。变更请求返回确认丢失时，可用 `nodus mesh status --network <ID>` 核对活动状态。

---

## 3. 部署诊断

`logs status` 返回 Core 的日志状态。`diag export <FILE>` 只导出实例、配置代次、根内存预算与配置摘要，不包含身份、私钥或启动部署文件正文。新导出文件采用私有权限；目标已存在时拒绝覆盖。尚未提供日志 tail/export。

## 4. 普通用户部署示例

在当前用户独占的 `0700` 工作目录内初始化配置并运行宿主。`state` 目录须已存在且为 `0700`。

```bash
nodus --config /private/path/config.yaml config init
nodus --socket /private/path/nodus.sock run --config /private/path/config.yaml --memory-budget 128MiB --state-dir /private/path/state
```

另一个终端查询同一实例：

```bash
nodus --socket /private/path/nodus.sock mesh create --network lab --json
nodus --socket /private/path/nodus.sock mesh status --network lab --json
nodus --socket /private/path/nodus.sock stop --json
```

`create` 完成本地登记，实际入网须按启动部署文件交付 Core 所需的目录和授权配置，并查询实际状态。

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
