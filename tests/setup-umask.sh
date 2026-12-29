#!/usr/bin/env bash
# Exercise setup's filesystem staging without a systemd user manager or daemons.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --quiet
cli="$PWD/target/debug/reposuite"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/home" "$tmp/bin" "$tmp/pkg"
cat > "$tmp/bin/systemctl" <<'SH'
#!/bin/sh
[ "$2" = restart ] && touch "$HOME/.active"
[ "$2" = stop ] && rm -f "$HOME/.active"
[ "$2" = is-active ] && { if [ -f "$HOME/.active" ]; then echo active; else echo inactive; fi; exit 0; }
exit 0
SH
chmod 755 "$tmp/bin/systemctl"
for name in reposuite-gateway reposuite-relay; do
  printf '#!/bin/sh\nexit 0\n' > "$tmp/pkg/$name"
  chmod 755 "$tmp/pkg/$name"
done
(
  umask 002
  unset XDG_DATA_HOME XDG_CONFIG_HOME XDG_RUNTIME_DIR
  export HOME="$tmp/home" PATH="$tmp/bin:$PATH" REPOSUITE_BIN="$tmp/pkg" REPOSUITE_FAULT_INJECT=start
  if "$cli" setup --quiet > "$tmp/log" 2>&1; then
    echo 'expected injected startup failure' >&2; exit 1
  fi
  grep -q 'injected service failure' "$tmp/log" || { cat "$tmp/log"; exit 1; }
  root="$HOME/.local/share/reposuite"
  for dir in "$HOME/.local" "$HOME/.local/share" "$root" "$root/gateway" "$root/gateway/store" "$root/gateway/cloud" "$root/relay" "$HOME/.reposuite" "$HOME/.reposuite/run" "$HOME/.reposuite/run/reposuite"; do
    [[ $(stat -c %a "$dir") == 700 ]] || { echo "wrong mode: $dir" >&2; exit 1; }
  done
  while IFS= read -r -d '' dir; do
    [[ $(stat -c %a "$dir") == 700 ]] || { echo "wrong mode: $dir" >&2; exit 1; }
  done < <(find "$root" -type d -print0)
)
mkdir -p "$tmp/unsafe/data" "$tmp/otherhome"
chmod 775 "$tmp/unsafe"
if HOME="$tmp/otherhome" XDG_DATA_HOME="$tmp/unsafe/data" PATH="$tmp/bin:$PATH" REPOSUITE_BIN="$tmp/pkg" "$cli" setup --quiet > "$tmp/error" 2>&1; then
  echo 'expected unsafe ancestor rejection' >&2; exit 1
fi
grep -F "$tmp/unsafe" "$tmp/error" >/dev/null
grep -F '0775' "$tmp/error" >/dev/null
grep -F "chmod go-w '$tmp/unsafe'" "$tmp/error" >/dev/null
mkdir -p "$tmp/linkhome/.local/share/reposuite" "$tmp/link-target"
chmod 755 "$tmp/link-target"
ln -s "$tmp/link-target" "$tmp/linkhome/.local/share/reposuite/gateway"
if HOME="$tmp/linkhome" XDG_DATA_HOME="$tmp/linkhome/.local/share" PATH="$tmp/bin:$PATH" REPOSUITE_BIN="$tmp/pkg" "$cli" setup --quiet > "$tmp/link-error" 2>&1; then
  echo 'expected symlinked gateway directory rejection' >&2; exit 1
fi
grep -F 'cannot open directory' "$tmp/link-error" >/dev/null
[[ $(stat -c %a "$tmp/link-target") == 755 ]] || { echo 'symlink target permissions changed' >&2; exit 1; }
echo 'setup umask 002 staging: ok (service startup injected)'
