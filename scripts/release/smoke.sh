#!/usr/bin/env bash
# Post-install smoke on a clean environment (isolated HOME and npm prefix).
set -euo pipefail
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
export HOME="$T" XDG_DATA_HOME="$T/.local/share" XDG_CONFIG_HOME="$T/.config" XDG_RUNTIME_DIR="$T/run"
prefix="$T/npm"
[ "$#" -le 1 ] || { echo "usage: smoke.sh [package-spec|entry.tgz]" >&2; exit 1; }
case "$(node -p 'process.platform + "-" + process.arch')" in
  linux-x64) platform=linux-x64; suffix=""; launcher="$prefix/bin/reposuite" ;;
  win32-x64) platform=win32-x64; suffix=".exe"; launcher="$prefix/reposuite" ;;
  *) echo "smoke: unsupported platform" >&2; exit 1 ;;
esac

# A tarball argument (or no argument) selects local artifacts. Registry package
# arguments retain npm's usual resolution and optional dependency behavior.
if [ "$#" -eq 0 ] || [[ "$1" == *.tgz ]]; then
  if [ "$#" -eq 0 ]; then
    shopt -s nullglob
    entries=(./reposuite-[0-9]*.tgz)
    [ "${#entries[@]}" -eq 1 ] || { echo "smoke: expected exactly one local entry tarball" >&2; exit 1; }
    entry="${entries[0]}"
  else
    entry="$1"
  fi
  name="${entry##*/}"
  [[ "$name" == reposuite-[0-9]*.tgz && -f "$entry" ]] || { echo "smoke: entry tarball missing or invalid" >&2; exit 1; }
  platform_tar="${entry%/*}"
  [ "$platform_tar" != "$entry" ] || platform_tar=.
  platform_tar="$platform_tar/reposuite-$platform-${name#reposuite-}"
  [ -f "$platform_tar" ] || { echo "smoke: matching platform tarball missing: $platform_tar" >&2; exit 1; }
  npm install -g --prefix "$prefix" "$entry" "$platform_tar" >/dev/null
else
  npm install -g --prefix "$prefix" "$1" >/dev/null
fi
"$launcher" version >/dev/null
"$launcher" help | grep -q "setup"
# Doctor may report unavailable daemons, but must not crash.
set +e
"$launcher" doctor
drc=$?
set -e
case $drc in 0|1) ;; *) echo "smoke: doctor crashed (exit $drc)" >&2; exit 1;; esac
for b in reposuite reposuite-gateway reposuite-relay; do
  find "$prefix" -name "$b$suffix" -type f | grep -q . || { echo "smoke: $b$suffix missing" >&2; exit 1; }
done
echo "smoke: CLI + native binaries installed and runnable in clean HOME"
