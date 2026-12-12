#!/usr/bin/env bash
# Linux/systemd 系统安装。软件与运行数据集中在 /usr/local/etc/nodus。
set -euo pipefail
umask 0077

fail() { printf 'nodus installation failed: %s\n' "$*" >&2; exit 1; }
usage() { printf '%s\n' 'Usage: tools/install.sh [--memory-budget SIZE] [--binary FILE] [--join-config FILE] [--qr-output SVG] (unlimited memory by default)'; }

budget=
binary=
join_config=
qr_output=
while (($#)); do
    case "$1" in
        --memory-budget) (($# >= 2)) || fail 'Missing memory budget'; [[ -n $2 ]] || fail 'Memory budget cannot be empty'; budget=$2; shift 2 ;;
        --join-config) (($# >= 2)) || fail 'Missing join configuration'; join_config=$2; shift 2 ;;
        --qr-output) (($# >= 2)) || fail 'Missing QR output path'; qr_output=$2; shift 2 ;;
        --binary) (($# >= 2)) || fail 'Missing binary path'; binary=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; fail "Unknown option $1" ;;
    esac
done
[[ -z $qr_output || -n $join_config ]] || fail '--qr-output requires --join-config'
if [[ -n $join_config ]]; then
    join_config=$(realpath -- "$join_config")
    [[ -n $qr_output ]] || qr_output="${join_config%.json}.svg"
    qr_output=$(realpath -m -- "$qr_output")
fi
[[ $(uname -s) == Linux ]] || fail 'System installation requires Linux'
[[ -z $budget || $budget =~ ^[1-9][0-9]*([Bb]|[Kk]([Bb]|[Ii][Bb])?|[Mm]([Bb]|[Ii][Bb])?|[Gg]([Bb]|[Ii][Bb])?)?$ ]] ||
    fail 'Use a positive integer and a valid unit, e.g. --memory-budget 128MiB'
budget_args=()
if [[ -n $budget ]]; then budget_args=(--memory-budget "$budget"); fi
budget_unit=
if [[ -n $budget ]]; then budget_unit=" --memory-budget $budget"; fi
[[ -x /usr/bin/busctl ]] || fail "Reading service arguments requires /usr/bin/busctl"
command -v systemctl >/dev/null || fail 'systemctl not found'
[[ -d /run/systemd/system ]] || fail 'System systemd instance is not running'

script="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)/install.sh"
project="$(cd -- "$(dirname -- "$script")/.." && pwd -P)"
if [[ -z $binary ]]; then binary="$project/nodus"; fi
binary="$(realpath -- "$binary")"
case "$(uname -m)" in
    aarch64|arm64) core_arch=arm64 ;;
    x86_64|amd64) core_arch=x86_64 ;;
    *) fail 'CLI requires Linux arm64 or x86_64' ;;
esac
core_name="nodus-core-linux-$core_arch-gnu"
core_source="$(dirname -- "$binary")/core/1.0.0"
for source in "$core_source/$core_name" "$core_source/LICENSE" "$core_source/manifest.json"; do
    [[ -f $source && ! -L $source ]] || fail "Missing bundled Core file: $source"
done
[[ -x "$core_source/$core_name" ]] || fail 'Core binary is not executable'
[[ -f $binary && -x $binary ]] || fail 'Cannot find an executable nodus binary'
if ((EUID != 0)); then
    NODUS_CORE_BINARY="$core_source/$core_name" "$binary" version --json >/dev/null || fail 'Binary cannot run on this Linux host'
    sudo -- "$script" "${budget_args[@]}" --binary "$binary"
    if [[ -n $join_config ]]; then "$binary" mesh qr --input "$join_config" --output "$qr_output"; fi
    exit $?
fi

root=/usr/local/etc/nodus
exe="$root/nodus"
unit="$root/nodus.service"
bin_link=/usr/local/bin/nodus
unit_link=/etc/systemd/system/nodus.service
service_user=nodus

check_link() {
    local link=$1 target=$2
    if [[ -L $link ]]; then
        [[ $(readlink -- "$link") == "$target" ]] || fail "Preserving existing link $link"
    elif [[ -e $link ]]; then
        fail "Preserving existing file $link"
    fi
}
check_link "$bin_link" "$exe"
check_link "$unit_link" "$unit"
[[ ! -L $root ]] || fail "$root must be a real directory"
if [[ -e $root && ( ! -d $root || $(stat -c '%u:%a' -- "$root") != 0:755 ) ]]; then
    fail "$root must be owned by root with mode 0755"
fi
install -d -m 0755 -o root -g root -- "$root"
[[ ! -L "$root/.install.lock" ]] || fail 'Installation lock cannot be a symlink'
exec 9>"$root/.install.lock"
flock -n 9 || fail 'Another installation is in progress'
check_link "$bin_link" "$exe"
check_link "$unit_link" "$unit"
for installed in "$exe" "$unit"; do
    [[ ! -L $installed ]] || fail "Managed installation files cannot be symlinks: $installed"
    if [[ -e $installed ]]; then
        [[ -f $installed && $(stat -c '%u:%h' -- "$installed") == 0:1 ]] ||
            fail "Cannot verify ownership of managed file: $installed"
    fi
done
if [[ -e $exe || -e $unit || -L $bin_link || -L $unit_link ]]; then
    [[ -f $exe && -f $unit && -L $unit_link && -L $bin_link ]] || fail 'Incomplete installation. Check managed paths first.'
fi
if ! id "$service_user" >/dev/null 2>&1; then
    useradd --system --user-group --home-dir "$root/state" --no-create-home --shell /usr/sbin/nologin "$service_user"
fi
uid=$(id -u "$service_user")
group=$(id -gn "$service_user")
[[ $uid != 0 ]] || fail 'Service account must not be root'
for directory in run state logs; do
    [[ ! -L "$root/$directory" ]] || fail "Installation subdirectory cannot be a symlink: $directory"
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
    fail 'Binary cannot run on this Linux host'
if [[ -f $unit ]]; then
    # 读取已合并覆盖项的生效参数，拒绝按尚未重载的旧单元预检。
    [[ $(systemctl show nodus.service -p NeedDaemonReload --value) == no ]] ||
        fail 'Unit changes pending. Run systemctl daemon-reload first.'
    config=$(runuser -u "$service_user" -- "$stage/nodus" config path --service nodus.service) ||
        fail 'Cannot determine the configuration path. Service left running.'
    [[ $config == /* ]] || fail 'Service configuration path must be absolute'
else
    config="$root/config.yaml"
fi
if [[ ! -e $config && ! -L $config ]]; then
    # 已安装实例丢失配置时不以默认模板静默重新初始化。
    [[ ! -e $exe && ! -e $unit ]] || fail 'Missing configuration. Restore the original file before retrying.'
    install -d -m 0700 -o "$service_user" -g "$group" -- "$stage/config-init"
    runuser -u "$service_user" -- env NODUS_CORE_BINARY="$stage/core/1.0.0/$core_name" "$stage/nodus" --config "$stage/config-init/config.yaml" config init >/dev/null
    ln -- "$stage/config-init/config.yaml" "$config"
    rm -- "$stage/config-init/config.yaml"
fi
[[ ! -L $config && -f $config && $(stat -c '%u:%a:%h' -- "$config") == "$uid:600:1" ]] ||
    fail "$config must be a regular file owned by nodus with mode 0600 and a single link"
runuser -u "$service_user" -- env NODUS_CORE_BINARY="$stage/core/1.0.0/$core_name" "$stage/nodus" --config "$config" "${budget_args[@]}" config check >/dev/null
# 暂存程序和服务使用同一设备表，停服前核验启用自启的身份。
runuser -u "$service_user" -- env XDG_CONFIG_HOME="$root/state" NODUS_CORE_BINARY="$stage/core/1.0.0/$core_name" \
    "$stage/nodus" --config "$config" mesh autostart >/dev/null ||
    fail 'Device autostart verification failed. Service left running.'
if [[ -f $unit ]]; then
    # 用户可直接修改服务或添加覆盖项。升级时只按显式请求修改预算。
    cp -p -- "$unit" "$stage/nodus.service"
    if [[ -n $budget ]]; then
        # 覆盖文件可重置基础启动行。无法确定修改会生效时保留原实例。
        unit_text=$(systemctl cat --no-pager nodus.service) || fail 'Cannot verify the service startup command'
        [[ $(grep -Ec '^[[:space:]]*ExecStart[[:space:]]*=' <<<"$unit_text") == 1 ]] ||
            fail 'ExecStart is overridden. Set the budget in the effective startup command.'
        [[ $(grep -c '^ExecStart=' "$unit") == 1 ]] &&
            ! grep -Eq '^ExecStart=.*\\$' "$unit" ||
            fail 'Cannot safely change the budget. Edit the custom unit directly.'
        # 只替换生成器写入的预算位置，不改动引号内的配置路径。
        sed -E -i '/^ExecStart=/ { s/ --memory-budget [0-9]+[A-Za-z]*$//; s/ --memory-budget [0-9]+[A-Za-z]* (--log-dir [^[:space:]]+)$/ \1/; s/$/ --memory-budget '"$budget"'/; }' "$stage/nodus.service"
    fi
else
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
Environment=XDG_CONFIG_HOME=$root/state
Environment=NODUS_CORE_BINARY=$root/core/1.0.0/$core_name
ExecStart=$exe --socket $root/run/nodus.sock run --config $config$budget_unit --log-dir $root/logs
ExecReload=/bin/kill -HUP \$MAINPID
UMask=0077
NoNewPrivileges=true
Restart=on-failure

[Install]
WantedBy=multi-user.target
UNIT
fi
chmod 0644 "$stage/nodus.service"

# 保存完整上一版和服务状态，发布后只有通过本地就绪检查才提交升级。
deployment_committed=false
had_version=false
had_core=false
core_published=false
if [[ -e "$root/core" ]]; then
    [[ -d "$root/core" && ! -L "$root/core" && $(stat -c '%u:%a' "$root/core") == 0:755 ]] || fail 'Unexpected Core parent directory ownership'
fi
[[ ! -L "$root/core" && ! -L "$root/core/1.0.0" ]] || fail 'Managed Core directory cannot be a symlink'
if [[ -e "$root/core/1.0.0" ]]; then
    [[ -d "$root/core/1.0.0" && $(stat -c '%u:%a' "$root/core/1.0.0") == 0:755 ]] || fail 'Unexpected Core directory ownership'
    for item in "$root/core/1.0.0/"*; do
        case "$(basename -- "$item")" in LICENSE|manifest.json|nodus-core-linux-arm64-gnu|nodus-core-linux-x86_64-gnu) ;; *) fail 'Unmanaged files found. Preserving the Core directory.' ;; esac
        [[ -f $item && ! -L $item && $(stat -c '%u:%h' "$item") == 0:1 ]] || fail 'Unexpected Core file ownership'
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
        *) fail 'Cannot verify whether the service is enabled' ;;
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
        printf 'Deployment failed. Restoring previous deployment.\n' >&2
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
            printf 'Previous deployment restored. Configuration and node identity preserved.\n' >&2
        else
            printf 'Rollback unconfirmed. Recovery directory retained: %s\n' "$stage" >&2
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
    systemctl is-enabled --quiet nodus.service || fail 'Service is not enabled'
    systemctl is-active --quiet nodus.service || fail 'Service is not running'
    if [[ -n $budget ]]; then
        timeout 5s runuser -u "$service_user" -- "$exe" --timeout 2s --socket "$root/run/nodus.sock" "${budget_args[@]}" status >/dev/null ||
            fail 'Running instance did not confirm the requested memory budget'
    fi
    deployment_committed=true
    printf 'nodus.service started and enabled\nConfiguration: %s\nCommand: %s\n' "$config" "$bin_link"
    if [[ -n $join_config ]]; then
        owner=$(stat -c '%u' "$join_config")
        if [[ $owner == 0 ]]; then "$exe" mesh qr --input "$join_config" --output "$qr_output"
        else
            account=$(getent passwd "$owner" | cut -d: -f1)
            [[ -n $account ]] || fail 'QR input owner account does not exist. Node deployment completed.'
            runuser -u "$account" -- "$exe" mesh qr --input "$join_config" --output "$qr_output"
        fi
    fi
    exit 0
fi
fail 'Service readiness check failed. See journalctl -u nodus.service.'
