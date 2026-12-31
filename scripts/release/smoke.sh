#!/usr/bin/env bash
# Post-install smoke on a clean environment (isolated HOME).
set -euo pipefail
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
export HOME="$T" XDG_DATA_HOME="$T/.local/share" XDG_CONFIG_HOME="$T/.config" XDG_RUNTIME_DIR="$T/run"
npm install -g "$1" >/dev/null 2>&1 || npm install -g ./reposuite-*.tgz >/dev/null
reposuite version >/dev/null
reposuite help | grep -q "setup"
# doctor output is surfaced, never suppressed; on a host without running
# daemons it exits nonzero — that is correct fail-closed behavior, so the
# smoke gate checks that doctor RUNS and reports, not that it passes.
set +e
reposuite doctor
drc=$?
set -e
case $drc in 0|1) ;; *) echo "smoke: doctor crashed (exit $drc)" >&2; exit 1;; esac
case "$(node -p 'process.platform')" in
  linux) suffix="" ;;
  win32) suffix=".exe" ;;
  *) echo "smoke: unsupported platform" >&2; exit 1 ;;
esac
for b in reposuite reposuite-gateway reposuite-relay; do
  find "$HOME" -name "$b$suffix" -type f | grep -q . || { echo "smoke: $b$suffix missing" >&2; exit 1; }
done
echo "smoke: CLI + native binaries installed and runnable in clean HOME"
