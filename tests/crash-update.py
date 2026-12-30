#!/usr/bin/env python3
"""Run after cargo build --locked on Linux. Requires strace with injection."""
import json
import os
import re
import shlex
import shutil
import signal
import socketserver
import sqlite3
import subprocess
import tempfile
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

CLI = Path("target/debug/reposuite").resolve()
UNITS = ["reposuite-gateway", "reposuite-relay"]
HOOK = "reposuite-recover.service"
SHIM = """#!/bin/sh
set -eu
cd "$HOME/systemd/user/default.target.wants"
shift
verb=$1
shift
if [ "${PAUSE_AT:-}" = "$verb" ]; then
  touch "$HOME/request"
  for i in $(seq 1 500); do test -f "$HOME/ack" && break; sleep .02; done
  test -f "$HOME/ack" || exit 1
fi
case "$verb" in
  is-enabled) test -L "$1.service";;
  is-active) if test -e "$HOME/live-$1"; then echo active; else echo inactive; fi;;
  disable) rm -f "$2" "$HOME/live-${2%.service}";;
  stop) rm -f "$HOME/live-${1%.service}";;
  enable) for u in "$@"; do ln -sf "../$u.service" "$u.service"; done;;
  restart) for u in "$@"; do touch "$HOME/live-$u"; done;;
esac
if [ "$verb" = restart ] && [ "$1" = reposuited ] && [ -e "$HOME/reposuite/.update-pending" ]; then
  touch "$HOME/early"
fi
if [ "$verb" = daemon-reload ] && [ -e "$HOME/reposuite/.update-pending" ]; then
  if [ "${KILL_AT:-}" = reload ]; then kill -9 "$PPID"; fi
fi
if [ "${KILL_AT:-}" = "$verb $*" ]; then kill -9 "$PPID"; fi
"""


class Health(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = b'{"daemon":{"activeSessions":0}}'
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def db_ok(path, new):
    assert path.is_file(), path
    with sqlite3.connect(path) as db:
        assert db.execute("select v from sentinel").fetchone() == (42,)
        assert bool(db.execute("select name from sqlite_master where name='fixture'").fetchone()) == new


def boot_services(root, wants, names, env):
    (root / "gateway.sock").unlink()
    shutil.rmtree(root / "relay/config")
    with serving(root, wants, names, env):
        pass


@contextmanager
def serving(root, wants, names, env):
    # Run the actual enabled ExecStarts and require both APIs.
    env = dict(env, REPOSUITE_TEST_BOOT=str(root))
    children = []
    try:
        for name in names:
            unit = (wants / (name + ".service")).read_text()
            args = shlex.split(re.search(r"ExecStart=(.*)", unit)[1])
            worker_env = env.copy()
            if name == UNITS[0]:
                worker_env["REPOSUITE_GATEWAY_STATE"] = str(root / "gateway")
            children.append(subprocess.Popen(args, env=worker_env))
        for _ in range(80):
            assert all(child.poll() is None for child in children)
            if (root / "gateway.sock").exists() and (root / "relay/config/relay.json").exists():
                status = subprocess.check_output([CLI, "status"], env=env, timeout=5)
                if status.count(b" reachable") == 2:
                    yield
                    return
            time.sleep(.05)
        raise AssertionError("boot health failed")
    finally:
        for child in children:
            child.terminate()
            child.wait(timeout=10)


def rows(path):
    assert path.is_file()
    with sqlite3.connect(path) as db:
        return [r[0] for r in db.execute("SELECT v FROM sentinel ORDER BY rowid")]


def wait_for(proc, predicate):
    for _ in range(1000):
        if predicate():
            return
        assert proc.poll() is None, proc.returncode
        time.sleep(.01)
    raise AssertionError("installer did not reach race window")


def require_busy(original):
    with sqlite3.connect(original, timeout=0) as db:
        try:
            db.execute("INSERT INTO sentinel VALUES (99)")
        except sqlite3.OperationalError as error:
            assert str(error) == "database is locked", error
        else:
            raise AssertionError("old store accepted a writer during publication")


def race_start(cmd, env, root, wants, old, race):
    # Run the enabled command exactly as a racing systemd start would.
    home = root.parent
    current = root / "current"
    original = old / "store/host.sqlite3"
    selected = current / "store/host.sqlite3"
    request, ack = home / "request", home / "ack"
    if race == "before":
        env["PAUSE_AT"] = "stop"
    elif race in ("retire", "late"):
        env["PAUSE_AT"] = "restart"
    with subprocess.Popen([*cmd, CLI, "setup", "--quiet"], env=env) as proc:
        if race in ("before", "late"):
            # A commit after the copy, just before the fence or after
            # publication during public startup, must prevent deletion.
            wait_for(proc, request.exists)
            assert (current.resolve() == old) == (race == "before")
            with sqlite3.connect(original) as db:
                db.execute("INSERT INTO sentinel VALUES (99)")
            db.close()
            ack.touch()
            assert proc.wait(timeout=10) == (1 if race == "before" else 0)
            assert (current.resolve() == old) == (race == "before")
            assert rows(original) == [42, 99]
            if race == "late":
                assert (current / "healthy").is_file()
            print(race, "committed old rows retained", rows(original))
            if race == "before":
                del env["PAUSE_AT"]
                subprocess.run([CLI, "setup", "--quiet"], env=env, check=True, timeout=10)
                assert current.resolve() != old and rows(selected) == [42, 99]
                print("retry copied committed rows", rows(selected))
            return

        env = dict(env, REPOSUITE_TEST_BOOT=str(root), REPOSUITE_TEST_WRITE="99")
        if race == "dirsync":
            wait_for(proc, lambda: current.resolve() != old)
            require_busy(original)
            assert current.resolve() != old and (root / ".update-pending").exists()
            assert proc.wait(timeout=10) == 0
            print("old writer blocked during selector dirsync")
            return

        wait_for(proc, lambda: any(root.glob(".current-*")))
        time.sleep(.15)
        assert (root / ".update-pending").exists() and current.resolve() == old
        args = shlex.split(re.search(r"ExecStart=(.*)", (wants / "reposuited.service").read_text())[1])
        print("racing enabled command", args)
        (root / "gateway.sock").unlink()
        shutil.rmtree(root / "relay/config")
        with subprocess.Popen(args, env=env, stderr=subprocess.PIPE) as worker:
            try:
                assert worker.wait(timeout=1) == 1
                assert b"supervisor generation is not active" in worker.stderr.read()
            finally:
                worker.terminate()
        require_busy(original)
        assert current.resolve() == old and rows(original) == [42]
        print("old start rejected, old writer blocked", rows(original))
        if race == "replay":
            assert proc.wait(timeout=10) == -signal.SIGKILL
            assert current.resolve() != old and rows(original) == [42]
            exe = re.search(r'ExecStart="(.*?)" recover-update', (wants / HOOK).read_text())[1]
            subprocess.run([exe, "recover-update"], env=env, check=True, timeout=10)
        else:
            wait_for(proc, request.exists)
            assert current.resolve() != old
        # Retry the rejected write via the selected public Gateway.
        with serving(root, wants, ["reposuited"], env):
            if race == "retire":
                ack.touch()
                assert proc.wait(timeout=10) == -signal.SIGKILL
                assert (current / "healthy").read_text() == current.resolve().name
                assert not original.exists()
            assert rows(selected) == [42, 99]
            print(race, "selected rows", rows(selected), "both APIs reachable")
    boot_services(root, wants, ["reposuited"], dict(env, REPOSUITE_TEST_WRITE=""))
    assert rows(selected) == [42, 99]


def run(crash=None, *, legacy=False, replay=None, detached=False, loss=False, race=None, delay=None):
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        home = Path(tmp)
        root = home / "reposuite"
        units = home / "systemd/user"
        wants = units / "default.target.wants"
        old = root / "versions/0.1~1"
        pkg = home / "pkg"
        config = root / "relay/config"
        for d in [pkg, wants, old / "bin", old / "store", config]:
            d.mkdir(parents=True)
        current = root / "current"
        (root / "detached" if detached else current).symlink_to(old)
        calls = ["reposuited"] if not legacy else UNITS
        commands = {
            "reposuited": f"{old}/bin/reposuite supervise",
            UNITS[0]: f"{old}/bin/{UNITS[0]} serve --data-dir {old}/store --socket {root}/gateway.sock",
            UNITS[1]: f"{old}/bin/{UNITS[1]} serve",
        }
        for name in ([] if detached else calls):
            unit = units / (name + ".service")
            unit.write_text("[Service]\nExecStart=" + commands[name] + "\n")
            (wants / unit.name).symlink_to(unit)
        for worker in UNITS:
            shutil.copy("tests/fixtures/check-worker.py", pkg / worker)
            (pkg / worker).chmod(0o755)
            shutil.copy(pkg / worker, old / "bin" / worker)
        shutil.copy(os.getenv("OLD_REPOSUITE", CLI), old / "bin/reposuite")
        ctl = pkg / "systemctl"
        ctl.write_text(SHIM)
        ctl.chmod(0o755)
        original = old / "store/host.sqlite3"
        with sqlite3.connect(original) as db:
            db.executescript("create table sentinel(v);insert into sentinel values(42)")
        db.close()
        (config / "api.token").write_text("test")
        (config / "relay.json").write_text(json.dumps({"listenPort": relay.server_port}))
        (root / "gateway.sock").symlink_to(gateway.server_address)
        env = dict(os.environ, HOME=tmp, XDG_DATA_HOME=tmp, XDG_RUNTIME_DIR=tmp,
                   XDG_CONFIG_HOME=tmp, REPOSUITE_BIN=str(pkg), PATH=f"{pkg}:/usr/bin:/bin")
        trace = home / "trace"
        cmd = ["strace", "-yy", "-o", trace, "-e",
               "trace=rename,fsync,unlink,unlinkat,symlink,mkdir,exit_group,copy_file_range,connect"]
        if crash and ":" in crash:
            cmd += ["-e", "inject=" + crash]
        if race:
            if delay:
                cmd += ["-e", "inject=" + delay]
            return race_start(cmd, env, root, wants, old, race)
        result = subprocess.run([*cmd, CLI, "setup", "--quiet"], env=dict(env, KILL_AT=crash or ""),
                                capture_output=True, timeout=20)
        lines = trace.read_text().replace(tmp, "").splitlines()
        if not crash:
            assert result.returncode == 0, result
            return lines
        if "error=" in crash:
            assert result.returncode == 1, result
        else:
            assert result.returncode == -signal.SIGKILL, (result, lines[-5:])
        assert not (home / "early").exists()
        new = current.resolve() != old
        if loss:
            # Model either directory image surviving an unsynced rename.
            assert new and (root / ".update-pending").exists()
            current.unlink()
            current.symlink_to(old)
            new = False
        if not (current / "healthy").exists() or "error=" in crash:
            db_ok(original, False)
        if replay:
            # Simulate torn shared contents left by an earlier installer.
            (units / "reposuited.service").write_text("[Ser")
        hook = wants / HOOK
        if hook.exists():
            exe = re.search(r'ExecStart="(.*?)" recover-update', hook.read_text())[1]
            if replay:
                r = subprocess.run([exe, "recover-update"], env=dict(env, KILL_AT=replay), timeout=10)
                assert r.returncode == -signal.SIGKILL and hook.exists()
            subprocess.run([exe, "recover-update"], env=env, check=True, timeout=10)
        if new:
            assert (wants / "reposuited.service").exists()
            assert f'ExecStart="{current.resolve()}/bin/reposuite" supervise' in (units / "reposuited.service").read_text()
            assert (root / "gateway.env").read_text().startswith("REPOSUITE_CLOUD_WSS=")
            assert (current / "previous").read_text() == old.name
        else:
            for name in calls:
                assert (wants / (name + ".service")).read_text().endswith(commands[name] + "\n")
        for name in UNITS + ["reposuite"]:
            assert os.access(current / "bin" / name, os.X_OK)
        db_ok(current / "store/host.sqlite3", new)
        boot_services(root, wants, ["reposuited"] if new else calls, env)
        print(crash, replay or "", "lost rename" if loss else "", "=>", "new" if new else "old")
        return new


with tempfile.TemporaryDirectory(dir="/tmp") as d:
    with HTTPServer(("127.0.0.1", 0), Health) as relay, socketserver.UnixStreamServer(d + "/g", Health) as gateway:
        for server in [relay, gateway]:
            threading.Thread(target=server.serve_forever, daemon=True).start()
        trace = run()
        # Discover syscall ordinals from a successful run. Kill on entry,
        # before each filesystem transition, without hooks in production.
        def index(part):
            return next(i for i, line in enumerate(trace) if part in line)

        def inject(i, fault="signal=SIGKILL"):
            call = trace[i].split("(")[0]
            n = sum(line.startswith(call + "(") for line in trace[:i + 1])
            return f"{call}:{fault}:when={n}"

        switch = index('", "/reposuite/current")')
        assert "</reposuite>" in trace[switch + 1] and trace[switch + 1].startswith("fsync")
        delay = inject(switch, "delay_enter=2500ms")
        print("race injections", delay, inject(switch + 1), inject(index("exit_group(")))
        run(inject(switch + 1), race="replay", delay=delay)
        run(inject(index("exit_group(")), race="retire", delay=delay)
        run(race="dirsync", delay=inject(switch + 1, "delay_enter=1500ms"))
        run(race="before")
        run(race="late")
        for path in ["bin/reposuite", "bin/reposuite-gateway", "bin/reposuite-relay",
                     "bin", "store/host.sqlite3", "store", "previous"]:
            assert any(line.startswith("fsync") and ".stage-" in line and f"/{path}>" in line
                       for line in trace[:switch]), path
        for path in ["/reposuite/gateway.env", "/systemd/user/reposuited.service",
                     "/systemd/user/reposuite-recover.service", "/reposuite/.update-pending",
                     "/healthy"]:
            at = index(path + '")')
            assert ".tmp>" in trace[at - 1] and trace[at - 1].startswith("fsync")
            assert trace[at + 1].startswith("fsync")
            assert (at < switch) == (path != "/healthy")
        assert switch < index("connect(") < index('/healthy")') < index('0.1~1/store",') < index('0.1~1/.retired-store>')
        for i, line in enumerate(trace):
            if line.startswith(("rename(", "fsync(", "symlink(", "unlink(", "mkdir(",
                                "unlinkat(", "copy_file_range(", "connect(", "exit_group(")):
                assert run(inject(i)) == (i > switch), line
        assert not run(inject(next(i for i, line in enumerate(trace) if line.startswith("fsync") and "bin/reposuite-relay>" in line), "error=EIO"))
        assert run(inject(switch + 1, "error=EIO"))
        assert run(inject(index('/healthy")') + 1, "error=EIO"))
        assert not run(inject(switch + 1), loss=True)
        assert not run("stop reposuited.service")
        assert not run("reload")
        assert not run("reload", legacy=True)
        assert not run("enable reposuited", replay="enable reposuited")
        assert not run("enable reposuited", replay="restart reposuited")
        for unit in UNITS:
            assert not run("disable --now " + unit + ".service", legacy=True)
        assert not run("enable reposuited", legacy=True)
        assert run("restart reposuited")
        assert run("restart reposuited", detached=True)
        assert run("unlink:signal=SIGKILL:when=5", detached=True)
        print("Crash matrix passed")
