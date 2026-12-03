#!/usr/bin/env bash
# 在线安装入口：只下载已发布二进制，服务、目录、默认配置及回滚由包内安装器负责。
set -euo pipefail
umask 0077

fail() { printf 'Nodus CLI 安装失败：%s\n' "$*" >&2; exit 1; }
usage() {
    cat <<'HELP'
用法：bash install.sh [--version VERSION] [--memory-budget SIZE] [--join-config FILE] [--qr-output SVG]
默认识别 GitHub 最新稳定版，仅显式 --version dev 或 --version 1.1.0-dev.1 时选择开发版。
自动识别 Linux x86_64 / arm64；同一脚本用于首次安装和更新。
首次安装创建 nodus.service、目录与默认配置；已有配置不再生成或覆盖。
安装或更新完成后启动服务并启用开机自启。
已有配置、身份保持。默认不限制 Core 内存预算；安装失败按包内安装器的契约回滚。
HELP
}
version=
forwarded=()
while (($#)); do
    case "$1" in
        --version)
            (($# >= 2)) || fail '--version 缺少版本号'
            [[ -n $2 && $2 != --* ]] || fail '--version 缺少版本号'
            version=${2#v}
            [[ -n $version ]] || fail '--version 缺少有效版本号'
            shift 2 ;;
        --memory-budget|--join-config|--qr-output)
            (($# >= 2)) || fail "$1 缺少参数值"
            [[ -n $2 && $2 != --* ]] || fail "$1 缺少参数值"
            forwarded+=("$1" "$2"); shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; fail "未知参数，请使用 --help 查看用法" ;;
    esac
done
semver='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+([.][0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+([.][0-9A-Za-z-]+)*)?$'
[[ -z $version || $version == dev || $version =~ $semver ]] || fail '版本号须为 X.Y.Z、X.Y.Z-dev.N 或 dev'
[[ $(uname -s) == Linux ]] || fail '仅支持 GNU/glibc Linux'
case "$(uname -m)" in
    x86_64|amd64) arch=x86_64 ;;
    aarch64|arm64) arch=arm64 ;;
    *) fail '仅支持 Linux x86_64 / arm64' ;;
esac
for tool in curl tar sha256sum mktemp awk systemctl; do
    command -v "$tool" >/dev/null || fail "缺少必要工具：$tool"
done
[[ -d /run/systemd/system ]] || fail '系统级 systemd 未运行'

installed_root=/usr/local/etc/nodus
if [[ -e "$installed_root/nodus" || -e "$installed_root/nodus.service" ]]; then
    [[ -e "$installed_root/config.yaml" || -L "$installed_root/config.yaml" ]] ||
        fail '已有安装的配置缺失，请恢复原配置后更新；不会重新初始化'
fi

workspace=$(mktemp -d "${TMPDIR:-/tmp}/nodus-install.XXXXXXXX")
cleanup() {
    local status=$?
    trap - EXIT
    rm -rf -- "$workspace" || printf '未能清理临时目录：%s\n' "$workspace" >&2
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# GitHub /releases/latest 只指向非 draft、非 prerelease 的发布；再要求稳定版本标签。
# 不扫描或回退到 dev，也不依赖目标服务器安装 Python/jq。
repository=https://github.com/teaoea/Nodus-CLI
if [[ -z $version ]]; then
    latest=$(curl --fail --head --location --silent --show-error --retry 3 --connect-timeout 10 --max-time 30 \
        --proto '=https' --proto-redir '=https' --output /dev/null --write-out '%{url_effective}' -- "$repository/releases/latest")
    [[ $latest == "$repository/releases/tag/"* ]] || fail '无法识别最新稳定版发布地址'
    tag=${latest#"$repository/releases/tag/"}
    version=${tag#v}
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail '最新发布不含有效稳定版标签，不自动选择开发版'
else
    if [[ $version == dev ]]; then tag=dev; else tag="v$version"; fi
fi
release="$repository/releases/download/$tag"
download() {
    curl --fail --location --silent --show-error --retry 3 --connect-timeout 10 --max-time 180 \
        --proto '=https' --proto-redir '=https' --output "$workspace/$1" -- "$release/$1"
}
download SHA256SUMS
if [[ $version == dev ]]; then
    # dev 是显式发布标签，包名以实际构建版本命名；只接受该架构唯一的开发版包。
    archive=$(awk -v arch="$arch" '$2 ~ ("^nodus-cli-[0-9A-Za-z.+-]+-linux-" arch "-gnu[.]tar[.]gz$") { print $2 }' "$workspace/SHA256SUMS")
    [[ $archive =~ ^nodus-cli-(dev|[0-9]+\.[0-9]+\.[0-9]+-dev([.-][0-9A-Za-z-]+)*)(\+[0-9A-Za-z.-]+)?-linux-${arch}-gnu\.tar\.gz$ ]] || fail 'dev 发布没有唯一、有效的该架构开发版包'
else
    archive="nodus-cli-${version}-linux-${arch}-gnu.tar.gz"
fi
bundle=${archive%.tar.gz}
expected=$(awk -v name="$archive" '$2 == name { print $1 }' "$workspace/SHA256SUMS")
[[ $expected =~ ^[[:xdigit:]]{64}$ ]] || fail '校验清单没有唯一、有效的对应文件记录'
printf '下载 Nodus CLI %s（Linux %s，%s）\n' "$version" "$arch" "$archive"
download "$archive"
printf '%s  %s\n' "$expected" "$archive" |
    (cd -- "$workspace" && sha256sum --check --status -) || fail '发布包 SHA-256 不匹配，未执行安装'

# 在私有临时目录解压前核对路径及成员类型，拒绝越界、链接和特殊文件。
tar -tzf "$workspace/$archive" > "$workspace/members"
while IFS= read -r member; do
    [[ $member == "$bundle" || $member == "$bundle/"* ]] || fail '发布包存在非预期目录'
    case "/$member/" in
        *'/../'*|*'/./'*) fail '发布包存在越界路径' ;;
    esac
done < "$workspace/members"
tar -tvzf "$workspace/$archive" | awk 'substr($0,1,1) != "-" && substr($0,1,1) != "d" { bad=1 } END { exit bad }' ||
    fail '发布包包含链接或特殊文件'
tar --no-same-owner --no-same-permissions -xzf "$workspace/$archive" -C "$workspace"
installer="$workspace/$bundle/tools/install.sh"
[[ -f $installer && ! -L $installer && -x "$workspace/$bundle/nodus" ]] || fail '发布包缺少可执行文件或安装器'
printf '校验通过，执行安装或更新；保留已有配置与身份。\n'
# 不改变调用者工作目录，私有配置和二维码输出的相对路径继续按调用目录解释。
bash "$installer" "${forwarded[@]}"
