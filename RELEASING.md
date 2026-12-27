# Releasing RepoSuite

Lifecycle: Development → RC → Tests → Independent Review → Approval → Publish → Smoke.

## Prepare
```bash
git checkout main && git status           # must be clean
export GATEWAY_SHA=<sha> RELAY_SHA=<sha>   # exact pins (CONTROL_SHA optional: server-side only)
bash scripts/release/prepare.sh <version>  # package.json == version, pins verified
```

## Build + test + package
```bash
bash scripts/release/build.sh      # native binaries -> packages/linux-x64/bin
node scripts/smoke-install.js      # packaging smoke (npm test)
bash scripts/release/package.sh    # tarballs + SHA256SUMS + manifest.json
bash scripts/release/verify.sh     # hashes, no secrets, metadata
```

## Owner-approved publication from a lead VM

Actions were removed under RS-NO-GITHUB-ACTIONS-58. The script defaults to
`--provenance` for a supported OIDC runner. On a plain VM explicitly select
`NPM_PROVENANCE=false` for `--no-provenance`. Never retry a failed signing
attempt automatically. VM releases lack npm build attestations.

Run only after independent review and Owner PROD approval of the exact
commit, pins and both tarball digests. Use a clean Bash session at that
commit with the verified release-artifacts directory and pins above.
Confirm both packages allow granular token writes and the token has write
access to both with the required 2FA bypass. If policy forbids token
publishing, stop. Supply NPM_TOKEN via the VM secret manager.

```bash
(
  set -euo pipefail
  set +x
  : "${NPM_TOKEN:?}" "${GATEWAY_SHA:?}" "${RELAY_SHA:?}"
  export NPM_TOKEN GATEWAY_SHA RELAY_SHA
  test "$(node -p 'require("./package.json").version')" = 0.3.0
  bash scripts/release/verify.sh
  umask 077
  NPM_CONFIG_USERCONFIG="$(mktemp)"
  export NPM_CONFIG_USERCONFIG
  trap 'rm -f "$NPM_CONFIG_USERCONFIG"' EXIT
  printf '%s\n' 'registry=https://registry.npmjs.org/' \
    '@reposuite:registry=https://registry.npmjs.org/' \
    '//registry.npmjs.org/:_authToken=${NPM_TOKEN}' > "$NPM_CONFIG_USERCONFIG"
  npm whoami
  unset DRY_RUN
  NPM_PROVENANCE=false NPM_TAG=latest bash scripts/release/publish.sh --approve
  npm view @reposuite/linux-x64@latest version dist.integrity
  npm view reposuite@latest version dist.integrity
)
```

The script requires E404 for both new versions, then sends the verified
platform tarball first and root second with `--tag latest --access public
--no-provenance --ignore-scripts`. Confirm both latest versions and compare
integrities with the reviewed bytes. On any failure inspect both packages
before further action. An error after writes does not roll them back.

For a separately approved prerelease use its own version and `NPM_TAG=beta`
(the default). Beta preserves root latest. Never publish stable 0.3.0 under
beta first because the script refuses version reuse.

## Post-publish smoke
On a clean Linux x64 host with an isolated npm prefix on PATH, run
`bash scripts/release/smoke.sh reposuite@0.3.0`. Confirm the approved commit
is tagged v0.3.0 and attach tarballs, SHA256SUMS and manifest.json to the
GitHub Release.
