#!/usr/bin/env bash
# Isolated service-manager shim; both daemons and their health endpoints are real.
# Usage: tests/setup-real-umask.sh /path/to/gateway /path/to/relay
set -euo pipefail
[[ $# == 2 ]] || { echo "usage: $0 GATEWAY RELAY" >&2; exit 2; }
cd "$(dirname "$0")/.."
cargo build --quiet
cli="$PWD/target/debug/reposuite"
root=$(mktemp -d /tmp/t20e.XXXXXX)
cleanup() {
  if [[ -f "$root/pid" ]]; then
    kill "$(cat "$root/pid")" 2>/dev/null || true
    for _ in {1..100}; do kill -0 "$(cat "$root/pid")" 2>/dev/null || break; sleep .1; done
  fi
  rm -rf "$root"
}
trap cleanup EXIT
mkdir -m 700 "$root/home" "$root/bin" "$root/pkg"
cp "$1" "$root/pkg/reposuite-gateway"
cp "$2" "$root/pkg/reposuite-relay"
cat > "$root/bin/systemctl" <<'SH'
#!/bin/bash
case "$2" in
  is-active) if [ -f "$TEST_ROOT/pid" ] && kill -0 "$(cat "$TEST_ROOT/pid")" 2>/dev/null; then echo active; exit 0; else echo inactive; exit 3; fi ;;
  is-enabled) exit 1 ;;
  restart|start) "$HOME/.local/share/reposuite/current/bin/reposuite" supervise >"$TEST_ROOT/service.log" 2>&1 </dev/null & echo $! > "$TEST_ROOT/pid" ;;
  stop|disable) if [ -f "$TEST_ROOT/pid" ]; then kill "$(cat "$TEST_ROOT/pid")" 2>/dev/null || true; fi ;;
esac
exit 0
SH
chmod 755 "$root/bin/systemctl"
export HOME="$root/home" TEST_ROOT="$root" REPOSUITE_BIN="$root/pkg" PATH="$root/bin:$PATH"
export REPOSUITE_CLOUD_WSS=wss://127.0.0.1:1/gateway
unset XDG_DATA_HOME XDG_CONFIG_HOME XDG_RUNTIME_DIR
umask 002
"$cli" setup --quiet || { cat "$root/service.log" >&2; exit 1; }
"$cli" doctor > "$root/doctor" || true
for expected in 'reposuited active' 'relay API reachable' 'relay api.token 0600' 'cloud transport enabled'; do
  grep -F "ok  $expected" "$root/doctor" >/dev/null || { cat "$root/doctor"; exit 1; }
done
state="$HOME/.local/share/reposuite"
while IFS= read -r -d '' path; do
  mode=$(stat -c %a "$path")
  [[ "$mode" == 700 ]] || { echo "wrong directory mode $mode: $path" >&2; exit 1; }
done < <(find "$state/gateway" "$state/relay" "$HOME/.reposuite" -type d -print0)
while IFS= read -r -d '' path; do
  mode=$(stat -c %a "$path")
  [[ "$mode" == 600 ]] || { echo "wrong private file mode $mode: $path" >&2; exit 1; }
done < <(find "$state/gateway" "$state/relay" "$HOME/.reposuite" -type f -print0)
[[ $(stat -c %a "$state/gateway.env") == 600 ]]
echo 'setup umask 002: real gateway and relay healthy, cloud enabled'
