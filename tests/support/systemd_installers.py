"""测试辅助文件：test_installation.rs 的隔离 systemd 故障夹具，不操作既有部署。
T1 使用真实脚本及临时替身运行组件；L1 使用真实 nodus IPC 和仅注入 run 失败的包装程序。
L1 仅替换脚本内实例路径/账号和等待常量（30 秒缩短为 4 秒），不改恢复判断逻辑。
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import shlex
import subprocess
import sys
import tempfile
import time

REPO = Path(__file__).resolve().parents[2]
BIN = sys.argv[2]
QUOTED_BIN = shlex.quote(BIN)
assert os.geteuid() == 0 and Path('/run/systemd/system').is_dir()

def cmd(*args, check=True, env=None):
    result = subprocess.run(args, capture_output=True, text=True, env=env, timeout=90)
    if check and result.returncode:
        raise AssertionError((args, result.returncode, result.stdout, result.stderr))
    return result

def write(path, text):
    path.write_text(text); path.chmod(0o755)

def pid(unit):
    return cmd('systemctl', 'show', '-p', 'MainPID', '--value', unit).stdout.strip()

def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def tailnet(root):
    ids = ['rvta'+str(os.getpid()), 'rvtb'+str(os.getpid()), 'rvtc'+str(os.getpid())]
    for instance in ids:
        assert not Path('/usr/local/etc/nodus-tailnets', instance).exists()
        assert cmd('id', 'nodus-ts-'+instance, check=False).returncode != 0
    client=root/'client';daemon=root/'daemon'
    write(client, '#!/bin/bash\nif [[ ${1:-} == version ]]; then echo fixture-1; else echo \'{"BackendState":"NeedsLogin"}\'; fi\n')
    write(daemon, '#!/bin/bash\nif [[ ${1:-} == --version ]]; then echo fixture-1; exit; fi\nexec sleep 300\n')
    script=str(REPO/'tools/tailnet.sh')
    def op(instance, action='install', env=None, check=True):
        args=['bash',script,action,'--instance',instance]
        if action=='install':args+=['--kind','tailscale','--tailscale-bin',str(client),'--tailscaled-bin',str(daemon)]
        return cmd(*args,env=env,check=check)
    try:
        op(ids[1]);other_unit='nodus-tailnet-'+ids[1]+'.service';other_pid=pid(other_unit)
        sentinel=Path('/usr/local/etc/nodus-tailnets',ids[1],'state','identity-fixture')
        sentinel.write_bytes(b'preserve-other-instance')
        def unchanged():
            assert pid(other_unit)==other_pid and sentinel.read_bytes()==b'preserve-other-instance'
            assert cmd('systemctl','is-active',other_unit).stdout.strip()=='active'
        fault=root/'fault';fault.mkdir()
        write(fault/'useradd','#!/bin/bash\nexit 73\n')
        environment=dict(os.environ,PATH=str(fault)+':/usr/sbin:/usr/bin:/sbin:/bin')
        failed=op(ids[0],env=environment,check=False);assert failed.returncode!=0
        base=Path('/usr/local/etc/nodus-tailnets',ids[0]);assert (base/'owner').exists() and not (base/'settings.json').exists()
        unchanged();op(ids[0]);unchanged()
        print('owner_then_useradd_failure_can_retry=PASS',flush=True)
        (fault/'useradd').unlink()
        write(fault/'install', '#!/bin/bash\ncase "${@: -1}" in */.install.*/tailscale) exit 74;; esac\nexec /usr/bin/install "$@"\n')
        failed=op(ids[2],env=environment,check=False);assert failed.returncode!=0
        base=Path('/usr/local/etc/nodus-tailnets',ids[2]);assert (base/'owner').exists() and not (base/'settings.json').exists()
        protected=base/'state'/'identity-fixture';protected.write_bytes(b'do-not-adopt-or-delete')
        assert op(ids[2],check=False).returncode!=0
        assert protected.read_bytes()==b'do-not-adopt-or-delete';protected.unlink()
        op(ids[2]);unchanged()
        print('staging_copy_failure_can_retry_and_unknown_identity_is_preserved=PASS',flush=True)
    finally:
        for instance in ids:
            unit='nodus-tailnet-'+instance+'.service'
            cmd('systemctl','stop',unit,check=False);cmd('systemctl','disable',unit,check=False)
            Path('/etc/systemd/system',unit).unlink(missing_ok=True)
            shutil.rmtree(Path('/usr/local/etc/nodus-tailnets',instance),ignore_errors=True)
            cmd('userdel','nodus-ts-'+instance,check=False)
        cmd('systemctl','daemon-reload')

def rollback(root):
    instance='nrv'+str(os.getpid());unit=instance+'.service';user=instance
    link=Path('/etc/systemd/system',unit)
    assert not link.exists() and not link.is_symlink()
    assert cmd('id',user,check=False).returncode!=0
    base=root/'deployment';bin_link=root/'bin'/'nodus'
    script=root/'install.sh'
    text=(REPO/'tools/install.sh').read_text()
    text=text.replace('root=/usr/local/etc/nodus','root='+str(base)).replace('nodus.service',unit)
    text=text.replace('bin_link=/usr/local/bin/nodus','bin_link='+str(bin_link))
    text=text.replace('install -d -m 0755 -- /usr/local/bin','install -d -m 0755 -- '+str(bin_link.parent))
    text=text.replace('service_user=nodus','service_user='+user).replace('User=nodus','User='+user)
    text=text.replace('SECONDS+30','SECONDS+4')
    write(script,text)
    core_name='nodus-core-linux-'+('arm64' if os.uname().machine=='aarch64' else 'x86_64')+'-gnu'
    resources=root/'core'/'1.0.0'
    resources.mkdir(parents=True)
    for name in [core_name,'LICENSE','manifest.json']:
        shutil.copy2(REPO/'core'/'1.0.0'/name,resources/name)
    for directory in [root/'core',resources]:directory.chmod(0o755)
    for name in ['LICENSE','manifest.json']:(resources/name).chmod(0o644)
    (resources/core_name).chmod(0o755)
    marker=base/'state'/'fail-old'
    old=root/'old';candidate=root/'candidate';bad=root/'bad';healthy=root/'healthy'
    write(old,'#!/bin/bash\nfor arg in "$@"; do if [[ $arg == run && -e '+str(marker)+' ]]; then sleep 0.2; exit 18; fi; done\nexec '+QUOTED_BIN+' "$@"\n')
    write(candidate,'#!/bin/bash\nfor arg in "$@"; do if [[ $arg == run ]]; then exit 19; fi; done\nexec '+QUOTED_BIN+' "$@"\n')
    write(bad,'#!/bin/bash\nfor arg in "$@"; do if [[ $arg == run ]]; then touch '+str(marker)+'; exit 19; fi; done\nexec '+QUOTED_BIN+' "$@"\n')
    write(healthy,'#!/bin/bash\n# 可正常启动的升级候选；旧实现会用它启动无节点宿主并误报成功。\nexec '+QUOTED_BIN+' "$@"\n')
    def install(binary):return cmd('bash',str(script),'--binary',str(binary),check=False)
    def cli(*args):return cmd('runuser','-u',user,'--','env','XDG_CONFIG_HOME='+str(base/'state'),'NODUS_CORE_BINARY='+str(base/'core'/'1.0.0'/core_name),BIN,'--json','--socket',str(base/'run/nodus.sock'),*args)
    try:
        first=install(old);assert first.returncode==0,(first.stdout,first.stderr)
        assert json.loads(cli('status').stdout)['data']['nodes']==[]
        print('fresh_install_without_node_profile_remains_allowed=PASS',flush=True)
        installed_unit=base/unit
        original=base/'config.yaml'
        configuration=base/'custom profile.yaml'
        original.rename(configuration)
        customized=installed_unit.read_text().replace('--config '+str(original),'"--config='+str(configuration)+'"')
        installed_unit.write_text(customized)
        cmd('systemctl','daemon-reload')
        assert json.loads(cli('config','path','--service',unit).stdout)['data']['path']==str(configuration)
        identity=base/'state'/'nodus'/'mesh-bindings.json'
        def mesh(*args):return json.loads(cli('--config',str(configuration),'mesh',*args).stdout)['data']
        initialized=mesh('init','--name','review','--bind','127.0.0.1')
        assert initialized['profile']==str(configuration)
        assert not mesh('autostart')['autostart']
        assert mesh('autostart','--enabled','true')['autostart']
        mesh('start','--name','review')
        before=identity.read_bytes()
        original_pid=pid(unit)
        installed_unit=base/unit
        assert '--mesh-bootstrap' not in installed_unit.read_text()
        assert list(base.rglob('*.yaml'))==[configuration]
        print('single_yaml_with_private_device_table=PASS',flush=True)
        broken=json.loads(before)
        broken[str(configuration)]['expected_public_key']='mismatch'
        identity.write_text(json.dumps(broken))
        refused=install(healthy)
        assert refused.returncode!=0 and 'Device autostart verification failed' in refused.stderr,refused.stderr
        assert pid(unit)==original_pid and 'Restoring previous deployment' not in refused.stderr
        assert json.loads(cli('status').stdout)['data']['nodes'][0]['static_nodus']['local_node_public_key']==initialized['public_key']
        identity.write_bytes(before)
        print('invalid_device_record_preserves_active_node_before_stop=PASS',flush=True)
        # 写入用户注释，成功升级和失败回滚均不得用默认模板重新生成此配置。
        configuration.write_text('# user configuration sentinel\n'+configuration.read_text())
        config=sha(configuration)
        second=install(old);assert second.returncode==0,(second.stdout,second.stderr)
        assert sha(configuration)==config and identity.read_bytes()==before
        assert installed_unit.read_text()==customized and not original.exists()
        assert json.loads(cli('config','current').stdout)['data']['path']==str(configuration)
        print('custom_service_path_preserved_across_upgrade=PASS',flush=True)
        nodes=json.loads(cli('status').stdout)['data']['nodes']
        assert len(nodes)==1 and nodes[0]['static_nodus']['local_node_public_key']==initialized['public_key']
        assert nodes[0]['static_nodus']['running'] is True
        assert '--mesh-bootstrap' not in installed_unit.read_text()
        print('device_table_autostart_restores_expected_node=PASS',flush=True)
        print('successful_update_preserves_existing_configuration_and_identity=PASS',flush=True)
        dropin=link.parent/(unit+'.d')
        override=dropin/'90-budget.conf'
        line=next(s for s in customized.splitlines() if s.startswith('ExecStart='))
        replacement='[Service]\nExecStart=\n'+line+'\n'
        dropin.mkdir()
        try:
            override.write_text(replacement)
            cmd('systemctl','daemon-reload')
            active=pid(unit)
            refused=cmd('bash',str(script),'--binary',str(healthy),'--memory-budget','128MiB',check=False)
            assert refused.returncode!=0 and 'ExecStart is overridden' in refused.stderr,refused.stderr
            assert pid(unit)==active and 'Restoring previous deployment' not in refused.stderr
            assert installed_unit.read_text()==customized and override.read_text()==replacement
            assert sha(configuration)==config and identity.read_bytes()==before
            assert json.loads(cli('status').stdout)['data']['root_memory_budget_bytes'] is None
            print('dropin_budget_refused_before_stop=PASS',flush=True)
        finally:
            override.unlink(missing_ok=True)
            dropin.rmdir()
            cmd('systemctl','daemon-reload')
        cmd('bash',str(script),'--binary',str(old),'--memory-budget','128MiB')
        assert json.loads(cli('status').stdout)['data']['root_memory_budget_bytes']==134217728
        assert json.loads(cli('config','current').stdout)['data']['path']==str(configuration)
        assert sha(configuration)==config and identity.read_bytes()==before
        print('custom_config_with_running_budget=PASS',flush=True)
        saved_configuration=base/'config.saved'
        configuration.rename(saved_configuration)
        try:
            missing=install(old)
            assert missing.returncode!=0 and 'Missing configuration' in missing.stderr
            assert not configuration.exists()
        finally:
            saved_configuration.rename(configuration)
        assert sha(configuration)==config and identity.read_bytes()==before
        cli('status')
        print('missing_configuration_is_not_reinitialized_during_update=PASS',flush=True)
        installed_core=base/'core'/'1.0.0'/core_name
        original_core=sha(installed_core)
        # 候选 Core 改为等价执行包装，以不同哈希验证失败升级确实恢复了上一版 Core。
        engine=root/'core-engine';shutil.copy2(resources/core_name,engine);engine.chmod(0o755)
        write(resources/core_name,'#!/bin/bash\nexec '+str(engine)+' "$@"\n')
        manifest=json.loads((resources/'manifest.json').read_text())
        manifest['files'][core_name]['sha256']=sha(resources/core_name)
        (resources/'manifest.json').write_text(json.dumps(manifest))
        assert sha(resources/core_name)!=original_core
        failed=install(candidate);assert failed.returncode!=0
        assert 'Previous deployment restored' in failed.stderr and 'Rollback unconfirmed' not in failed.stderr
        cli('status');assert identity.read_bytes()==before and sha(configuration)==config
        assert sha(installed_core)==original_core
        assert not [p for p in base.glob('.install.*') if p.is_dir()]
        print('healthy_old_instance_requires_and_passes_real_ipc_before_cleanup=PASS',flush=True)
        cmd('systemctl','stop',unit)
        assert json.loads(cli('config','path','--service',unit).stdout)['data']['path']==str(configuration)
        failed=install(candidate);assert failed.returncode!=0
        assert 'Previous deployment restored' in failed.stderr
        assert cmd('systemctl','is-active',unit,check=False).stdout.strip()=='inactive'
        assert cmd('systemctl','is-enabled',unit).stdout.strip()=='enabled'
        assert identity.read_bytes()==before and sha(installed_core)==original_core
        print('inactive_old_instance_is_not_started_for_rollback_check=PASS',flush=True)
        cmd('systemctl','start',unit)
        end=time.monotonic()+10
        while time.monotonic()<end:
            result=cmd('runuser','-u',user,'--','env','NODUS_CORE_BINARY='+str(base/'core'/'1.0.0'/core_name),BIN,'--json','--socket',str(base/'run/nodus.sock'),'status',check=False)
            if result.returncode==0:break
            time.sleep(.1)
        assert result.returncode==0
        failed=install(bad);assert failed.returncode!=0
        assert 'Rollback unconfirmed' in failed.stderr and 'Previous deployment restored' not in failed.stderr
        recovery=[p for p in base.glob('.install.*') if p.is_dir()];assert len(recovery)==1
        assert (recovery[0]/'previous-nodus').exists() and (recovery[0]/('previous-'+unit)).exists()
        assert sha(recovery[0]/'previous-nodus')==sha(old)
        assert identity.read_bytes()==before and sha(configuration)==config
        unreachable=cmd('runuser','-u',user,'--','env','NODUS_CORE_BINARY='+str(base/'core'/'1.0.0'/core_name),BIN,'--json','--timeout','1s','--socket',str(base/'run/nodus.sock'),'status',check=False)
        assert unreachable.returncode!=0
        print('old_exec_then_initialization_failure_keeps_recovery_and_never_reports_success=PASS',flush=True)
    finally:
        cmd('systemctl','stop',unit,check=False);cmd('systemctl','disable',unit,check=False)
        link.unlink(missing_ok=True);cmd('systemctl','daemon-reload')
        cmd('systemctl','reset-failed',unit,check=False)
        cmd('userdel',user,check=False)

with tempfile.TemporaryDirectory(prefix='nodus-systemd-review-') as directory:
    root=Path(directory);root.chmod(0o755)
    {'tailnet':tailnet,'rollback':rollback}[sys.argv[1]](root)
