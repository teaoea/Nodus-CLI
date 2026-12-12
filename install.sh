#!/usr/bin/env bash
# 在线安装入口：只下载已发布二进制，服务、目录、默认配置及回滚由包内安装器负责。
set -euo pipefail
umask 0077

fail() { printf 'Nodus CLI installation failed: %s\n' "$*" >&2; exit 1; }
usage() {
    cat <<'HELP'
Usage: bash install.sh [--version VERSION] [--memory-budget SIZE] [--join-config FILE] [--qr-output SVG]
Install or update Nodus CLI on Linux x86_64 or arm64. Defaults to the latest stable GitHub release.
Select a development build explicitly with --version dev or --version 1.1.0-dev.1.
The installer creates missing service files on first install and starts and enables nodus.service.
Existing configuration and identity are preserved. Core memory is unlimited by default.
Failed upgrades use the rollback procedure in the bundled installer.
HELP
}
version=
forwarded=()
while (($#)); do
    case "$1" in
        --version)
            (($# >= 2)) || fail 'Missing version for --version'
            [[ -n $2 && $2 != --* ]] || fail 'Missing version for --version'
            version=${2#v}
            [[ -n $version ]] || fail 'Invalid --version value'
            shift 2 ;;
        --memory-budget|--join-config|--qr-output)
            (($# >= 2)) || fail "Missing value for $1"
            [[ -n $2 && $2 != --* ]] || fail "Missing value for $1"
            forwarded+=("$1" "$2"); shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; fail "Unknown option. Run with --help for usage." ;;
    esac
done
semver='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+([.][0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+([.][0-9A-Za-z-]+)*)?$'
[[ -z $version || $version == dev || $version =~ $semver ]] || fail 'Expected X.Y.Z, X.Y.Z-dev.N or dev'
[[ $(uname -s) == Linux ]] || fail 'GNU/glibc Linux is required'
case "$(uname -m)" in
    x86_64|amd64) arch=x86_64 ;;
    aarch64|arm64) arch=arm64 ;;
    *) fail 'Only Linux x86_64 and arm64 are supported' ;;
esac
for tool in curl tar sha256sum mktemp awk systemctl; do
    command -v "$tool" >/dev/null || fail "Missing required tool: $tool"
done
[[ -d /run/systemd/system ]] || fail 'System systemd instance is not running'

installed_root=/usr/local/etc/nodus
# 已有服务由包内安装器读取实际启动参数，不能假定用户仍在使用初始路径。
if [[ -e "$installed_root/nodus" && ! -f "$installed_root/nodus.service" ]]; then
    [[ -e "$installed_root/config.yaml" || -L "$installed_root/config.yaml" ]] ||
        fail 'Missing configuration. Restore the original configuration before updating.'
fi

workspace=$(mktemp -d "${TMPDIR:-/tmp}/nodus-install.XXXXXXXX")
cleanup() {
    local status=$?
    trap - EXIT
    rm -rf -- "$workspace" || printf 'Failed to clean up temporary directory: %s\n' "$workspace" >&2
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
    [[ $latest == "$repository/releases/tag/"* ]] || fail 'Cannot identify the latest stable release URL'
    tag=${latest#"$repository/releases/tag/"}
    version=${tag#v}
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Invalid stable release tag. No development build selected.'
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
    [[ $archive =~ ^nodus-cli-(dev|[0-9]+\.[0-9]+\.[0-9]+-dev([.-][0-9A-Za-z-]+)*)(\+[0-9A-Za-z.-]+)?-linux-${arch}-gnu\.tar\.gz$ ]] || fail 'Expected exactly one valid development package for this architecture'
else
    archive="nodus-cli-${version}-linux-${arch}-gnu.tar.gz"
fi
bundle=${archive%.tar.gz}
expected=$(awk -v name="$archive" '$2 == name { print $1 }' "$workspace/SHA256SUMS")
[[ $expected =~ ^[[:xdigit:]]{64}$ ]] || fail 'Expected exactly one valid checksum entry for this package'
printf 'Downloading Nodus CLI %s (Linux %s, %s)\n' "$version" "$arch" "$archive"
download "$archive"
printf '%s  %s\n' "$expected" "$archive" |
    (cd -- "$workspace" && sha256sum --check --status -) || fail 'Package SHA-256 mismatch. Installation aborted.'

# 在私有临时目录解压前核对路径及成员类型，拒绝越界、链接和特殊文件。
tar -tzf "$workspace/$archive" > "$workspace/members"
while IFS= read -r member; do
    [[ $member == "$bundle" || $member == "$bundle/"* ]] || fail 'Unexpected package directory'
    case "/$member/" in
        *'/../'*|*'/./'*) fail 'Package path outside the expected directory' ;;
    esac
done < "$workspace/members"
tar -tvzf "$workspace/$archive" | awk 'substr($0,1,1) != "-" && substr($0,1,1) != "d" { bad=1 } END { exit bad }' ||
    fail 'Package contains links or special files'
tar --no-same-owner --no-same-permissions -xzf "$workspace/$archive" -C "$workspace"
installer="$workspace/$bundle/tools/install.sh"
[[ -f $installer && ! -L $installer && -x "$workspace/$bundle/nodus" ]] || fail 'Missing executable or installer in package'
printf 'Package verified. Installing with existing configuration and identity preserved.\n'
# 不改变调用者工作目录，私有配置和二维码输出的相对路径继续按调用目录解释。
bash "$installer" "${forwarded[@]}"
