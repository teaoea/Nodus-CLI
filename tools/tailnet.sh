#!/usr/bin/env bash
# 官方 tailscaled 的独立 userspace 实例。只操作带本工具归属标记的部署，不改系统路由/DNS或既有 tailscaled。
set -euo pipefail
umask 0077
deny() { printf 'tailnet: %s\n' "$*" >&2; exit 77; }
runtime_fail() { printf 'tailnet: %s\n' "$*" >&2; exit 1; }
fail() { printf 'tailnet: %s\n' "$*" >&2; exit 64; }
(($#)) || fail '需要 install/status/up/down/start/stop/uninstall'
action=$1; shift
instance= kind= login= daemon= client= port=0 port_set=false auth_file=
while (($#)); do
    (($# >= 2)) || fail '选项缺少值'
    case "$1" in
        --instance) instance=$2;; --kind) kind=$2;; --login-server) login=$2;;
        --tailscaled-bin) daemon=$2;; --tailscale-bin) client=$2;; --port) port=$2; port_set=true;;
        --auth-key-file) auth_file=$2;; *) fail '未知选项';;
    esac
    shift 2
done
[[ $instance =~ ^[a-z][a-z0-9-]{0,15}$ ]] || fail '实例名须为 1–16 位小写字母、数字或连字符，并以字母开头'
((EUID == 0)) || { printf '需要 root\n' >&2; exit 77; }
[[ $(uname -s) == Linux && -d /run/systemd/system ]] || fail '需要 Linux systemd'
root=/usr/local/etc/nodus-tailnets
[[ ! -L $root ]] || fail '部署根目录不能为符号链接'
if [[ -e $root ]]; then [[ -d $root && $(stat -c '%u:%a' "$root") == 0:755 ]] || fail '部署根目录归属冲突'; fi
install -d -m 755 -o root -g root "$root"
[[ ! -L $root/.lock ]] || fail '锁文件归属冲突'
exec 9>"$root/.lock"; flock -n 9 || fail '另一个 tailnet 部署操作正在执行'
dir=$root/$instance
user=nodus-ts-$instance
unit=nodus-tailnet-$instance.service
unit_path=/etc/systemd/system/$unit
[[ ! -L $dir && ! -L $unit_path ]] || fail '实例路径不能为符号链接'
check_owned() {
    [[ -d $dir && $(stat -c '%u:%a' "$dir") == 0:755 && -f $dir/owner && ! -L $dir/owner ]] || deny '不是本工具管理的实例'
    [[ $(cat "$dir/owner") == "nodus-tailnet-v1:$instance" ]] || deny '实例归属不符'
    [[ -f $unit_path && $(stat -c '%u:%h' "$unit_path") == 0:1 ]] || deny '服务归属不符'
    [[ $(systemctl show -p User --value "$unit") == "$user" ]] || deny '服务账号不符'
    [[ $(systemctl show -p FragmentPath --value "$unit") == "$unit_path" ]] || deny '服务路径不符'
    for file in tailscale tailscaled settings.json; do [[ -f $dir/$file && ! -L $dir/$file && $(stat -c '%u:%h' "$dir/$file") == 0:1 ]] || deny '受管文件归属不符'; done
    exec_start=$(systemctl show -p ExecStart --value "$unit")
    [[ $exec_start == *"path=$dir/tailscaled ;"* ]] || deny '服务程序不符'
}
cli() { runuser -u "$user" -- "$dir/tailscale" --socket="$dir/run/tailscaled.sock" "$@"; }
health() { timeout 2s runuser -u "$user" -- "$dir/tailscale" --socket="$dir/run/tailscaled.sock" status --json >/dev/null 2>&1; }
status() {
    local state active enabled
    state=$(mktemp "$dir/.status.XXXXXXXX")
    active=$(systemctl is-active "$unit" || :)
    enabled=$(systemctl is-enabled "$unit" || :)
    timeout 5s runuser -u "$user" -- "$dir/tailscale" --socket="$dir/run/tailscaled.sock" status --json >"$state" 2>/dev/null || :
    python3 - "$instance" "$dir/settings.json" "$state" "$active" "$enabled" <<'PY'
import json,sys
try:
    with open(sys.argv[3]) as f: data=json.load(f)
except (ValueError,OSError): data={}
with open(sys.argv[2]) as f: config=json.load(f)
print(json.dumps(dict(instance=sys.argv[1],kind=config['kind'],mode='userspace-networking',service_state=sys.argv[4],enabled=sys.argv[5]=='enabled',backend_state=data.get('BackendState'),node_ready=data.get('BackendState')=='Running',login_server=config.get('login_server'),requires_login_server=config['kind']=='headscale' and not config.get('login_server'),socket=config['socket'])))
PY
    rm -- "$state"
}
case $action in
install)
    [[ $kind == tailscale || $kind == headscale ]] || fail '需要 --kind tailscale 或 headscale'
    [[ $port =~ ^[0-9]+$ && ${#port} -le 5 ]] && ((10#$port <= 65535)) || fail 'UDP 端口须为 0–65535，0 为自动选择'
    python3 - "$login" "$kind" <<'PY'
import sys,urllib.parse
s=sys.argv[1]
if s:
 u=urllib.parse.urlsplit(s)
 if sys.argv[2]!='headscale' or u.scheme!='https' or not u.hostname or u.username or u.password or u.query or u.fragment: raise SystemExit('Headscale 需要不含凭据的 HTTPS 地址')
PY
    [[ -n $daemon ]] || daemon=$(command -v tailscaled || :)
    [[ -n $client ]] || client=$(command -v tailscale || :)
    [[ -x $daemon && -x $client && -f $daemon && -f $client ]] || fail '请安装官方 Tailscale 或显式提供两个同版本二进制'
    daemon_version=$("$daemon" --version); client_version=$("$client" version)
    [[ ${daemon_version%%$'\n'*} == "${client_version%%$'\n'*}" ]] || fail '两个官方二进制版本不一致'
    had=false; active=false; enabled=false
    if [[ -e $dir || -e $unit_path ]]; then
        if [[ -e $unit_path ]]; then
            check_owned; had=true
            systemctl is-active --quiet "$unit" && active=true
            systemctl is-enabled --quiet "$unit" && enabled=true
        else
            [[ -d $dir && $(stat -c '%u:%a' "$dir") == 0:755 && -f $dir/owner && ! -L $dir/owner && $(stat -c '%u:%a:%h' "$dir/owner") == 0:600:1 && $(cat "$dir/owner") == "nodus-tailnet-v1:$instance" && ! -e $dir/tailscale && ! -e $dir/tailscaled ]] || fail '保留的实例归属无法确认'
            if [[ ! -e $dir/settings.json && ! -L $dir/settings.json ]]; then
                # 首次发布前可能只留下 owner 和空私有目录；只恢复这个无身份数据的受管状态。
                unexpected=$(find "$dir" -mindepth 1 -maxdepth 1 ! -name owner ! -name state ! -name run -print -quit) || fail '无法核对未发布实例'
                [[ -z $unexpected ]] || fail '未发布实例含未知文件，保留现场'
                for folder in state run; do
                    [[ ! -L $dir/$folder ]] || fail '未发布实例的私有目录不能为链接'
                    if [[ -e $dir/$folder ]]; then
                        [[ -d $dir/$folder ]] || fail '未发布实例目录冲突'
                        contents=$(find "$dir/$folder" -mindepth 1 -print -quit) || fail '无法核对未发布实例数据'
                        [[ -z $contents ]] || fail '未发布实例含身份或运行数据，保留现场'
                    fi
                done
                if id "$user" >/dev/null 2>&1; then
                    account=$(getent passwd "$user")
                    [[ $(cut -d: -f6 <<< "$account") == "$dir/state" && $(cut -d: -f7 <<< "$account") == /usr/sbin/nologin ]] || fail '未发布实例的账号归属不符'
                fi
            else
                [[ -f $dir/settings.json && ! -L $dir/settings.json && $(stat -c '%u:%h' "$dir/settings.json") == 0:1 ]] || fail '保留配置归属不符'
            fi
        fi
        if [[ -f $dir/settings.json ]]; then
            if ! "$port_set"; then port=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1])).get("udp_port",0))' "$dir/settings.json"); fi
            old_kind=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["kind"])' "$dir/settings.json")
            [[ $old_kind == "$kind" ]] || fail '不能把已有实例换成另一组网类型'
            old_login=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1])).get("login_server") or "")' "$dir/settings.json")
            [[ -z $old_login || -z $login || $login == "$old_login" ]] || fail '已有实例不能静默切换控制服务器'
            [[ -n $login ]] || login=$old_login
        fi
    else
        if id "$user" >/dev/null 2>&1; then fail '服务账号已存在但不属于该实例'; fi
        install -d -m 755 -o root -g root "$dir"
        printf 'nodus-tailnet-v1:%s\n' "$instance" > "$dir/owner"
    fi
    if ! id "$user" >/dev/null 2>&1; then useradd --system --user-group --home-dir "$dir/state" --no-create-home --shell /usr/sbin/nologin "$user"; fi
    [[ $(id -u "$user") != 0 ]] || fail '服务账号不能为 root'
    for folder in state run; do
        [[ ! -L $dir/$folder ]] || fail '私有目录不能为链接'
        if [[ -e $dir/$folder ]]; then
            [[ -d $dir/$folder && $(stat -c '%u:%a' "$dir/$folder") == "$(id -u "$user"):700" ]] || fail '私有目录归属冲突'
        fi
        install -d -m 700 -o "$user" -g "$user" "$dir/$folder"
    done
    stage=$(mktemp -d "$dir/.install.XXXXXXXX")
    if "$had"; then
        cp -p "$dir/tailscale" "$stage/old-client"; cp -p "$dir/tailscaled" "$stage/old-daemon"
        cp -p "$dir/settings.json" "$stage/old-settings"; cp -p "$unit_path" "$stage/old-unit"
    fi
    published=false
    finish() {
        rc=$?; trap - EXIT
        if ((rc != 0)) && "$published"; then
            systemctl stop "$unit" || :
            if "$had"; then
                mv -fT "$stage/old-client" "$dir/tailscale"; mv -fT "$stage/old-daemon" "$dir/tailscaled"
                mv -fT "$stage/old-settings" "$dir/settings.json"; mv -fT "$stage/old-unit" "$unit_path"
                systemctl daemon-reload
                if "$enabled"; then systemctl enable "$unit"; else systemctl disable "$unit"; fi
                systemctl reset-failed "$unit" >/dev/null 2>&1 || :
                if "$active"; then
                    systemctl start "$unit"
                    restored=false
                    restore_deadline=$((SECONDS+30))
                    while ((SECONDS < restore_deadline)); do
                        if systemctl is-active --quiet "$unit" && health; then restored=true; break; fi
                        sleep 1
                    done
                    if ! "$restored"; then printf '回滚未确认，保留恢复目录：%s\n' "$stage" >&2; exit "$rc"; fi
                fi
            else
                systemctl disable "$unit" || :; rm -f -- "$unit_path" "$dir/tailscale" "$dir/tailscaled"
                systemctl daemon-reload
            fi
        fi
        rm -rf -- "$stage"; exit "$rc"
    }
    trap finish EXIT
    install -m 755 "$client" "$stage/tailscale"; install -m 755 "$daemon" "$stage/tailscaled"
    python3 - "$kind" "$login" "$dir/run/tailscaled.sock" "$port" > "$stage/settings.json" <<'PY'
import json,sys
print(json.dumps(dict(kind=sys.argv[1],login_server=sys.argv[2] or None,socket=sys.argv[3],udp_port=int(sys.argv[4]))))
PY
    cat > "$stage/unit" <<UNIT
[Unit]
Description=Nodus managed $kind node ($instance)
After=network-online.target
Wants=network-online.target
[Service]
User=$user
Group=$user
WorkingDirectory=$dir/state
Environment=HOME=$dir/state
ExecStart=$dir/tailscaled --state=$dir/state/tailscaled.state --statedir=$dir/state --socket=$dir/run/tailscaled.sock --tun=userspace-networking --port=$port
UMask=0077
NoNewPrivileges=true
Restart=on-failure
[Install]
WantedBy=multi-user.target
UNIT
    chmod 644 "$stage/unit"
    published=true
    if "$had"; then systemctl stop "$unit"; fi
    mv -fT "$stage/tailscale" "$dir/tailscale"; mv -fT "$stage/tailscaled" "$dir/tailscaled"
    mv -fT "$stage/settings.json" "$dir/settings.json"; mv -fT "$stage/unit" "$unit_path"
    systemctl daemon-reload
    systemctl reset-failed "$unit" >/dev/null 2>&1 || :
    systemctl enable --now "$unit" >/dev/null
    readiness_deadline=$((SECONDS+30))
    while ((SECONDS < readiness_deadline)); do
        if systemctl is-active --quiet "$unit" && health && systemctl is-enabled --quiet "$unit"; then status; exit 0; fi
        sleep 1
    done
    runtime_fail '服务未通过本地控制检查，开始恢复之前的部署状态'
    ;;
status) check_owned; status;;
start|stop) check_owned; systemctl "$action" "$unit"; status;;
down) check_owned; cli down >/dev/null; status;;
up)
    check_owned
    [[ -z $kind && -z $login && -z $daemon && -z $client ]] || fail 'up 不接受安装参数'
    kind=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["kind"])' "$dir/settings.json")
    login=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1])).get("login_server") or "")' "$dir/settings.json")
    [[ $kind != headscale || -n $login ]] || fail 'Headscale 尚未配置控制服务器；安装时显式提供 --login-server'
    args=(up --json --timeout=10s --hostname="$instance" --accept-dns=false --accept-routes=false)
    [[ -z $login ]] || args+=(--login-server="$login")
    if [[ -n $auth_file ]]; then
        [[ -f $auth_file && ! -L $auth_file && $(stat -c '%u:%a:%h' "$auth_file") == 0:600:1 ]] || fail 'Auth Key 文件须由 root 所有且为 0600 普通文件'
        key_stage=$(mktemp "$dir/state/.auth.XXXXXXXX")
        install -m 600 -o "$user" -g "$user" "$auth_file" "$key_stage"
        trap 'rm -f -- "$key_stage"' EXIT
        args+=(--auth-key="file:$key_stage")
    fi
    reply=$(mktemp "$dir/.up.XXXXXXXX")
    errors=$(mktemp "$dir/.up-error.XXXXXXXX")
    rc=0; cli "${args[@]}" > "$reply" 2> "$errors" || rc=$?
    # 登录 URL 仅在用户显式 up 时交付，其他诊断不含 AuthURL 或凭据。
    python3 - "$reply" "$rc" "$errors" <<'PY'
import json,sys
text=open(sys.argv[1]).read()
records=[]; decoder=json.JSONDecoder()
while text.strip():
 text=text.lstrip()
 try: record,n=decoder.raw_decode(text)
 except ValueError: break
 records.append(record);text=text[n:]
urls=[r.get('AuthURL') for r in records if isinstance(r,dict) and r.get('AuthURL')]
if int(sys.argv[2]) and not urls: raise SystemExit('tailscale up 失败，私有原因文件：'+sys.argv[3])
print(json.dumps(dict(state='needs_login' if urls else 'submitted',auth_url=urls[-1] if urls else None)))
PY
    rm -- "$reply"; if ((rc==0)); then rm -- "$errors"; fi
    ;;
uninstall)
    check_owned
    systemctl stop "$unit"; [[ $(systemctl show -p ActiveState --value "$unit") == inactive ]] || runtime_fail '停止结果未确认'
    systemctl disable "$unit" >/dev/null; rm -- "$unit_path" "$dir/tailscale" "$dir/tailscaled"
    systemctl daemon-reload
    printf '{"instance":"%s","uninstalled":true,"identity_preserved":true}\n' "$instance"
    ;;
*) fail '未知 tailnet 操作';;
esac
