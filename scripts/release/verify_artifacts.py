#!/usr/bin/env python3
"""verify_artifacts.py — release artifact gate (stdlib only).

Validates release-artifacts/ — tarballs, SHA256SUMS, manifest.json — NOT
the build tree. Runs from the distribution checkout root; works identically
in the publish job where only the downloaded artifacts exist.

Contract (fail-closed on any violation):
  * root package.json version == manifest.version
  * manifest.pins: distribution == git HEAD, gateway/relay == env
    GATEWAY_SHA/RELAY_SHA — all required lowercase 40-hex, none optional
  * exactly three tarballs: entry, Linux x64, and Windows x64
  * SHA256SUMS lists exactly those three names with the actual digests
  * entry archive member set EXACTLY {bin/reposuite.js, package.json,
    README.md, LICENSE.md, CHANGELOG.md} under package/
  * Linux archive member set EXACTLY {bin/reposuite,
    bin/reposuite-gateway, bin/reposuite-relay, bin/PINS.txt,
    package.json} under package/
  * Windows archive has the same members, with .exe on each binary
  * no links/specials/traversal/extra members; every member regular
  * Linux binaries executable, no setuid/setgid, ELF64 LE x86_64;
    Windows binaries are PE32+ x64 executables
  * package.json names/versions exact; entry optionalDependencies pins
    both platform packages at the same version; all repository.url
    canonical; no install-time script hooks
  * PINS.txt strict key=value, no duplicates: distribution/gateway/relay
    match manifest, go_gateway == go1.27.4, go_relay == go1.27.1,
    rust starts "rustc 1.93.1",
    built == manifest.built
  * entry launcher bytes == bin/reposuite.js in this checkout (frozen
    wrapper integrity)
"""

import base64
import hashlib
import io
import json
import os
import re
import stat
import subprocess
import sys
import tarfile
from pathlib import Path

CHECKS = 0


class VerifyError(Exception):
    """Internal fail-closed signal; main() converts to exit 1."""


def ok(msg):
    global CHECKS
    CHECKS += 1
    print(f"  ok {msg}")


def fail(msg):
    raise VerifyError(msg)


def hex40(name, value):
    if (
        not isinstance(value, str)
        or len(value) != 40
        or any(c not in "0123456789abcdef" for c in value)
    ):
        fail(f"{name} is not a lowercase 40-hex pin: {value!r}")
    return value


def git_head(root):
    r = subprocess.run(
        ["git", "rev-parse", "HEAD"], capture_output=True, text=True, cwd=root
    )
    if r.returncode != 0:
        fail(f"git rev-parse HEAD failed: {r.stderr.strip()}")
    return hex40("git HEAD", r.stdout.strip())


def archive_members(tgz_name, data, expected):
    """Return {name: TarInfo-with-bytes} requiring exactly `expected`
    regular files, parsed from the SAME captured bytes used for hashing."""
    found = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tf:
        for m in tf:
            name = m.name
            if name in (".", "./") or name.endswith("/"):
                fail(f"{tgz_name}: directory entry {name!r} not allowed")
            if ".." in name.split("/") or name.startswith("/"):
                fail(f"{tgz_name}: traversal member {name!r}")
            if not m.isreg():
                fail(f"{tgz_name}: non-regular member {name!r} (type {m.type!r})")
            if name in found:
                fail(f"{tgz_name}: duplicate member {name!r}")
            if name not in expected:
                fail(f"{tgz_name}: unexpected member {name!r}")
            f = tf.extractfile(m)
            found[name] = (m, f.read() if f else b"")
    missing = expected - found.keys()
    if missing:
        fail(f"{tgz_name}: missing members {sorted(missing)}")
    return found


def pkg_json(members, name):
    try:
        return json.loads(members[name][1])
    except Exception as e:
        fail(f"{name}: unparseable package.json: {e}")


def elf_x86_64(name, data):
    # ELF64, little-endian, machine x86-64 (EM_X86_64 = 0x3e)
    if len(data) < 20 or data[:4] != b"\x7fELF":
        fail(f"{name}: not an ELF payload")
    if data[4] != 2 or data[5] != 1:
        fail(f"{name}: not ELF64 little-endian")
    if int.from_bytes(data[18:20], "little") != 0x3E:
        fail(f"{name}: not an x86_64 ELF")


def pe_x86_64(name, data):
    if len(data) < 64 or data[:2] != b"MZ":
        fail(f"{name}: not a PE payload")
    offset = int.from_bytes(data[60:64], "little")
    if offset < 64 or offset + 26 > len(data) or data[offset:offset + 4] != b"PE\0\0":
        fail(f"{name}: invalid PE header")
    optional_size = int.from_bytes(data[offset + 20:offset + 22], "little")
    flags = int.from_bytes(data[offset + 22:offset + 24], "little")
    if (int.from_bytes(data[offset + 4:offset + 6], "little") != 0x8664
            or optional_size < 112 or offset + 24 + optional_size > len(data)
            or not flags & 0x2 or flags & 0x2000
            or int.from_bytes(data[offset + 24:offset + 26], "little") != 0x20b):
        fail(f"{name}: not a PE x64 executable")


def verify(root):
    """Run the full artifact gate; return the npm tarball identity doc
    on success, raise VerifyError on any violation."""
    root = Path(root)
    art = root / "release-artifacts"
    if not art.is_dir():
        fail(f"release-artifacts/ not found under {root}")

    # ---- root version + manifest pins -------------------------------------
    try:
        root_version = json.loads((root / "package.json").read_text())["version"]
    except Exception as e:
        fail(f"root package.json unreadable: {e}")
    try:
        manifest = json.loads((art / "manifest.json").read_text())
    except Exception as e:
        fail(f"manifest.json unreadable: {e}")
    version = manifest.get("version")
    if version != root_version:
        fail(f"manifest.version {version!r} != package.json {root_version!r}")
    ok(f"version {version}")

    head = git_head(root)
    gw = hex40("env GATEWAY_SHA", os.environ.get("GATEWAY_SHA"))
    ry = hex40("env RELAY_SHA", os.environ.get("RELAY_SHA"))
    pins = manifest.get("pins") or {}
    if hex40("manifest pins.distribution", pins.get("distribution")) != head:
        fail(f"manifest distribution pin {pins.get('distribution')!r} != HEAD {head}")
    if hex40("manifest pins.gateway", pins.get("gateway")) != gw:
        fail("manifest gateway pin != env GATEWAY_SHA")
    if hex40("manifest pins.relay", pins.get("relay")) != ry:
        fail("manifest relay pin != env RELAY_SHA")
    ok(f"pins distribution={head[:12]}… gateway={gw[:12]}… relay={ry[:12]}… match manifest")

    built = manifest.get("built")
    if not isinstance(built, str) or not re.fullmatch(
        r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z", built
    ):
        fail(f"manifest.built is not a strict UTC timestamp: {built!r}")
    ok(f"manifest.built {built}")

    # ---- tarball set + SHA256SUMS ------------------------------------------
    entry_tgz = art / f"reposuite-{version}.tgz"
    plat_tgz = art / f"reposuite-linux-x64-{version}.tgz"
    win_tgz = art / f"reposuite-win32-x64-{version}.tgz"
    archives = (entry_tgz, plat_tgz, win_tgz)
    on_disk = {p.name for p in art.glob("*.tgz")}
    if on_disk != {t.name for t in archives}:
        fail(f"release-artifacts/*.tgz {sorted(on_disk)} != expected three tarballs")
    for t in archives:
        if not t.is_file():
            fail(f"expected tarball missing: {t.name}")
    sums = {}
    for line in (art / "SHA256SUMS").read_text().splitlines():
        if not line.strip():
            continue
        digest, _, name = line.partition("  ")
        if not digest or not name:
            fail(f"SHA256SUMS malformed line: {line!r}")
        if name in sums:
            fail(f"SHA256SUMS duplicate name {name!r}")
        sums[name] = digest
    if set(sums) != {t.name for t in archives}:
        fail(f"SHA256SUMS names {sorted(sums)} != expected tarballs")
    blob = {}
    sha256_of = {}
    for t in archives:
        data = t.read_bytes()
        blob[t.name] = data
        actual = hashlib.sha256(data).hexdigest()
        sha256_of[t.name] = actual
        if sums[t.name] != actual:
            fail(f"{t.name}: sha256 mismatch (manifest {sums[t.name][:12]}… != actual {actual[:12]}…)")
        ok(f"{t.name} sha256 {actual}")

    # ---- entry archive ------------------------------------------------------
    entry = archive_members(
        entry_tgz.name, blob[entry_tgz.name],
        {
            "package/bin/reposuite.js",
            "package/package.json",
            "package/README.md",
            "package/LICENSE.md",
            "package/CHANGELOG.md",
        },
    )
    ok(f"{entry_tgz.name}: member set exact ({len(entry)} files)")
    epkg = pkg_json(entry, "package/package.json")
    if epkg.get("name") != "reposuite" or epkg.get("version") != version:
        fail(f"entry package.json name/version wrong: {epkg.get('name')!r}@{epkg.get('version')!r}")
    if (epkg.get("optionalDependencies") or {}).get("@reposuite/linux-x64") != version:
        fail("entry optionalDependencies must pin @reposuite/linux-x64 at same version")

    if (epkg.get("optionalDependencies") or {}).get("@reposuite/win32-x64") != version:
        fail("entry optionalDependencies must pin @reposuite/win32-x64 at same version")

    # ---- platform archive ---------------------------------------------------
    plat = archive_members(
        plat_tgz.name, blob[plat_tgz.name],
        {
            "package/bin/reposuite",
            "package/bin/reposuite-gateway",
            "package/bin/reposuite-relay",
            "package/bin/PINS.txt",
            "package/package.json",
        },
    )
    ok(f"{plat_tgz.name}: member set exact ({len(plat)} files)")
    ppkg = pkg_json(plat, "package/package.json")
    if ppkg.get("name") != "@reposuite/linux-x64" or ppkg.get("version") != version:
        fail(f"platform package.json name/version wrong: {ppkg.get('name')!r}@{ppkg.get('version')!r}")

    win = archive_members(win_tgz.name, blob[win_tgz.name], {
        "package/bin/reposuite.exe", "package/bin/reposuite-gateway.exe",
        "package/bin/reposuite-relay.exe", "package/bin/PINS.txt", "package/package.json",
    })
    wpkg = pkg_json(win, "package/package.json")
    if wpkg.get("name") != "@reposuite/win32-x64" or wpkg.get("version") != version:
        fail("Windows platform package.json name/version wrong")
    if wpkg.get("os") != ["win32"] or wpkg.get("cpu") != ["x64"]:
        fail("Windows platform package.json os/cpu wrong")
    for name in ("reposuite.exe", "reposuite-gateway.exe", "reposuite-relay.exe"):
        m, data = win[f"package/bin/{name}"]
        if stat.S_IMODE(m.mode) & 0o6000:
            fail(f"{name}: setuid/setgid bits set")
        pe_x86_64(name, data)
    ok("Windows binaries: PE x64")

    for pname, pj in (("entry", epkg), ("platform", ppkg), ("Windows", wpkg)):
        if (pj.get("repository") or {}).get("url") != "https://github.com/reposuite/reposuite.git":
            fail(f"{pname} repository.url not canonical")
        hooks = set((pj.get("scripts") or {})) & {"install", "preinstall", "postinstall", "prepare"}
        if hooks:
            fail(f"{pname} package.json carries install hooks: {sorted(hooks)}")

    for name in ("reposuite", "reposuite-gateway", "reposuite-relay"):
        m, data = plat[f"package/bin/{name}"]
        mode = stat.S_IMODE(m.mode)
        if not mode & 0o111:
            fail(f"{name}: not executable (mode {oct(mode)})")
        if mode & 0o6000:
            fail(f"{name}: setuid/setgid bits set (mode {oct(mode)})")
        elf_x86_64(name, data)
    ok("platform binaries: executable ELF64 x86_64, no setuid/setgid")

    # ---- PINS.txt -----------------------------------------------------------
    for platform in (plat, win):
        pins_kv = {}
        for line in platform["package/bin/PINS.txt"][1].decode().splitlines():
            if "=" not in line:
                fail(f"PINS.txt non key=value line: {line!r}")
            k, _, v = line.partition("=")
            if k in pins_kv:
                fail(f"PINS.txt duplicate key {k!r}")
            pins_kv[k] = v
        for k in ("distribution", "gateway", "relay"):
            if pins_kv.get(k) != pins.get(k):
                fail(f"PINS.txt {k} {pins_kv.get(k)!r} != manifest {pins.get(k)!r}")
        if pins_kv.get("go_gateway") != "go1.27.4":
            fail(f"PINS.txt go_gateway {pins_kv.get('go_gateway')!r} != go1.27.4")
        if pins_kv.get("go_relay") != "go1.27.1":
            fail(f"PINS.txt go_relay {pins_kv.get('go_relay')!r} != go1.27.1")
        if not (pins_kv.get("rust") or "").startswith("rustc 1.93.1 "):
            fail(f"PINS.txt rust {pins_kv.get('rust')!r} does not start 'rustc 1.93.1 '")
        if pins_kv.get("built") != built:
            fail("PINS.txt built != manifest.built")
        ok("PINS.txt: pins/gateway-go1.27.4/relay-go1.27.1/rustc-1.93.1/built all match")

    # ---- frozen launcher integrity ------------------------------------------
    frozen = (root / "bin" / "reposuite.js").read_bytes()
    if entry["package/bin/reposuite.js"][1] != frozen:
        fail("entry launcher bytes != bin/reposuite.js at checkout")
    ok("launcher byte-identical to bin/reposuite.js")

    def _ident(tgz_name, pkg_name):
        data = blob[tgz_name]
        return {"package": pkg_name, "name": tgz_name,
                "sha256": sha256_of[tgz_name],
                "integrity": "sha512-" + base64.b64encode(
                    hashlib.sha512(data).digest()).decode()}

    return {"version": version,
            "tarballs": [_ident(entry_tgz.name, epkg["name"]),
                         _ident(plat_tgz.name, ppkg["name"]),
                         _ident(win_tgz.name, wpkg["name"])]}


def main():
    try:
        verify(Path.cwd())
    except VerifyError as e:
        print(f"verify: FAIL {e}", file=sys.stderr)
        sys.exit(1)
    print(f"verify: artifacts clean — {CHECKS} checks passed")


if __name__ == "__main__":
    main()
