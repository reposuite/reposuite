#!/usr/bin/env bash
# Staged only. Agents must never publish directly or approve on npm.
# --approve confirms artifact review only.
set -euo pipefail
[ "${1:-}" = "--approve" ] || { echo "publish: pass --approve after review" >&2; exit 1; }
TAG="${NPM_TAG:-beta}"
case "$TAG" in beta|latest) ;; *) echo "publish: invalid dist-tag $TAG" >&2; exit 1;; esac
V=$(node -p 'require("./package.json").version')
case "$V" in
  *-*)
    [ "$TAG" = beta ] || { echo "publish: prerelease $V may only use dist-tag beta" >&2; exit 1; } ;;
esac
ART="$PWD/release-artifacts"
ENTRY="$ART/reposuite-$V.tgz"
PLAT="$ART/reposuite-linux-x64-$V.tgz"
WIN="$ART/reposuite-win32-x64-$V.tgz"
for t in "$ENTRY" "$PLAT" "$WIN"; do
  [ -f "$t" ] || { echo "publish: expected tarball missing: $t" >&2; exit 1; }
done

# Artifact gate runs immediately before any publish.
"$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/verify.sh"

TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT

# registry_absent <spec>: returns 0 only on an explicit registry E404.
# Any other failure (network, auth, registry error) aborts — absence is
# never inferred from a generic error.
registry_absent() {
  local spec="$1" out="$TMP/view.json" err="$TMP/view.err"
  if npm view "$spec" version --json >"$out" 2>"$err"; then
    echo "publish: $spec already exists on npm — refusing to proceed" >&2
    return 1
  fi
  python3 - "$out" <<'PY'
import json, sys
try:
    doc = json.loads(open(sys.argv[1]).read())
except Exception:
    doc = {}
err = doc.get("error") if isinstance(doc, dict) else None
code = (err or {}).get("code") or doc.get("code")
if code != "E404":
    print("publish: registry check failed without E404 — aborting", file=sys.stderr)
    sys.exit(1)
PY
}

registry_absent "reposuite@$V"
registry_absent "@reposuite/linux-x64@$V"
registry_absent "@reposuite/win32-x64@$V"

DRY=()
[ -z "${DRY_RUN:-}" ] || DRY=(--dry-run)

stage_package() {
  local name=$1 tarball=$2 result attempt
  npm stage publish "$tarball" --tag "$TAG" --access public --ignore-scripts "${DRY[@]}" || return 1
  [ -z "${DRY_RUN:-}" ] || return 0

  echo "Review $name@$V at https://www.npmjs.com/staging"
  for attempt in {1..30}; do
    npm stage list "$name" --json > "$TMP/list.json" || return 1
    result=$(python3 - "$TMP/list.json" "$name" "$V" "$TAG" <<'PY'
import json, sys
path, name, version, tag = sys.argv[1:]
matches = [row for row in json.load(open(path))
           if (row["packageName"], row["version"], row["tag"]) == (name, version, tag)]
if matches:
    row, = matches
    if row["status"] == "staged" and row["id"]:
        print(row["id"])
    elif row["status"] != "validating":
        sys.exit(f"Unexpected stage record: {row}")
PY
    ) || return 1
    if [ -n "$result" ]; then
      echo "Staged $name@$V ($TAG) — stage ID $result"
      return 0
    fi
    sleep 2
  done
  echo "Could not confirm staging of $name@$V — inspect npm before retrying" >&2
  return 1
}

# The owner must also approve the platform first so the dependency resolves.
stage_package @reposuite/linux-x64 "$PLAT"
if ! stage_package @reposuite/win32-x64 "$WIN"; then
  echo "Windows step failed after Linux step — check https://www.npmjs.com/staging before retrying" >&2
  exit 1
fi
if ! stage_package reposuite "$ENTRY"; then
  echo "Entry step failed after platform step — check https://www.npmjs.com/staging before retrying" >&2
  exit 1
fi
echo "${DRY_RUN:+Dry run of }staging complete for $V ($TAG)"
