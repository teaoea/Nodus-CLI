#!/usr/bin/env bash
# 卸载本实例受管程序与服务，保留节点身份、配置、日志和账号。
set -euo pipefail
umask 0077
fail() { printf 'nodus 卸载失败：%s\n' "$*" >&2; exit 1; }
case "${1:-}" in
    -h|--help) printf '%s\n' '用法：tools/uninstall.sh（保留配置、节点身份、日志与服务账号）'; exit 0 ;;
    '') ;;
    *) fail '不接受额外参数' ;;
esac
(($# == 0)) || fail '不接受额外参数'
[[ $(uname -s) == Linux ]] || fail '卸载脚本仅支持 Linux'
script="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)/uninstall.sh"
if ((EUID != 0)); then exec sudo -- "$script"; fi
root=/usr/local/etc/nodus
exe="$root/nodus"
unit="$root/nodus.service"
bin_link=/usr/local/bin/nodus
unit_link=/etc/systemd/system/nodus.service

[[ ! -L $root ]] || fail '安装目录不能是软链接'
if [[ ! -e $root ]]; then
    for path in "$bin_link" "$unit_link"; do
        [[ ! -e $path && ! -L $path ]] || fail '安装目录缺失，保留归属无法确认的链接'
    done
    printf '%s\n' 'nodus 尚未安装'
    exit 0
fi
[[ -d $root && $(stat -c '%u:%a' -- "$root") == 0:755 ]] || fail '无法确认安装目录归属或权限'
lock="$root/.install.lock"
[[ ! -L $lock ]] || fail '安装锁不能是软链接'
if [[ -e $lock ]]; then
    [[ -f $lock && $(stat -c '%u:%h' -- "$lock") == 0:1 ]] || fail '无法确认安装锁归属'
fi
exec 9>"$lock"
flock -n 9 || fail '另一个安装或卸载进程正在运行'
for path in "$exe" "$unit"; do
    [[ ! -L $path ]] || fail '受管程序或服务文件不能是软链接'
    if [[ -e $path ]]; then
        [[ -f $path && $(stat -c '%u:%h' -- "$path") == 0:1 ]] || fail '无法确认程序或服务文件归属'
    fi
done
for pair in "$bin_link:$exe" "$unit_link:$unit"; do
    link=${pair%%:*}; target=${pair#*:}
    if [[ -L $link ]]; then
        [[ $(readlink -- "$link") == "$target" ]] || fail '保留不属于本实例的链接'
    elif [[ -e $link ]]; then
        fail '保留不属于本实例的文件'
    fi
done
if [[ ! -e $exe && ! -e $unit && ! -L $bin_link && ! -L $unit_link ]]; then
    printf '%s\n' 'nodus 已卸载，配置与节点身份仍保留'
    exit 0
fi
[[ -f $exe && -f $unit && -L $bin_link && -L $unit_link ]] || fail '既有安装不完整，保留受管对象以便人工核对'
fragment=$(systemctl show -p FragmentPath --value nodus.service)
case "$fragment" in "$unit"|"$unit_link") ;; *) fail '当前服务不是本实例的服务单元' ;; esac
[[ $(systemctl show -p User --value nodus.service) == nodus ]] || fail '当前服务账号不是 nodus'
exec_start=$(systemctl show -p ExecStart --value nodus.service)
case "$exec_start" in *"path=$exe ;"*) ;; *) fail '当前服务执行路径不属于本实例' ;; esac

# systemctl stop 等待进程退出；未确认停止时保留服务和程序，允许重试。
systemctl stop nodus.service
[[ $(systemctl show -p ActiveState --value nodus.service) == inactive ]] || fail '服务停止结果未确认，保留安装文件'
systemctl disable nodus.service
# disable 可能已删除服务链接，其他对象只删除本次核验的固定路径。
for pair in "$bin_link:$exe" "$unit_link:$unit"; do
    link=${pair%%:*}; target=${pair#*:}
    if [[ -L $link && $(readlink -- "$link") == "$target" ]]; then rm -- "$link"; fi
done
rm -- "$exe" "$unit"
systemctl daemon-reload
printf 'nodus 服务与程序已卸载\n已保留配置、节点身份、日志和服务账号：%s\n' "$root"
