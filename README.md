# Nodus CLI

`nodus` 仅负责 Linux Mesh 节点部署，提供安装、配置交付、节点身份保存与恢复、进程启停、本地状态查询和必要诊断。Mesh 协议与节点业务由 Core 执行。项目职责见[《代码编写规范》第二章](agents/代码编写规范.md#二项目职责与-core-边界must)，当前接入的命令见 [CLI.md](CLI.md)。

非 Linux 目标在编译阶段明确拒绝。支持目标为 Linux x86_64 和 arm64；测试须在 Linux 执行，最低系统兼容性以实际验收为准。开发主机可交叉编译 Linux 目标。

## Linux 系统安装

在具有 systemd 的主机上解压对应架构的预构建发布包，再执行安装脚本。发布包包含 `nodus`、`core/1.0.0/` 和 `tools/`。服务器不使用源码构建；缺少二进制或配套 Core 时明确失败。

```bash
./tools/install.sh
./tools/install.sh --binary /path/to/nodus
```

脚本通过 sudo 执行系统安装步骤，生成默认配置并保留已存在的配置。安装结束前，系统级 `nodus.service` 必须已运行、已启用开机自启，并能通过本地控制接口查询。服务开机随 `multi-user.target` 启动，以非 root 的 `nodus` 系统账号运行，无需有用户登录。

升级前保留已安装的二进制和服务单元。新版本启动或就绪检查失败时，恢复旧版文件和原服务启停、自启状态。配置和节点身份在回滚期间保留。回滚无法确认时，脚本报告恢复目录。

| 项目 | 路径 |
| --- | --- |
| 主配置 | `/usr/local/etc/nodus/config.yaml` |
| 可执行文件 | `/usr/local/etc/nodus/nodus`，从 `/usr/local/bin/nodus` 软链接 |
| 服务单元 | `/usr/local/etc/nodus/nodus.service`，从 `/etc/systemd/system/nodus.service` 软链接 |
| 控制 Socket | `/usr/local/etc/nodus/run/nodus.sock` |
| 私有目录 | `/usr/local/etc/nodus/state`、`/usr/local/etc/nodus/logs` |
| 可选 Mesh 启动部署 | `/usr/local/etc/nodus/mesh-bootstrap.json` |

```bash
systemctl status nodus.service
sudo -u nodus /usr/local/bin/nodus status --json
sudoedit /usr/local/etc/nodus/config.yaml
sudo -u nodus /usr/local/bin/nodus config reload --json
```

新配置关闭本地代理、LAN 共享与系统 TUN 接管。旧配置不会被安装脚本覆盖；旧配置若启用了这些能力，须先显式关闭，再运行 Mesh 宿主。以普通用户直接运行开发二进制时，用 `nodus config init` 生成 `$XDG_CONFIG_HOME/nodus/config.yaml`，未设置时使用 `$HOME/.config/nodus/config.yaml`，运行时显式提供私有目录中的 Socket 路径。

如需在系统服务启动时自动组网，先以 `nodus` 服务账号执行 `mesh create --network <ID>` 保存节点身份。将 [Mesh 启动部署文件](CLI.md) 放在上表可选路径，由 `nodus` 所有且权限为 `0600` 或 `0400`，然后用原安装命令重新部署服务单元。安装脚本保留该文件，服务启动后由 Core 获取外部签名目录并建立连接。用 `sudo -u nodus /usr/local/bin/nodus mesh status --network <ID> --json` 查看本机授权和 UDP 会话状态。

需要随节点部署受限 LAN 服务时，在同一启动文件内设置 `control_setup`。服务按原路径交付 Core，`mesh status` 的 `data.control_status` 提供控制传输、部署等待状态和资源登记结果。 [部署配置与状态字段](CLI.md#21-守护进程与基础观测)

## 阶段实施状态

L0 已交付，Mesh 部署宿主与身份恢复已接入工作区；当前验证与剩余部署验收见本地 `TODO.md`。可用 `nodus mesh create --network lab` 配置本地 Nodus 节点，用 `mesh status` 查询或用 `mesh down` 移除。守护进程指定私有 `--state-dir` 时保存并恢复节点身份。 [命令契约](CLI.md)

开发规范和依赖许可分别见 [AGENTS.md](AGENTS.md) 与 [LICESE.md](LICESE.md)。

职责收敛后已移除 `proxy`、`route`、`node`、`conn`、`dns`、`tun`、`gateway`、`device`、`mitm`、`server` 命令，`--connection-limit`、`--enable-tun` 选项及 `--kind gateway/server`。这些调用返回用法错误（退出码 2）。本地控制协议更新为 v4，客户端和守护进程需一起升级。

## 独立构建与 Core 二进制

CLI 不链接 Core crate，也不依赖私有 Core 项目目录。配置解析、组网、身份及预算裁决由 `core/1.0.0/` 的预构建最小 Core 二进制执行。两者使用私有 stdin/stdout 有界 JSON 帧通信，不开放额外网络管理端口。CLI 启动时核对资源权限、SHA-256、协议、架构及 `mesh-node` 能力；Core 不可用时明确失败。

在开发机使用 Rust Linux target、Zig 与 cargo-zigbuild 独立构建发布包：

```bash
python3 tools/package.py --arch arm64 --output /path/to/new-output
python3 tools/package.py --arch x86_64 --output /path/to/another-new-output
```

已有输出目录拒绝覆盖。工具只编译 CLI，并打包对应架构的既有 Core、MIT 许可、校验清单及 `notices/`，不编译或复制私有 Core 项目。版本目录名为 `1.0.0`，实际 Core 开发版本及源码 dirty 状态以 `manifest.json` 和进程版本回执为准。Core 二进制固定 `mesh-node`，版本输出的 C ABI 版本及能力位为 0。

默认从 CLI 可执行文件旁的 `core/1.0.0/` 定位 Core。开发测试可显式设置绝对路径 `NODUS_CORE_BINARY`，仍须有同目录清单且通过校验，不回退到其他 Core。运行集成测试时向测试进程传入对应架构的该变量。外部协调服务工具回归单独标记为 ignored，通过 `NODUS_TEST_COORDINATOR` 显式提供工具路径再执行。

## 卸载并保留节点资产

```bash
./tools/uninstall.sh
```

卸载先核对固定安装路径、服务单元和执行程序的归属，再停止服务、移除受管程序与服务链接。默认保留 `/usr/local/etc/nodus` 中的配置、节点身份、日志及专用账号，重新安装后可恢复身份。归属不明或安装不完整时拒绝删除，不提供隐式彻底清除。

内存预算默认不设置上限；需要限额时向安装脚本或 `nodus run` 传入 `--memory-budget 256MiB`。重新安装会更新服务预算并重启，保留配置与身份。

## 入网二维码与邀请

新增 `src/join_qr.rs` 负责离线 QR 编码，`src/deployment.rs` 委派协调服务与官方 tailnet 组件；`tools/tailnet.sh` 是编译进 `nodus` 的 Linux/systemd 管理脚本，不要求在目标机另放一份脚本。二维码编码使用 MIT 的 qrcodegen，无传递依赖。

已部署 Nodus 协调服务后，先建立其账号可写的私有邀请目录，然后创建新设备的入网邀请：

```bash
sudo install -d -m 0700 -o nodus-coordinator -g nodus-coordinator /var/lib/nodus-coordinator/invitations
sudo nodus invite create --id phone --node-id 3 --ipv4 10.99.0.3 --ipv6 fd99::3 --endpoint 192.0.2.30:48889 --expires-in 3600 --rendezvous 192.0.2.10:48444 --output /var/lib/nodus-coordinator/invitations/phone.json --qr-output /var/lib/nodus-coordinator/invitations/phone.svg
sudo nodus invite export --id phone --output /var/lib/nodus-coordinator/invitations/phone-copy.json --qr-output /var/lib/nodus-coordinator/invitations/phone-copy.svg
sudo nodus invite revoke --id phone
```

示例 UDP 地址须替换为实际部署地址；存在 NAT 时使用协调服务会合配置，并填写适用的初始可达端点。新设备在本机生成身份，首次有效登记后绑定公钥；二维码不含节点私钥。SVG/JSON 含登记凭据，应私密传给目标设备。App 既有导入解析器可读取这些 JSON 字段；实际扫码入口随 App 平台实现，CLI 不代替 App 证书信任设置。

已有私有配置可单独导出，或安装成功后导出：

```bash
nodus mesh qr --input /private/join.json --output /private/join.svg
./tools/install.sh --binary /path/to/nodus --join-config /private/join.json --qr-output /private/join.svg
```

安装后的二维码导出失败不撤销已完成的节点部署。完整的凭据、输出权限、重试及生命周期见 [命令契约](CLI.md#3-节点邀请与二维码)。

## 同一 VPS 共存 Tailscale 与 Headscale 节点

准备同版本官方 Linux 二进制后：

```bash
sudo nodus tailnet install --instance ts-main --kind tailscale --tailscale-bin /path/to/tailscale --tailscaled-bin /path/to/tailscaled
sudo nodus tailnet install --instance hs-main --kind headscale --login-server https://headscale.example.com --tailscale-bin /path/to/tailscale --tailscaled-bin /path/to/tailscaled
sudo nodus tailnet status --instance ts-main --json
sudo nodus tailnet status --instance hs-main --json
```

两者均为官方 `tailscaled` 的独立用户态实例，与既有 `nodus.service` 共存。每个实例单独保存身份、状态和 Socket，不修改主机路由/DNS。安装与服务启动不代表已登录；需要登记时使用 `nodus tailnet up --instance ID`，或通过 `--auth-key-file` 提供 root 的私有凭据文件。卸载保留身份，升级失败回滚仅处理目标实例。Headscale 是接入已有控制服务器，不包含控制服务器部署。具体路径、待配置状态与操作契约见 [官方节点部署](CLI.md#4-官方-tailscale--headscale-节点共存)。


## 安装故障回归

`tests/test_installation.rs` 默认忽略需要 root/systemd 的故障集成测试，显式在隔离 Linux 使用 `--ignored --test-threads=1` 执行；`tests/support/systemd_installers.py` 为其专用夹具，创建并清理独占实例和账号。它覆盖首次安装发布前失败的安全重试，以及旧实例恢复必须经真实本地 IPC 确认；替身运行组件与缩短的测试等待窗口不代表真实账户或最低系统验收。

## 随附 Core 的许可检查

第三方许可原文保留在 `notices/`；`core/1.0.0/manifest.json` 按固定 Core 资产的实际构建记录登记组件版本、适用架构及原文哈希，包含 ring 的 BoringSSL／once_cell 等嵌套声明。`tools/package.py` 在构建前及复制到包内后核验这些材料，缺失、越界或内容不符时阻止分发，不需要私有 Core 项目目录。

```bash
python3 tools/package.py --arch arm64 --check-resources
python3 tools/package.py --arch x86_64 --check-resources
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -p test_package_resources.py -v
```
