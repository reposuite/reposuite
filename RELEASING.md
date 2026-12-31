# Releasing RepoSuite

Lifecycle: Development → RC → Tests → Independent Review → Artifact approval → Stage → Owner approval → Smoke.

## Prepare
```bash
git checkout main && git status           # must be clean
export GATEWAY_SHA=<sha> RELAY_SHA=<sha>   # exact pins (CONTROL_SHA optional: server-side only)
bash scripts/release/prepare.sh <version>  # package.json == version, pins verified
```

## Build + test + package

Install Rust 1.93.1 with the `x86_64-unknown-linux-musl` and
`x86_64-pc-windows-gnu` targets, the MinGW x64 cross compiler, and the
Go toolchains checked by the build script. Use Windows-capable gateway
and relay commits for the pins.
```bash
bash scripts/release/build.sh      # native binaries -> packages/{linux-x64,win32-x64}/bin
node scripts/smoke-install.js      # packaging smoke (npm test)
bash scripts/release/package.sh    # tarballs + SHA256SUMS + manifest.json
bash scripts/release/verify.sh     # hashes, no secrets, metadata
```

## Stage approved artifacts

Starting with 0.3.0 all releases use npm staged publishing. Agents must never
publish directly or approve staged packages. Use npm 11.21.3 with a token
limited to **Read and write (stage only)**.

Record all three SHA256 digests in the review and retain an independent approved
copy of SHA256SUMS. Use the exact reviewed tarballs and manifest without
rebuilding or repacking. Keep the same pins exported.

```bash
cmp /path/to/approved/SHA256SUMS release-artifacts/SHA256SUMS || exit 1
NPM_TAG=latest bash scripts/release/publish.sh --approve
```

Use beta (the default) for prereleases. Prefix the staging command with
`DRY_RUN=1` to simulate uploads. The flag `--approve` confirms artifact
review only. The script rechecks SHA256 and requires explicit E404 responses
for all three versions. It runs `npm stage publish` for both platforms then entry,
waiting for each to reach staged status in `npm stage list`. Inspect staging
before retrying a failure since an upload may have succeeded.

## Owner approval and smoke test

Send the owner all three stage IDs, versions, tag, SHA256 hashes and the
[npm staging link](https://www.npmjs.com/staging). The owner manually
approves both platform packages first. Confirm availability with
`npm view @reposuite/linux-x64@<version> version` and
`npm view @reposuite/win32-x64@<version> version` before approving reposuite.

Check `npm view reposuite dist-tags` and run
`bash scripts/release/smoke.sh reposuite@<version>`. Attach the approved
tarballs, SHA256SUMS and manifest.json to the GitHub release tagged v<version>.
