#!/usr/bin/env python3
"""test_release.py — narrow fixtures for scripts/release mechanics.

Synthetic fixtures only (ELF-shaped stubs, no real binaries, no registry,
no providers, no mutation of real release-artifacts). Run from repo root:

    python3 scripts/release/test_release.py

Covers: verify_artifacts good/missing/extra/forged cases, prepare.sh
untracked-file rejection in an isolated clone, and publish.sh argument
exactness/order/tag rules/registry preflight/partial staging via an npm
PATH shim.
"""

import base64
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
SCRIPTS = REPO / "scripts" / "release"
VERSION = "0.3.0-beta.1"
GW = "deec606ea7ed6623c666e6116fcc5b8db4257fca"
RY = "9f1c9ccd758428df65e9b60e85b8b38753a085a9"
LAUNCHER = b"#!/usr/bin/env node\n// fixture launcher\n"

PASS = 0
FAIL = 0


def chk(name, cond, detail=""):
    global PASS, FAIL
    print(f" {' ok ' if cond else 'FAIL'} {name}" + (f"  [{detail}]" if detail and not cond else ""))
    if cond:
        PASS += 1
    else:
        FAIL += 1


def chk_reject(name, r, needle):
    chk(name, r.returncode != 0 and needle in (r.stderr + r.stdout),
        r.stderr + r.stdout)


def elf_stub():
    b = bytearray(64)
    b[:4] = b"\x7fELF"
    b[4], b[5] = 2, 1                      # ELF64, little-endian
    b[18:20] = (0x3E).to_bytes(2, "little")  # EM_X86_64
    return bytes(b)


def pe_stub():
    b = bytearray(256)
    b[:2] = b"MZ"
    b[60:64] = (64).to_bytes(4, "little")
    b[64:68] = b"PE\0\0"
    b[68:70] = (0x8664).to_bytes(2, "little")
    b[84:86] = (112).to_bytes(2, "little")
    b[86:88] = (2).to_bytes(2, "little")
    b[88:90] = (0x20b).to_bytes(2, "little")
    return bytes(b)


def add_member(tf, name, data, mode=0o644, mtype=tarfile.REGTYPE, linkname=""):
    ti = tarfile.TarInfo(name)
    ti.type = mtype
    ti.mode = mode
    ti.linkname = linkname
    ti.mtime = 0
    if mtype == tarfile.REGTYPE:
        ti.size = len(data)
        tf.addfile(ti, io.BytesIO(data))
    else:
        tf.addfile(ti)


def make_tgz(path, members):
    with tarfile.open(path, "w:gz") as tf:
        for name, payload in members.items():
            if payload == "SYMLINK":
                add_member(tf, name, b"", mtype=tarfile.SYMTYPE, linkname="x")
            else:
                data, mode = payload
                add_member(tf, name, data, mode=mode)


def entry_pkg():
    return {
        "name": "reposuite", "version": VERSION,
        "repository": {"type": "git", "url": "https://github.com/reposuite/reposuite.git"},
        "bin": {"reposuite": "bin/reposuite.js"},
        "optionalDependencies": {"@reposuite/linux-x64": VERSION, "@reposuite/win32-x64": VERSION},
    }


def plat_pkg():
    return {
        "name": "@reposuite/linux-x64", "version": VERSION,
        "repository": {"type": "git", "url": "https://github.com/reposuite/reposuite.git"},
        "os": ["linux"], "cpu": ["x64"],
    }


def pins_text(built, go_gateway="go1.27.4", go_relay="go1.27.1", rust="rustc 1.93.1 (01f6ddf75 2026-02-11)"):
    return (
        f"control=\ngateway={GW}\nrelay={RY}\n"
        f"distribution={DIST}\ngo_gateway={go_gateway}\ngo_relay={go_relay}\nrust={rust}\nbuilt={built}\n"
    ).encode()


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args],
                          capture_output=True, text=True, check=True).stdout.strip()


DIST = ""


def sandbox(root, *, manifest_over=None, sums_over=None, entry_over=None,
            plat_over=None, win_over=None, pins_kw=None):
    """Create a runnable fixture checkout: git repo + scripts + release-artifacts."""
    root = Path(root)
    (root / "bin").mkdir(parents=True)
    (root / "bin" / "reposuite.js").write_bytes(LAUNCHER)
    (root / "package.json").write_text(json.dumps({"name": "reposuite", "version": VERSION}))
    sdir = root / "scripts" / "release"
    sdir.mkdir(parents=True)
    for f in ("verify.sh", "verify_artifacts.py", "publish.sh", "prepare.sh"):
        shutil.copy2(SCRIPTS / f, sdir / f)
    git(root, "init", "-q")
    git(root, "add", "-A")
    git(root, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "fixture")
    global DIST
    DIST = git(root, "rev-parse", "HEAD")

    built = "2026-10-27T00:00:00Z"
    manifest = {"version": VERSION,
                "pins": {"distribution": DIST, "control": "", "gateway": GW, "relay": RY},
                "built": built}
    if manifest_over:
        manifest.update(manifest_over)

    entry_members = {
        "package/bin/reposuite.js": (LAUNCHER, 0o644),
        "package/package.json": (json.dumps(entry_pkg()).encode(), 0o644),
        "package/README.md": (b"readme\n", 0o644),
        "package/LICENSE.md": (b"license\n", 0o644),
        "package/CHANGELOG.md": (b"changes\n", 0o644),
    }
    plat_members = {
        "package/bin/reposuite": (elf_stub(), 0o755),
        "package/bin/reposuite-gateway": (elf_stub(), 0o755),
        "package/bin/reposuite-relay": (elf_stub(), 0o755),
        "package/bin/PINS.txt": (pins_text(built, **(pins_kw or {})), 0o644),
        "package/package.json": (json.dumps(plat_pkg()).encode(), 0o644),
    }
    winpkg = dict(plat_pkg(), name="@reposuite/win32-x64", os=["win32"])
    win_members = {
        **{f"package/bin/{name}.exe": (pe_stub(), 0o755) for name in
           ("reposuite", "reposuite-gateway", "reposuite-relay")},
        "package/bin/PINS.txt": (pins_text(built, **(pins_kw or {})), 0o644),
        "package/package.json": (json.dumps(winpkg).encode(), 0o644),
    }
    if win_over:
        win_members.update(win_over)
        win_members = {k: v for k, v in win_members.items() if v is not None}
    if entry_over:
        entry_members.update(entry_over)
    if plat_over:
        plat_members.update(plat_over)

    art = root / "release-artifacts"
    art.mkdir()
    et = art / f"reposuite-{VERSION}.tgz"
    pt = art / f"reposuite-linux-x64-{VERSION}.tgz"
    wt = art / f"reposuite-win32-x64-{VERSION}.tgz"
    make_tgz(et, entry_members)
    make_tgz(pt, plat_members)
    make_tgz(wt, win_members)
    sums = {t.name: hashlib.sha256(t.read_bytes()).hexdigest() for t in (et, pt, wt)}
    if sums_over is not None:
        sums = sums_over
    (art / "SHA256SUMS").write_text("".join(f"{d}  {n}\n" for n, d in sums.items()))
    (art / "manifest.json").write_text(json.dumps(manifest))
    return root


def run_verify(root, env_extra=None):
    env = dict(os.environ, GATEWAY_SHA=GW, RELAY_SHA=RY)
    env.update(env_extra or {})
    r = subprocess.run(["bash", "scripts/release/verify.sh"],
                       cwd=root, env=env, capture_output=True, text=True)
    return r


def npm_shim(root):
    """npm shim: logs argv, answers `view`/`publish` from env knobs."""
    bindir = Path(root) / "shim-bin"
    bindir.mkdir(exist_ok=True)
    shim = bindir / "npm"
    shim.write_text("""#!/usr/bin/env bash
echo "npm $*" >> "$NPM_SHIM_LOG"
if [ "$1" = view ]; then
  case "${NPM_SHIM_VIEW:-e404}" in
    e404) echo '{"error":{"code":"E404","summary":"Not Found"}}'; exit 1;;
    e500) echo '{"error":{"code":"E500","summary":"Internal Error"}}'; exit 1;;
    exists) echo '["0.3.0-beta.1"]'; exit 0;;
  esac
fi
[ "$1" = stage ] || exit 2
if [ "$2" = publish ]; then
  [[ "$3" != *linux-x64* && "$3" != *win32-x64* && "$NPM_SHIM_FAIL" = entry ]] && exit 1
  [[ "$3" = *win32-x64* && "$NPM_SHIM_FAIL" = windows ]] && exit 1
  exit 0
fi
[ "$2" = list ] || exit 2
status=${NPM_SHIM_STATUS:-staged}
if [ "$status" = validating ] && ! grep -q 'stage list' "$NPM_SHIM_LOG.seen" 2>/dev/null; then
  echo 'stage list' > "$NPM_SHIM_LOG.seen"
elif [ "$status" = validating ]; then
  status=staged
fi
printf '[{"packageName":"%s","version":"%s","tag":"%s","id":"id-%s","status":"%s"}]' "$3" "$SHIM_VERSION" "${NPM_TAG:-beta}" "$3" "$status"
""")
    shim.chmod(0o755)
    return bindir


def run_publish(root, env_extra):
    log = Path(root) / "npm-shim.log"
    env = dict(os.environ,
               PATH=f"{npm_shim(root)}:{os.environ['PATH']}",
               NPM_SHIM_LOG=str(log), SHIM_VERSION=VERSION, NPM_TAG="beta", DRY_RUN="",
               GATEWAY_SHA=GW, RELAY_SHA=RY)
    env.update(env_extra)
    r = subprocess.run(["bash", "scripts/release/publish.sh", "--approve"],
                       cwd=root, env=env, capture_output=True, text=True)
    return r, log.read_text() if log.exists() else ""


def main():
    tmp = Path(tempfile.mkdtemp(prefix="reltst-"))
    os.chdir(tmp)

    # ---------- verify_artifacts ----------
    good = sandbox(tmp / "good")
    r = run_verify(good)
    chk("verify: good fixture passes", r.returncode == 0, r.stderr)

    # missing member: rebuild entry tgz without CHANGELOG.md
    sub = sandbox(tmp / "missing")
    et = sub / "release-artifacts" / f"reposuite-{VERSION}.tgz"
    members = {
        "package/bin/reposuite.js": (LAUNCHER, 0o644),
        "package/package.json": (json.dumps(entry_pkg()).encode(), 0o644),
        "package/README.md": (b"readme\n", 0o644),
        "package/LICENSE.md": (b"license\n", 0o644),
    }
    make_tgz(et, members)
    # sums now stale — fix only sums to isolate "missing member" as the failure
    sums = {t.name: hashlib.sha256(t.read_bytes()).hexdigest()
            for t in (et, sub / "release-artifacts" / f"reposuite-linux-x64-{VERSION}.tgz", sub / "release-artifacts" / f"reposuite-win32-x64-{VERSION}.tgz")}
    (sub / "release-artifacts" / "SHA256SUMS").write_text(
        "".join(f"{d}  {n}\n" for n, d in sums.items()))
    r = run_verify(sub)
    chk_reject("verify: missing CHANGELOG rejected", r, "missing members")

    r = run_verify(sandbox(tmp / "extra", entry_over={"package/evil.sh": (b"x", 0o644)}))
    chk_reject("verify: extra member rejected", r, "unexpected member")

    r = run_verify(sandbox(tmp / "link", entry_over={"package/link": "SYMLINK"}))
    chk_reject("verify: symlink member rejected", r, "non-regular member")

    r = run_verify(sandbox(tmp / "forgever", manifest_over={"version": "9.9.9"}))
    chk_reject("verify: forged manifest version rejected", r, "!=")

    # third tarball on disk — SUMS still exact but extra .tgz must fail
    t3 = sandbox(tmp / "thirdtgz")
    shutil.copy2(t3 / "release-artifacts" / f"reposuite-{VERSION}.tgz",
                 t3 / "release-artifacts" / "stowaway.tgz")
    r = run_verify(t3)
    chk_reject("verify: third tarball on disk rejected", r, "expected three tarballs")

    pe_x86 = bytearray(pe_stub())
    pe_x86[68:70] = (0x14c).to_bytes(2, "little")
    pe_dll = bytearray(pe_stub())
    pe_dll[86:88] = (0x2002).to_bytes(2, "little")
    for case, override, needle in (
        ("bad-win-dll", {"package/bin/reposuite.exe": (bytes(pe_dll), 0o755)}, "PE x64"),
        ("missing-win", {"package/bin/reposuite-relay.exe": None}, "missing members"),
        ("extra-win", {"package/bin/extra.exe": (pe_stub(), 0o755)}, "unexpected member"),
        ("bad-win-arch", {"package/bin/reposuite.exe": (elf_stub(), 0o755)}, "PE"),
        ("bad-win-machine", {"package/bin/reposuite-gateway.exe": (bytes(pe_x86), 0o755)}, "PE x64"),
        ("bad-win-name", {"package/package.json": (json.dumps(plat_pkg()).encode(), 0o644)}, "name/version"),
        ("bad-win-meta", {"package/package.json": (json.dumps(dict(plat_pkg(), name="@reposuite/win32-x64")).encode(), 0o644)}, "os/cpu"),
        ("bad-win-pins", {"package/bin/PINS.txt": (b"gateway=wrong\n", 0o644)}, "PINS.txt"),
    ):
        chk_reject("verify: " + case, run_verify(sandbox(tmp / case, win_over=override)), needle)

    # missing manifest.built — must not compare absent==absent
    mb = sandbox(tmp / "nobuilt")
    mp = mb / "release-artifacts" / "manifest.json"
    m = json.loads(mp.read_text()); del m["built"]
    mp.write_text(json.dumps(m))
    r = run_verify(mb)
    chk_reject("verify: missing manifest.built rejected", r, "built")

    r = run_verify(sandbox(tmp / "rust1310", pins_kw={"rust": "rustc 1.93.10 (x)"}))
    chk_reject("verify: rustc 1.93.10 prefix rejected", r, "rustc 1.93.1")

    # forged gateway pin: mutate manifest post-sandbox so ONLY the gateway
    # pin is wrong (distribution stays == HEAD of this sandbox).
    fp = sandbox(tmp / "forgepin")
    mp = fp / "release-artifacts" / "manifest.json"
    m = json.loads(mp.read_text()); m["pins"]["gateway"] = "0" * 40
    mp.write_text(json.dumps(m))
    r = run_verify(fp)
    chk_reject("verify: forged gateway pin rejected", r, "gateway pin")

    badsums = sandbox(tmp / "badsums",
                      sums_over={f"reposuite-{VERSION}.tgz": "0" * 64,
                                 f"reposuite-linux-x64-{VERSION}.tgz": "0" * 64,
                                 f"reposuite-win32-x64-{VERSION}.tgz": "0" * 64})
    r = run_verify(badsums)
    chk_reject("verify: forged SHA256SUMS rejected", r, "sha256 mismatch")

    r = run_verify(sandbox(tmp / "mutlaunch",
                           entry_over={"package/bin/reposuite.js": (b"// tampered\n", 0o644)}))
    chk_reject("verify: mutated launcher rejected", r, "launcher")

    r = run_verify(sandbox(tmp / "badgo", pins_kw={"go_gateway": "go1.27.3"}))
    chk_reject("verify: wrong go pin rejected", r, "go1.27.4")
    r = run_verify(sandbox(tmp / "badrelaygo", pins_kw={"go_relay": "go1.27.4"}))
    chk_reject("verify: wrong relay go pin rejected", r, "go1.27.1")

    r = run_verify(good, env_extra={"RELAY_SHA": "not-hex"})
    chk_reject("verify: non-40hex env pin rejected", r, "40-hex")

    r = run_verify(good, env_extra={"RELAY_SHA": ""})
    chk_reject("verify: empty env pin rejected", r, "40-hex")

    # ---------- prepare.sh (minimal isolated fixture — no repo copytree) ---
    pre = tmp / "prep" / "repo"
    (pre / "scripts" / "release").mkdir(parents=True)
    (pre / "package.json").write_text(json.dumps({"name": "reposuite", "version": VERSION}))
    shutil.copy2(SCRIPTS / "prepare.sh", pre / "scripts" / "release" / "prepare.sh")
    git(pre, "init", "-q")
    git(pre, "add", "-A")
    git(pre, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "fixture")
    env = dict(os.environ, GATEWAY_SHA=GW, RELAY_SHA=RY)
    # clean tree: passes version+dirty checks, fails only at missing siblings
    r = subprocess.run(["bash", "scripts/release/prepare.sh", VERSION],
                       cwd=pre, env=env, capture_output=True, text=True)
    chk("prepare: clean tree reaches sibling check",
        "gateway" in r.stderr + r.stdout or "missing" in r.stderr + r.stdout,
        r.stderr)
    (pre / "untracked.txt").write_text("dirt")
    r = subprocess.run(["bash", "scripts/release/prepare.sh", VERSION],
                       cwd=pre, env=env, capture_output=True, text=True)
    chk("prepare: untracked file rejected", r.returncode != 0 and "untracked" in r.stderr + r.stdout,
        r.stderr)

    # Build/packaging must never delete an existing candidate.
    build_root = tmp / "existing-build"
    out = build_root / "packages" / "linux-x64" / "bin"
    out.mkdir(parents=True)
    sentinel = out / "keep"
    sentinel.write_text("old candidate")
    fake_bin = tmp / "fake-go"
    fake_bin.mkdir()
    fake_go = fake_bin / "go"
    fake_go.write_text('#!/bin/sh\nprintf "%s\\n" "$GOTOOLCHAIN"\n')
    fake_go.chmod(0o755)
    build_env = dict(os.environ, GATEWAY_SHA=GW, RELAY_SHA=RY,
                     SOURCE_DATE_EPOCH="1", PATH=f"{fake_bin}:{os.environ['PATH']}")
    r = subprocess.run(["bash", str(SCRIPTS / "build.sh")], cwd=build_root,
                       env=build_env, capture_output=True, text=True)
    chk("build: existing artifacts preserved",
        r.returncode != 0 and "exists" in r.stderr and sentinel.read_text() == "old candidate", r.stderr)

    pack_root = sandbox(tmp / "existing-pack")
    candidate = pack_root / "release-artifacts" / f"reposuite-{VERSION}.tgz"
    before = hashlib.sha256(candidate.read_bytes()).hexdigest()
    r = subprocess.run(["bash", str(SCRIPTS / "package.sh")], cwd=pack_root,
                       env=dict(os.environ, GATEWAY_SHA=GW, RELAY_SHA=RY, SOURCE_DATE_EPOCH="1"),
                       capture_output=True, text=True)
    chk("package: existing artifacts preserved",
        r.returncode != 0 and "exists" in r.stderr and hashlib.sha256(candidate.read_bytes()).hexdigest() == before,
        r.stderr)

    # ---------- publish.sh ----------
    pub = sandbox(tmp / "pub")
    r, log = run_publish(pub, {"DRY_RUN": "1"})
    chk("publish dry-run rc=0", r.returncode == 0, r.stderr)
    lines = [l for l in log.splitlines() if l.startswith("npm stage publish")]
    chk("publish: exactly 3 npm stage publish calls", len(lines) == 3, log)
    if len(lines) == 3:
        chk("publish: platform before entry", "linux-x64" in lines[0] and "win32-x64" in lines[1] and "reposuite-" in lines[2])
        chk("publish: exact absolute tgz args",
            f'"{pub}/release-artifacts/reposuite-linux-x64-{VERSION}.tgz"' in lines[0] or
            f"{pub}/release-artifacts/reposuite-linux-x64-{VERSION}.tgz" in lines[0])
        chk("publish: --access public --ignore-scripts --dry-run present",
            all(x in lines[0] for x in ("--access public", "--ignore-scripts", "--dry-run", "--tag beta")))
    chk("publish: no re-pack (no npm pack)", "npm pack" not in log)

    tampered = sandbox(tmp / "pub-tampered")
    (tampered / "release-artifacts" / f"reposuite-{VERSION}.tgz").write_bytes(b"changed")
    r, log = run_publish(tampered, {})
    chk("SHA256 mismatch stops staging before npm", r.returncode != 0
        and "sha256 mismatch" in r.stderr + r.stdout and not log, r.stderr)

    r, log = run_publish(sandbox(tmp / "pub-latest"), {"NPM_TAG": "latest"})
    chk("publish: prerelease+latest denied before npm", r.returncode != 0 and "npm stage publish" not in log)

    r, log = run_publish(sandbox(tmp / "pub-e404"), {})
    chk("publish: E404 absence accepted, full publish", r.returncode == 0 and log.count("npm stage publish") == 3,
        r.stderr + log)
    chk("stage checks and owner handoff", log.count("npm stage list") == 3
        and "dist-tags.latest" not in log and "npm publish" not in log
        and all(x in r.stdout for x in ("id-@reposuite/linux-x64", "id-@reposuite/win32-x64", "id-reposuite",
                                        "https://www.npmjs.com/staging")), log)

    r, log = run_publish(sandbox(tmp / "pub-invalid"), {"NPM_SHIM_STATUS": "failed"})
    chk("failed platform validation stops entry", r.returncode != 0
        and log.count("npm stage publish") == 1, log)

    from unittest.mock import patch
    with patch(__name__ + ".VERSION", "0.3.0"):
        r, log = run_publish(sandbox(tmp / "stable"), {"NPM_TAG": "latest",
                                                       "NPM_SHIM_STATUS": "validating"})
        chk("stable latest waits for staging", r.returncode == 0
            and log.count("npm stage list") == 4 and log.count("--tag latest") == 3,
            r.stderr + log)

    r, log = run_publish(sandbox(tmp / "pub-e500"), {"NPM_SHIM_VIEW": "e500"})
    chk("publish: E500 aborts before npm stage publish", r.returncode != 0 and "npm stage publish" not in log,
        r.stderr + log)

    r, log = run_publish(sandbox(tmp / "pub-exists"), {"NPM_SHIM_VIEW": "exists"})
    chk("publish: existing version aborts before publish", r.returncode != 0 and "npm stage publish" not in log,
        r.stderr + log)

    r, log = run_publish(sandbox(tmp / "pub-partial"), {"NPM_SHIM_FAIL": "entry"})
    chk("publish: entry failure => partial staging", r.returncode != 0 and "Entry step failed" in r.stderr + r.stdout,
        r.stderr + r.stdout)
    chk("publish: platform still attempted first", log.count("npm stage publish") == 3, log)

    r, log = run_publish(sandbox(tmp / "pub-win-partial"), {"NPM_SHIM_FAIL": "windows"})
    chk("publish: Windows failure stops entry after Linux", r.returncode != 0
        and "Windows step failed" in r.stderr and log.count("npm stage publish") == 2, log)

    # ---------- importable npm identity (verify() result) ----------
    sys.path.insert(0, str(SCRIPTS))
    import verify_artifacts as VA

    def _ident_expect(tgz_path, pkg):
        data = Path(tgz_path).read_bytes()
        return {"package": pkg, "name": Path(tgz_path).name,
                "sha256": hashlib.sha256(data).hexdigest(),
                "integrity": "sha512-" + base64.b64encode(
                    hashlib.sha512(data).digest()).decode()}

    idroot = sandbox(tmp / "ident")
    oldcwd = os.getcwd()
    oldenv = {k: os.environ.get(k) for k in ("GATEWAY_SHA", "RELAY_SHA")}
    os.environ["GATEWAY_SHA"], os.environ["RELAY_SHA"] = GW, RY
    try:
        os.chdir(idroot)
        res = VA.verify(Path(idroot))
        et = idroot / "release-artifacts" / f"reposuite-{VERSION}.tgz"
        pt = idroot / "release-artifacts" / f"reposuite-linux-x64-{VERSION}.tgz"
        want = {"version": VERSION, "tarballs": [
            _ident_expect(et, "reposuite"),
            _ident_expect(pt, "@reposuite/linux-x64"),
            _ident_expect(idroot / "release-artifacts" / f"reposuite-win32-x64-{VERSION}.tgz", "@reposuite/win32-x64")]}
        chk("verify(): returns exact version + three ordered identities",
            res == want, json.dumps(res)[:200])

        badroot = sandbox(tmp / "ident-bad")
        (badroot / "release-artifacts" / pt.name).write_bytes(
            pt.read_bytes() + b"x")
        os.chdir(badroot)
        try:
            VA.verify(Path(badroot))
            chk("verify(): tampered tarball raises VerifyError", False)
        except VA.VerifyError:
            chk("verify(): tampered tarball raises VerifyError", True)
    finally:
        os.chdir(oldcwd)
        for k, v in oldenv.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v

    # ---------- verify(root) resolves git HEAD in root, not cwd ----------
    root_a = sandbox(tmp / "cwd-a")
    root_b = sandbox(tmp / "cwd-b")
    # fixture commits can collide (same tree/message/second) — force B
    # to a distinct HEAD so cwd-vs-root resolution is observable
    (root_b / "marker-b.txt").write_text("b\n")
    git(root_b, "add", "-A")
    git(root_b, "-c", "user.email=t@t", "-c", "user.name=t",
        "commit", "-qm", "distinct-b")
    # B's manifest + in-tarball PINS.txt must track B's NEW head
    new_head = git(root_b, "rev-parse", "HEAD")
    art_b = root_b / "release-artifacts"
    mp0 = art_b / "manifest.json"
    m0 = json.loads(mp0.read_text())
    m0["pins"]["distribution"] = new_head
    mp0.write_text(json.dumps(m0))
    pt_b = art_b / f"reposuite-linux-x64-{VERSION}.tgz"
    et_b = art_b / f"reposuite-{VERSION}.tgz"
    pins_b = pins_text("2026-10-27T00:00:00Z").replace(
        DIST.encode(), new_head.encode())
    make_tgz(pt_b, {
        "package/bin/reposuite": (elf_stub(), 0o755),
        "package/bin/reposuite-gateway": (elf_stub(), 0o755),
        "package/bin/reposuite-relay": (elf_stub(), 0o755),
        "package/bin/PINS.txt": (pins_b, 0o644),
        "package/package.json": (json.dumps(plat_pkg()).encode(), 0o644)})
    wt_b = art_b / f"reposuite-win32-x64-{VERSION}.tgz"
    make_tgz(wt_b, {
        **{f"package/bin/{name}.exe": (pe_stub(), 0o755) for name in ("reposuite", "reposuite-gateway", "reposuite-relay")},
        "package/bin/PINS.txt": (pins_b, 0o644),
        "package/package.json": (json.dumps(dict(plat_pkg(), name="@reposuite/win32-x64", os=["win32"])).encode(), 0o644)})
    (art_b / "SHA256SUMS").write_text("".join(
        f"{hashlib.sha256(t.read_bytes()).hexdigest()}  {t.name}\n"
        for t in (et_b, pt_b, wt_b)))
    assert git(root_a, "rev-parse", "HEAD") != git(root_b, "rev-parse", "HEAD")
    os.environ["GATEWAY_SHA"], os.environ["RELAY_SHA"] = GW, RY
    try:
        os.chdir(root_a)          # cwd is repo A; verify repo B
        res_b = VA.verify(Path(root_b))
        chk("verify(root): HEAD resolved in root not process cwd",
            res_b["version"] == VERSION, json.dumps(res_b)[:120])
        # bad distribution pin in B's manifest -> refusal even from A cwd
        mp = root_b / "release-artifacts" / "manifest.json"
        m = json.loads(mp.read_text())
        m["pins"]["distribution"] = "0" * 40
        mp.write_text(json.dumps(m))
        try:
            VA.verify(Path(root_b))
            chk("verify(root): bad pin refuses regardless of cwd", False)
        except VA.VerifyError:
            chk("verify(root): bad pin refuses regardless of cwd", True)
    finally:
        os.chdir(oldcwd)

    print(f"\n{'FAIL' if FAIL else 'test-release: OK'}  pass={PASS} fail={FAIL}")
    shutil.rmtree(tmp, ignore_errors=True)
    sys.exit(1 if FAIL else 0)


if __name__ == "__main__":
    main()
