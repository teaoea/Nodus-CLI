#!/usr/bin/env bash
# Linux/systemd 系统安装。软件与运行数据集中在 /usr/local/etc/nodus。
set -euo pipefail
umask 0077

fail() { printf 'nodus 安装失败：%s\n' "$*" >&2; exit 1; }
usage() { printf '%s\n' '用法：tools/install.sh [--memory-budget SIZE] [--binary FILE] [--join-config FILE] [--qr-output SVG]（默认不设置内存上限）'; }

budget=
binary=
join_config=
qr_output=
while (($#)); do
    case "$1" in
        --memory-budget) (($# >= 2)) || fail '缺少预算值'; [[ -n $2 ]] || fail '预算不能为空'; budget=$2; shift 2 ;;
        --join-config) (($# >= 2)) || fail '缺少入网配置'; join_config=$2; shift 2 ;;
        --qr-output) (($# >= 2)) || fail '缺少二维码输出路径'; qr_output=$2; shift 2 ;;
        --binary) (($# >= 2)) || fail '缺少二进制路径'; binary=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; fail "未知选项 $1" ;;
    esac
done
[[ -z $qr_output || -n $join_config ]] || fail '--qr-output 需要 --join-config'
if [[ -n $join_config ]]; then
    join_config=$(realpath -- "$join_config")
    [[ -n $qr_output ]] || qr_output="${join_config%.json}.svg"
    qr_output=$(realpath -m -- "$qr_output")
fi
[[ $(uname -s) == Linux ]] || fail '系统安装脚本仅支持 Linux'
[[ -z $budget || $budget =~ ^[1-9][0-9]*([Bb]|[Kk]([Bb]|[Ii][Bb])?|[Mm]([Bb]|[Ii][Bb])?|[Gg]([Bb]|[Ii][Bb])?)?$ ]] ||
    fail '预算必须为正整数及有效单位，例如 --memory-budget 128MiB'
budget_args=()
if [[ -n $budget ]]; then budget_args=(--memory-budget "$budget"); fi
budget_unit=
if [[ -n $budget ]]; then budget_unit=" --memory-budget $budget"; fi
command -v systemctl >/dev/null || fail '目标系统没有 systemctl'
[[ -d /run/systemd/system ]] || fail '系统级 systemd 未运行'

script="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)/install.sh"
project="$(cd -- "$(dirname -- "$script")/.." && pwd -P)"
if [[ -z $binary ]]; then binary="$project/nodus"; fi
binary="$(realpath -- "$binary")"
case "$(uname -m)" in
    aarch64|arm64) core_arch=arm64 ;;
    x86_64|amd64) core_arch=x86_64 ;;
    *) fail 'CLI 仅支持 Linux arm64 或 x86_64' ;;
esac
core_name="nodus-core-linux-$core_arch-gnu"
core_source="$(dirname -- "$binary")/core/1.0.0"
for source in "$core_source/$core_name" "$core_source/LICENSE" "$core_source/manifest.json"; do
    [[ -f $source && ! -L $source ]] || fail "发布包缺少 Core 文件：$source"
done
[[ -x "$core_source/$core_name" ]] || fail 'Core 二进制不可执行'
[[ -f $binary && -x $binary ]] || fail '找不到可执行的 nodus 二进制'
if ((EUID != 0)); then
    NODUS_CORE_BINARY="$core_source/$core_name" "$binary" version --json >/dev/null || fail '二进制无法在当前 Linux 主机运行'
    sudo -- "$script" "${budget_args[@]}" --binary "$binary"
    if [[ -n $join_config ]]; then "$binary" mesh qr --input "$join_config" --output "$qr_output"; fi
    exit $?
fi

root=/usr/local/etc/nodus
exe="$root/nodus"
config="$root/config.yaml"
mesh_bootstrap="$root/mesh-profile.yaml"
unit="$root/nodus.service"
bin_link=/usr/local/bin/nodus
unit_link=/etc/systemd/system/nodus.service
service_user=nodus

check_link() {
    local link=$1 target=$2
    if [[ -L $link ]]; then
        [[ $(readlink -- "$link") == "$target" ]] || fail "保留已有链接 $link"
    elif [[ -e $link ]]; then
        fail "保留已有文件 $link"
    fi
}
check_link "$bin_link" "$exe"
check_link "$unit_link" "$unit"
[[ ! -L $root ]] || fail "$root 必须是实际目录"
if [[ -e $root && ( ! -d $root || $(stat -c '%u:%a' -- "$root") != 0:755 ) ]]; then
    fail "$root 必须由 root 所有且权限为 0755"
fi
install -d -m 0755 -o root -g root -- "$root"
[[ ! -L "$root/.install.lock" ]] || fail '安装锁不能是软链接'
exec 9>"$root/.install.lock"
flock -n 9 || fail '另一个安装进程正在运行'
check_link "$bin_link" "$exe"
check_link "$unit_link" "$unit"
for installed in "$exe" "$unit"; do
    [[ ! -L $installed ]] || fail "受管安装文件不能是软链接：$installed"
    if [[ -e $installed ]]; then
        [[ -f $installed && $(stat -c '%u:%h' -- "$installed") == 0:1 ]] ||
            fail "无法确认受管安装文件的归属：$installed"
    fi
done
if [[ -e $exe || -e $unit || -L $bin_link || -L $unit_link ]]; then
    [[ -f $exe && -f $unit && -L $unit_link && -L $bin_link ]] || fail '既有安装不完整，请先核对受管路径'
    # 旧启动依赖不能静默变成空宿主；只识别迁移前置条件，不读取或转换旧格式。
    # 在账号／数据目录调整、候选暂存、停服及替换之前拒绝，保留活动节点与原资产。
    if [[ ! -e $mesh_bootstrap && ! -L $mesh_bootstrap ]] &&
        { [[ -e "$root/mesh-bootstrap.json" || -L "$root/mesh-bootstrap.json" ]] ||
          grep -Eq '^[[:space:]]*ExecStart=.*[[:space:]]--mesh-bootstrap([[:space:]]|=)' "$unit"; }; then
        fail "已有节点尚未完成迁移：请先显式准备当前格式的 $mesh_bootstrap（nodus 所有，0600 或 0400），核对身份与授权后再升级；原服务、安装文件、配置和身份保持，不自动转换旧配置或生成新身份"
    fi
fi
if ! id "$service_user" >/dev/null 2>&1; then
    useradd --system --user-group --home-dir "$root/state" --no-create-home --shell /usr/sbin/nologin "$service_user"
fi
uid=$(id -u "$service_user")
group=$(id -gn "$service_user")
[[ $uid != 0 ]] || fail '服务账号必须是非 root 账号'
for directory in run state logs; do
    [[ ! -L "$root/$directory" ]] || fail "安装子目录不能是软链接：$directory"
    install -d -m 0700 -o "$service_user" -g "$group" -- "$root/$directory"
done

stage=$(mktemp -d -- "$root/.install.XXXXXXXX")
trap 'rm -rf -- "$stage"; if [[ -n ${build_dir:-} ]]; then rm -rf -- "$build_dir"; fi' EXIT
chmod 0755 "$stage"
install -m 0755 -o root -g root -- "$binary" "$stage/nodus"
install -d -m 0755 -o root -g root -- "$stage/core" "$stage/core/1.0.0"
install -m 0755 -o root -g root -- "$core_source/$core_name" "$stage/core/1.0.0/$core_name"
install -m 0644 -o root -g root -- "$core_source/LICENSE" "$core_source/manifest.json" "$stage/core/1.0.0/"
# 清单与实际 Core 的版本握手均由 CLI 执行，安装脚本不复制进程协议。

runuser -u "$service_user" -- env NODUS_CORE_BINARY="$stage/core/1.0.0/$core_name" "$stage/nodus" version --json >/dev/null ||
    fail '二进制无法在当前 Linux 主机运行'
if [[ ! -e $config && ! -L $config ]]; then
    # 已安装实例丢失配置时不以默认模板静默重新初始化。
    [[ ! -e $exe && ! -e $unit ]] || fail '已有安装的配置缺失，请恢复原配置后重试；不会重新初始化'
    install -d -m 0700 -o "$service_user" -g "$group" -- "$stage/config-init"
    runuser -u "$service_user" -- env NODUS_CORE_BINARY="$stage/core/1.0.0/$core_name" "$stage/nodus" --config "$stage/config-init/config.yaml" config init >/dev/null
    ln -- "$stage/config-init/config.yaml" "$config"
    rm -- "$stage/config-init/config.yaml"
fi
[[ ! -L $config && -f $config && $(stat -c '%u:%a:%h' -- "$config") == "$uid:600:1" ]] ||
    fail "$config 必须是 nodus 所有、0600 权限且没有硬链接的普通文件"
runuser -u "$service_user" -- env NODUS_CORE_BINARY="$stage/core/1.0.0/$core_name" "$stage/nodus" --config "$config" "${budget_args[@]}" config check >/dev/null
mesh_args=
if [[ -e $mesh_bootstrap || -L $mesh_bootstrap ]]; then
    [[ ! -L $mesh_bootstrap && -f $mesh_bootstrap ]] ||
        fail "$mesh_bootstrap 必须是普通文件"
    case "$(stat -c '%u:%a:%h' -- "$mesh_bootstrap")" in
        "$uid:600:1"|"$uid:400:1") ;;
        *) fail "$mesh_bootstrap 必须由 nodus 所有，权限为 0600 或 0400，且没有硬链接" ;;
    esac
    mesh_args=" --mesh-bootstrap $mesh_bootstrap"
fi
cat > "$stage/nodus.service" <<UNIT
[Unit]
Description=Nodus Mesh node deployment service
After=network.target

[Service]
Type=exec
User=nodus
Group=$group
WorkingDirectory=$root
Environment=HOME=$root/state
Environment=NODUS_CORE_BINARY=$root/core/1.0.0/$core_name
ExecStart=$exe --socket $root/run/nodus.sock run --config $config$budget_unit --log-dir $root/logs$mesh_args
ExecReload=/bin/kill -HUP \$MAINPID
UMask=0077
NoNewPrivileges=true
Restart=on-failure

[Install]
WantedBy=multi-user.target
UNIT
chmod 0644 "$stage/nodus.service"

# 保存完整上一版和服务状态，发布后只有通过本地就绪检查才提交升级。
deployment_committed=false
had_version=false
had_core=false
core_published=false
if [[ -e "$root/core" ]]; then
    [[ -d "$root/core" && ! -L "$root/core" && $(stat -c '%u:%a' "$root/core") == 0:755 ]] || fail 'Core 父目录归属不符'
fi
[[ ! -L "$root/core" && ! -L "$root/core/1.0.0" ]] || fail '受管 Core 目录不能是软链接'
if [[ -e "$root/core/1.0.0" ]]; then
    [[ -d "$root/core/1.0.0" && $(stat -c '%u:%a' "$root/core/1.0.0") == 0:755 ]] || fail '受管 Core 目录归属不符'
    for item in "$root/core/1.0.0/"*; do
        case "$(basename -- "$item")" in LICENSE|manifest.json|nodus-core-linux-arm64-gnu|nodus-core-linux-x86_64-gnu) ;; *) fail 'Core 目录包含未受管文件，保留原目录' ;; esac
        [[ -f $item && ! -L $item && $(stat -c '%u:%h' "$item") == 0:1 ]] || fail 'Core 文件归属不符'
    done
    cp -a -- "$root/core/1.0.0" "$stage/previous-core"
    had_core=true
fi
was_active=false
was_enabled=false
if [[ -f $exe ]]; then
    had_version=true
    cp -p -- "$exe" "$stage/previous-nodus"
    cp -p -- "$unit" "$stage/previous-nodus.service"
    if systemctl is-active --quiet nodus.service; then was_active=true; fi
    case "$(systemctl is-enabled nodus.service 2>/dev/null || :)" in
        enabled) was_enabled=true ;;
        disabled|linked) ;;
        *) fail '无法确认既有服务的自启状态' ;;
    esac
fi

wait_ready() {
    local deadline=$((SECONDS+30))
    while ((SECONDS < deadline)); do
        if systemctl is-active --quiet nodus.service &&
            timeout 2s runuser -u "$service_user" -- "$exe" --timeout 1s --socket "$root/run/nodus.sock" status >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    return 1
}

finish_install() {
    local result=$? rollback_ok=true
    trap - EXIT INT TERM
    if ((result != 0)) && ! "$deployment_committed"; then
        printf '部署未通过，正在恢复发布前状态\n' >&2
        systemctl stop nodus.service >/dev/null 2>&1 || {
            if systemctl is-active --quiet nodus.service; then rollback_ok=false; fi
        }
        if "$core_published"; then
            rm -rf -- "$root/core/1.0.0" || rollback_ok=false
            if "$had_core"; then
                cp -a -- "$stage/previous-core" "$root/core/1.0.0" || rollback_ok=false
            fi
        fi
        if "$had_version"; then
            cp -p -- "$stage/previous-nodus" "$stage/restore-nodus" &&
                mv -fT -- "$stage/restore-nodus" "$exe" || rollback_ok=false
            cp -p -- "$stage/previous-nodus.service" "$stage/restore-nodus.service" &&
                mv -fT -- "$stage/restore-nodus.service" "$unit" || rollback_ok=false
            systemctl daemon-reload || rollback_ok=false
            if "$was_enabled"; then
                systemctl enable nodus.service || rollback_ok=false
            else
                systemctl disable nodus.service || rollback_ok=false
                [[ -L $unit_link ]] || ln -s -- "$unit" "$unit_link" || rollback_ok=false
                systemctl daemon-reload || rollback_ok=false
            fi
            systemctl reset-failed nodus.service >/dev/null 2>&1 || :
            if "$was_active"; then
                if ! timeout 10s systemctl start nodus.service || ! wait_ready; then rollback_ok=false; fi
            elif systemctl is-active --quiet nodus.service; then
                rollback_ok=false
            fi
            if "$was_enabled"; then
                systemctl is-enabled --quiet nodus.service || rollback_ok=false
            elif systemctl is-enabled --quiet nodus.service; then
                rollback_ok=false
            fi
        else
            if [[ -L $unit_link && $(readlink -- "$unit_link") == "$unit" ]]; then
                systemctl disable nodus.service || rollback_ok=false
                if [[ -L $unit_link ]]; then rm -- "$unit_link" || rollback_ok=false; fi
            fi
            if [[ -L $bin_link && $(readlink -- "$bin_link") == "$exe" ]]; then
                rm -- "$bin_link" || rollback_ok=false
            fi
            rm -f -- "$exe" "$unit" || rollback_ok=false
            systemctl daemon-reload || rollback_ok=false
        fi
        if "$rollback_ok"; then
            printf '已恢复发布前状态，配置与节点身份已保留\n' >&2
        else
            printf '回滚未确认，保留恢复目录：%s\n' "$stage" >&2
            exit "$result"
        fi
    fi
    rm -rf -- "$stage"
    if [[ -n ${build_dir:-} ]]; then rm -rf -- "$build_dir"; fi
    exit "$result"
}
trap finish_install EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# 服务停下后成对发布 CLI 与 Core，回滚时先恢复 Core 再启动上一版。
if "$was_active"; then systemctl stop nodus.service; fi
install -d -m 0755 -o root -g root -- "$root/core"
core_published=true
if [[ -d "$root/core/1.0.0" ]]; then mv -- "$root/core/1.0.0" "$stage/replaced-core"; fi
mv -- "$stage/core/1.0.0" "$root/core/1.0.0"
mv -fT -- "$stage/nodus" "$exe"
mv -fT -- "$stage/nodus.service" "$unit"
install -d -m 0755 -- /usr/local/bin
[[ -L $bin_link ]] || ln -s -- "$exe" "$bin_link"
[[ -L $unit_link ]] || ln -s -- "$unit" "$unit_link"

systemctl daemon-reload
if systemctl is-active --quiet nodus.service; then
    systemctl enable nodus.service
    systemctl restart nodus.service
else
    systemctl enable --now nodus.service
fi
if wait_ready; then
    systemctl is-enabled --quiet nodus.service || fail '服务未启用自启'
    systemctl is-active --quiet nodus.service || fail '服务未运行'
    deployment_committed=true
    printf 'nodus.service 已启动并启用自启\n配置：%s\n命令：%s\n' "$config" "$bin_link"
    if [[ -n $join_config ]]; then
        owner=$(stat -c '%u' "$join_config")
        if [[ $owner == 0 ]]; then "$exe" mesh qr --input "$join_config" --output "$qr_output"
        else
            account=$(getent passwd "$owner" | cut -d: -f1)
            [[ -n $account ]] || fail '二维码输入的账号不存在；节点部署已完成'
            runuser -u "$account" -- "$exe" mesh qr --input "$join_config" --output "$qr_output"
        fi
    fi
    exit 0
fi
fail '服务未通过本地就绪检查，请查看 journalctl -u nodus.service'
