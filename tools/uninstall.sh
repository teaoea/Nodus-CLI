#!/usr/bin/env bash
# 卸载本实例受管程序与服务，保留节点身份、配置、日志和账号。
set -euo pipefail
umask 0077
fail() { printf 'nodus uninstall failed: %s\n' "$*" >&2; exit 1; }
case "${1:-}" in
    -h|--help) printf '%s\n' 'Usage: tools/uninstall.sh (preserves configuration, node identity, logs and service account)'; exit 0 ;;
    '') ;;
    *) fail 'Unexpected additional arguments' ;;
esac
(($# == 0)) || fail 'Unexpected additional arguments'
[[ $(uname -s) == Linux ]] || fail 'Uninstall requires Linux'
script="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)/uninstall.sh"
if ((EUID != 0)); then exec sudo -- "$script"; fi
root=/usr/local/etc/nodus
exe="$root/nodus"
unit="$root/nodus.service"
bin_link=/usr/local/bin/nodus
unit_link=/etc/systemd/system/nodus.service

[[ ! -L $root ]] || fail 'Installation directory cannot be a symlink'
if [[ ! -e $root ]]; then
    for path in "$bin_link" "$unit_link"; do
        [[ ! -e $path && ! -L $path ]] || fail 'Missing installation directory. Preserving links with unverified ownership.'
    done
    printf '%s\n' 'nodus is not installed'
    exit 0
fi
[[ -d $root && $(stat -c '%u:%a' -- "$root") == 0:755 ]] || fail 'Cannot verify installation directory ownership or permissions'
lock="$root/.install.lock"
[[ ! -L $lock ]] || fail 'Installation lock cannot be a symlink'
if [[ -e $lock ]]; then
    [[ -f $lock && $(stat -c '%u:%h' -- "$lock") == 0:1 ]] || fail 'Cannot verify installation lock ownership'
fi
exec 9>"$lock"
flock -n 9 || fail 'Another installation or removal is in progress'
for path in "$exe" "$unit"; do
    [[ ! -L $path ]] || fail 'Managed executables and unit files cannot be symlinks'
    if [[ -e $path ]]; then
        [[ -f $path && $(stat -c '%u:%h' -- "$path") == 0:1 ]] || fail 'Cannot verify executable or unit file ownership'
    fi
done
for pair in "$bin_link:$exe" "$unit_link:$unit"; do
    link=${pair%%:*}; target=${pair#*:}
    if [[ -L $link ]]; then
        [[ $(readlink -- "$link") == "$target" ]] || fail 'Preserving link outside this instance'
    elif [[ -e $link ]]; then
        fail 'Preserving file outside this instance'
    fi
done
if [[ ! -e $exe && ! -e $unit && ! -L $bin_link && ! -L $unit_link ]]; then
    printf '%s\n' 'nodus removed. Configuration and node identity preserved.'
    exit 0
fi
[[ -f $exe && -f $unit && -L $bin_link && -L $unit_link ]] || fail 'Incomplete installation. Managed files retained for inspection.'
fragment=$(systemctl show -p FragmentPath --value nodus.service)
case "$fragment" in "$unit"|"$unit_link") ;; *) fail 'Service unit belongs to another instance' ;; esac
[[ $(systemctl show -p User --value nodus.service) == nodus ]] || fail 'Service account is not nodus'
exec_start=$(systemctl show -p ExecStart --value nodus.service)
case "$exec_start" in *"path=$exe ;"*) ;; *) fail 'Service executable belongs to another instance' ;; esac

# systemctl stop 等待进程退出；未确认停止时保留服务和程序，允许重试。
systemctl stop nodus.service
[[ $(systemctl show -p ActiveState --value nodus.service) == inactive ]] || fail 'Service shutdown unconfirmed. Installation files retained.'
systemctl disable nodus.service
# disable 可能已删除服务链接，其他对象只删除本次核验的固定路径。
for pair in "$bin_link:$exe" "$unit_link:$unit"; do
    link=${pair%%:*}; target=${pair#*:}
    if [[ -L $link && $(readlink -- "$link") == "$target" ]]; then rm -- "$link"; fi
done
rm -- "$exe" "$unit"
systemctl daemon-reload
printf 'nodus service and executable removed\nConfiguration, node identity, logs and service account retained: %s\n' "$root"
