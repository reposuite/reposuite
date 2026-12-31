# Windows scheduler query validation handoff

The scheduler query changes at `c69631ca807534691f726e1c2ba04bed9d4d3a1c` still need validation on an authorized non-production Windows host other than the owner PC. The implementation environment was Linux; it did not run PowerShell or the live scheduler test. No disposable task was created or cleaned up there.

On the authorized host, check out the commit containing this handoff and the live-test reporting change in a clean worktree, and record the exact revision with `git rev-parse HEAD`. Set `CARGO_TARGET_DIR` to a writable directory inside the worktree and `TMPDIR`, `TEMP`, and `TMP` to a writable temporary directory. Capture the complete output and exit code of each command:

```powershell
cargo test scheduler_query_runs_powershell_and_classifies_failures_by_scope -- --nocapture
cargo test scheduler_query_live_missing_and_existing_task -- --ignored --nocapture
```

The ignored test creates a uniquely named disabled task and attempts to remove it. The test prints its generated task name before registration and reports cleanup guard deletion errors to stderr. Capture both streams. Before running it, capture an appropriately scoped Task Scheduler inventory; compare it afterward, even if the test fails. Independently verify that the task created by the test is absent. If it remains, identify it positively before deleting it; do not remove unrelated tasks. Record the host authorization, inventory or task identity, cleanup evidence, complete outputs, and exit codes.

If either test exposes a failure, fix it in the implementation worktree, rerun the relevant tests on the authorized host, and commit the fix. A successful Linux classifier test alone does not validate the PowerShell query or the live scheduler integration.

## Linux classifier evidence (2026-12-31)

At `c48720b2ebd440b270848cfa624e8c0ef39ee33a`, the following command ran on Linux after creating `target/validation-tmp`. The Rust toolchain was installed under `/home/rseng/.cargo/bin`, which was not in the initial PATH. An initial attempt without the PATH adjustment exited 127 with `/bin/bash: line 1: cargo: command not found`.

```sh
PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" cargo test classifies_only_the_reserved_missing_status_as_absent -- --nocapture
```

The command exited 0. Complete output from a repeat invocation:

```text
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.03s
     Running unittests src/main.rs (target/debug/build/reposuite/9d5095427780c8e5/out/reposuite-9d5095427780c8e5)

running 1 test
test scheduler_query::tests::classifies_only_the_reserved_missing_status_as_absent ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.00s

     Running tests/local_debug_cli.rs (target/debug/build/reposuite/2a74ac4ff40253a5/out/local_debug_cli-2a74ac4ff40253a5)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s

     Running tests/pairing.rs (target/debug/build/reposuite/3b7520e316f27549/out/pairing-3b7520e316f27549)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.00s

     Running tests/supervisor.rs (target/debug/build/reposuite/901ebcabcd496d31/out/supervisor-901ebcabcd496d31)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s
```

No authorized Windows host was available in this run. Neither Windows command was executed, and there is no scheduler inventory or independent cleanup evidence. The Windows validation above remains outstanding.

## Continuation status (2026-12-31)

This continuation ran on Linux with no identified authorized non-production Windows host. Neither Windows command was executed; the before/after scheduler inventory and independent cleanup verification remain incomplete. No task was created on a Windows scheduler. The live test now reports its task name and cleanup guard errors to make that verification possible; these changes have not been validated on Windows.

## Implementation run status (2026-12-31)

This run checked out `d5a0150a7061c6fad19fa03b61d39387b5fd78ab` on Linux. No authorized non-production Windows host was identified, so neither `scheduler_query_runs_powershell_and_classifies_failures_by_scope` nor `scheduler_query_live_missing_and_existing_task` was run. The before/after scheduler inventories and independent verification of the disposable task's absence are also blocked. No Windows task was created by this run. The host authorization, Windows command output and exit codes, inventories, and cleanup evidence are still required as described above.

The Linux classifier was rerun at that revision with writable target and temporary directories:

```sh
PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" TEMP="$PWD/target/validation-tmp" TMP="$PWD/target/validation-tmp" cargo test classifies_only_the_reserved_missing_status_as_absent -- --nocapture
```

It exited 0: the classifier test passed, with no failures; the other test binaries had no matching tests. This does not establish Windows behavior.

## Implementation run at a915bf6 (2026-12-31)

This run started from clean revision `a915bf62aa05c9a13b489a610993f9b9ad13b5e6` on Linux. No authorized non-production Windows host other than the owner PC or authorization evidence was identified in the provided context. Consequently neither Windows command above was run, and there are no Windows command outputs or exit codes, scheduler inventories, task identity, or independent cleanup verification for this run. No Windows scheduler task was created by this run. Windows validation remains blocked until an authorized host is available.

The following Linux command used writable worktree-local target and temporary directories:

```sh
PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" TEMP="$PWD/target/validation-tmp" TMP="$PWD/target/validation-tmp" cargo test classifies_only_the_reserved_missing_status_as_absent -- --nocapture
```

It exited 0: the classifier test passed (1 passed, 0 failed), and the three integration test binaries had no matching tests. This result does not validate the Windows PowerShell query or live scheduler integration. No code change was made because no relevant failure was observed.

## Linux classifier at e4a960b (2026-12-31)

A clean checkout of `e4a960b6c85d6c5e762e745bab24fb2c2c9d007d` was tested on Linux with writable worktree-local target and temporary directories. The command and complete combined output follow; its exit code was 0.

```sh
PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" TEMP="$PWD/target/validation-tmp" TMP="$PWD/target/validation-tmp" cargo test classifies_only_the_reserved_missing_status_as_absent -- --nocapture
```

```text
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
   Compiling unicode-ident v1.0.27
   Compiling stable_deref_trait v1.2.1
   Compiling litemap v0.8.3
   Compiling utf_types v1.0.0
   Compiling writeable v0.6.4
   Compiling version_check v0.9.5
   Compiling zerocopy v0.8.66
   Compiling icu_normalizer_data v2.4.0
   Compiling icu_properties_data v2.4.0
   Compiling smallvec v1.16.7
   Compiling find-msvc-tools v0.1.18
   Compiling cfg-if v1.0.5
   Compiling shlex v2.0.1
   Compiling once_cell v1.21.4
   Compiling vcpkg v0.2.15
   Compiling pkg-config v0.3.34
   Compiling serde_core v1.0.229
   Compiling zmij v1.0.23
   Compiling cc v1.15.0
   Compiling libc v0.2.191
   Compiling percent-encoding v2.3.2
   Compiling serde_json v1.0.154
   Compiling memchr v2.8.3
   Compiling fallible-iterator v0.3.0
   Compiling utf8_iter v1.1.0
   Compiling ahash v0.8.17
   Compiling itoa v1.0.18
   Compiling form_urlencoded v1.2.3
   Compiling fallible-streaming-iterator v0.1.9
   Compiling bitflags v2.13.2
   Compiling syn v3.0.9
   Compiling hostname v0.4.2
   Compiling libsqlite3-sys v0.30.1
   Compiling synstructure v0.14.0
   Compiling zerovec-derive v0.11.7
   Compiling displaydoc v0.2.7
   Compiling zerofrom-derive v0.1.8
   Compiling yoke-derive v0.8.4
   Compiling hashbrown v0.14.5
   Compiling zerofrom v0.1.8
   Compiling yoke v0.8.4
   Compiling zerovec v0.11.9
   Compiling zerotrie v0.2.5
   Compiling hashlink v0.9.1
   Compiling tinystr v0.8.5
   Compiling potential_utf v0.1.6
   Compiling icu_collections v2.4.0
   Compiling icu_locale_core v2.4.0
   Compiling icu_provider v2.4.0
   Compiling icu_normalizer v2.4.0
   Compiling icu_properties v2.4.0
   Compiling idna_adapter v1.2.2
   Compiling idna v1.1.0
   Compiling url v2.5.9
   Compiling rusqlite v0.32.1
   Compiling reposuite v0.4.0 (/home/rseng/eng-contour/ws/worktrees/runs/prj_8de52e02e7c8d46de57250229beb0541/run-905ebc23b5e35d1d62e2d12cc34479b4)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 8.47s
     Running unittests src/main.rs (target/debug/build/reposuite/9d5095427780c8e5/out/reposuite-9d5095427780c8e5)

running 1 test
test scheduler_query::tests::classifies_only_the_reserved_missing_status_as_absent ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.00s

     Running tests/local_debug_cli.rs (target/debug/build/reposuite/2a74ac4ff40253a5/out/local_debug_cli-2a74ac4ff40253a5)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s

     Running tests/pairing.rs (target/debug/build/reposuite/3b7520e316f27549/out/pairing-3b7520e316f27549)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.00s

     Running tests/supervisor.rs (target/debug/build/reposuite/901ebcabcd496d31/out/supervisor-901ebcabcd496d31)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s

```

The Windows tests, scheduler inventories, and independent cleanup verification remain outstanding; no authorized Windows host was identified and no Windows task was created in this run. This Linux result does not establish Windows correctness.

## Implementation run at df1e9bf (2026-12-31)

This run checked out `df1e9bf95786a07994284869522f9482bd86a803` on Linux. The supplied context identified no authorized non-production Windows host other than the owner PC or evidence of authorization. Both Windows commands remain unrun, so their output and exit codes, the before/after scheduler inventories, the disposable task identity, and independent cleanup verification are unavailable. No Windows task was created by this run. Windows validation remains blocked; no new test was run and no code behavior was changed.

## Implementation run at dfe90d4 (2026-12-31)

This run checked out clean revision `dfe90d49b6c51afbbfde3440ee1040d6a97d0d62` on Linux (`devin-box`). The supplied context identifies no authorized non-production Windows host other than the owner PC, and provides no authorization or host identity for an eligible Windows machine. Therefore neither of the following required commands was run:

```powershell
cargo test scheduler_query_runs_powershell_and_classifies_failures_by_scope -- --nocapture
cargo test scheduler_query_live_missing_and_existing_task -- --ignored --nocapture
```

For both commands, Windows output and exit codes are unavailable. The Windows environment settings, before and after scheduler inventories, printed disposable task identity, and independent observation of its absence are also unavailable. No Windows task was created by this run. No tests were run and no code was changed; Windows validation remains blocked pending access to an explicitly authorized eligible host.

## Implementation run at 744740d (2026-12-31)

This run checked out clean revision `744740d0887d7cf78ce6fdbfc77d66d045cae60d` on Linux host `devin-box`. The supplied context identifies no explicitly authorized non-production Windows host other than the owner PC; neither an eligible Windows host identity nor its authorization was supplied. The two required Windows commands above were not run. Their complete stdout, stderr and exit codes are unavailable, as are Windows environment settings, before and after scheduler inventories, the printed disposable task identity, and an independent absence check. No Windows task was created in this run. Windows validation remains blocked until an eligible authorized host is available.

The following Linux command used writable worktree-local target and temporary directories. Its combined stdout and stderr follow in full; the exit code was 0. This exercises the classifier and Unix termination handling, not the Windows PowerShell query or live integration.

```sh
mkdir -p target/validation-tmp && set -o pipefail && PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" TEMP="$PWD/target/validation-tmp" TMP="$PWD/target/validation-tmp" cargo test scheduler_query -- --nocapture 2>&1 | tee target/validation-tmp/scheduler-query-output.txt
```

```text
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
   Compiling unicode-ident v1.0.27
   Compiling stable_deref_trait v1.2.1
   Compiling utf_types v1.0.0
   Compiling writeable v0.6.4
   Compiling litemap v0.8.3
   Compiling zerocopy v0.8.66
   Compiling icu_normalizer_data v2.4.0
   Compiling icu_properties_data v2.4.0
   Compiling version_check v0.9.5
   Compiling cfg-if v1.0.5
   Compiling shlex v2.0.1
   Compiling smallvec v1.16.7
   Compiling find-msvc-tools v0.1.18
   Compiling vcpkg v0.2.15
   Compiling pkg-config v0.3.34
   Compiling once_cell v1.21.4
   Compiling serde_core v1.0.229
   Compiling libc v0.2.191
   Compiling cc v1.15.0
   Compiling utf8_iter v1.1.0
   Compiling zmij v1.0.23
   Compiling percent-encoding v2.3.2
   Compiling serde_json v1.0.154
   Compiling fallible-iterator v0.3.0
   Compiling itoa v1.0.18
   Compiling fallible-streaming-iterator v0.1.9
   Compiling ahash v0.8.17
   Compiling form_urlencoded v1.2.3
   Compiling bitflags v2.13.2
   Compiling memchr v2.8.3
   Compiling syn v3.0.9
   Compiling libsqlite3-sys v0.30.1
   Compiling hostname v0.4.2
   Compiling synstructure v0.14.0
   Compiling zerofrom-derive v0.1.8
   Compiling yoke-derive v0.8.4
   Compiling zerovec-derive v0.11.7
   Compiling displaydoc v0.2.7
   Compiling zerofrom v0.1.8
   Compiling yoke v0.8.4
   Compiling zerotrie v0.2.5
   Compiling zerovec v0.11.9
   Compiling hashbrown v0.14.5
   Compiling tinystr v0.8.5
   Compiling potential_utf v0.1.6
   Compiling hashlink v0.9.1
   Compiling icu_collections v2.4.0
   Compiling icu_locale_core v2.4.0
   Compiling icu_provider v2.4.0
   Compiling icu_normalizer v2.4.0
   Compiling icu_properties v2.4.0
   Compiling idna_adapter v1.2.2
   Compiling idna v1.1.0
   Compiling url v2.5.9
   Compiling rusqlite v0.32.1
   Compiling reposuite v0.4.0 (/home/rseng/eng-contour/ws/worktrees/runs/prj_8de52e02e7c8d46de57250229beb0541/run-bdda8b80dc07215fc52c943aae4590e7)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 11.94s
     Running unittests src/main.rs (target/debug/build/reposuite/9d5095427780c8e5/out/reposuite-9d5095427780c8e5)

running 2 tests
test scheduler_query::tests::terminated_query_is_an_error ... ok
test scheduler_query::tests::classifies_only_the_reserved_missing_status_as_absent ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.00s

     Running tests/local_debug_cli.rs (target/debug/build/reposuite/2a74ac4ff40253a5/out/local_debug_cli-2a74ac4ff40253a5)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s

     Running tests/pairing.rs (target/debug/build/reposuite/3b7520e316f27549/out/pairing-3b7520e316f27549)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.00s

     Running tests/supervisor.rs (target/debug/build/reposuite/901ebcabcd496d31/out/supervisor-901ebcabcd496d31)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s

```

## Implementation run at ad2c0fb (2026-12-31)

This run checked out clean revision `ad2c0fbf50d9793a2846a14cd642ad1d89bc0a03` on Linux host `devin-box` (`x86_64-unknown-linux-gnu`). The supplied context identifies no explicitly authorized non-production Windows host other than the owner PC. Neither required Windows command was run. Windows host authorization and environment, complete stdout and stderr and native exit codes for both commands, before and after scheduler inventories, the printed disposable task name, and an independent query establishing its absence remain unavailable. No Windows task was created in this run. Validation remains blocked until an explicitly authorized eligible Windows host is accessible.

The portable Linux test below used worktree-local writable target and temporary directories. It exited 0; the complete combined stdout and stderr follow. This exercises the classifier and Unix termination handling; it does not establish Windows PowerShell or scheduler integration correctness. The toolchain was `rustc 1.101.0 (4fe83d837 2026-12-22)`, host `x86_64-unknown-linux-gnu`, LLVM 23.1.8, and `cargo 1.101.0 (6b5fa4792 2026-12-16)`. The checked-out `Cargo.lock` SHA-256 was `a583133ce601c039deb20beed18e671709fb4c3ac42a93f2d48a99114732809b`; the actual compiled dependency versions are listed in the output. No cause is inferred for discrepancies with other environments.

```sh
mkdir -p target/validation-tmp && set -o pipefail && PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" TEMP="$PWD/target/validation-tmp" TMP="$PWD/target/validation-tmp" cargo test scheduler_query -- --nocapture 2>&1 | tee target/validation-tmp/scheduler-query-output.txt
```

```text
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
   Compiling unicode-ident v1.0.27
   Compiling stable_deref_trait v1.2.1
   Compiling utf_types v1.0.0
   Compiling writeable v0.6.4
   Compiling litemap v0.8.3
   Compiling icu_normalizer_data v2.4.0
   Compiling version_check v0.9.5
   Compiling icu_properties_data v2.4.0
   Compiling zerocopy v0.8.66
   Compiling cfg-if v1.0.5
   Compiling find-msvc-tools v0.1.18
   Compiling shlex v2.0.1
   Compiling smallvec v1.16.7
   Compiling once_cell v1.21.4
   Compiling vcpkg v0.2.15
   Compiling pkg-config v0.3.34
   Compiling libc v0.2.191
   Compiling cc v1.15.0
   Compiling serde_core v1.0.229
   Compiling utf8_iter v1.1.0
   Compiling zmij v1.0.23
   Compiling percent-encoding v2.3.2
   Compiling serde_json v1.0.154
   Compiling ahash v0.8.17
   Compiling fallible-streaming-iterator v0.1.9
   Compiling bitflags v2.13.2
   Compiling itoa v1.0.18
   Compiling form_urlencoded v1.2.3
   Compiling memchr v2.8.3
   Compiling fallible-iterator v0.3.0
   Compiling syn v3.0.9
   Compiling hostname v0.4.2
   Compiling libsqlite3-sys v0.30.1
   Compiling synstructure v0.14.0
   Compiling zerofrom-derive v0.1.8
   Compiling yoke-derive v0.8.4
   Compiling zerovec-derive v0.11.7
   Compiling displaydoc v0.2.7
   Compiling zerofrom v0.1.8
   Compiling yoke v0.8.4
   Compiling hashbrown v0.14.5
   Compiling zerotrie v0.2.5
   Compiling zerovec v0.11.9
   Compiling hashlink v0.9.1
   Compiling tinystr v0.8.5
   Compiling potential_utf v0.1.6
   Compiling icu_collections v2.4.0
   Compiling icu_locale_core v2.4.0
   Compiling icu_provider v2.4.0
   Compiling icu_normalizer v2.4.0
   Compiling icu_properties v2.4.0
   Compiling idna_adapter v1.2.2
   Compiling idna v1.1.0
   Compiling url v2.5.9
   Compiling rusqlite v0.32.1
   Compiling reposuite v0.4.0 (/home/rseng/eng-contour/ws/worktrees/runs/prj_8de52e02e7c8d46de57250229beb0541/run-f267d20220dfa12db54047f4de18b3ee)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 13.52s
     Running unittests src/main.rs (target/debug/build/reposuite/9d5095427780c8e5/out/reposuite-9d5095427780c8e5)

running 2 tests
test scheduler_query::tests::terminated_query_is_an_error ... ok
test scheduler_query::tests::classifies_only_the_reserved_missing_status_as_absent ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.00s

     Running tests/local_debug_cli.rs (target/debug/build/reposuite/2a74ac4ff40253a5/out/local_debug_cli-2a74ac4ff40253a5)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s

     Running tests/pairing.rs (target/debug/build/reposuite/3b7520e316f27549/out/pairing-3b7520e316f27549)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.00s

     Running tests/supervisor.rs (target/debug/build/reposuite/901ebcabcd496d31/out/supervisor-901ebcabcd496d31)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s

```

## Implementation run at d23676c (2026-12-31)

This run started from clean chain head `d23676c5288abafb948d85f86295f5be7a286e8e` on Linux host `devin-box`. The supplied context identifies no accessible, authorized non-production Windows host other than the excluded owner PC. No eligible Windows host identity or authorization could be established from the supplied context.

Both required Windows tests, `scheduler_query_runs_powershell_and_classifies_failures_by_scope` and `scheduler_query_live_missing_and_existing_task`, are blocked and were not run. The exact tested Windows revision and environment, complete stdout and stderr and exit codes for both tests, before and after scheduler inventories and their comparison, printed disposable task name, and independent exact-name absence verification are all unavailable. No Windows task was created by this run. No tests were run and no code was changed. Windows validation remains outstanding until access and authorization for an eligible native Windows host are established.

## Implementation run at 7974601 (2026-12-31)

This run started from clean revision `7974601b5943815e4b389bcce60df49e9451ab00` on Linux host `devin-box`. The supplied context identifies no accessible, explicitly authorized non-production native Windows host other than the excluded owner PC. Eligible host identity and authorization, Windows checkout and revision, Rust and Cargo versions, and writable target and temporary directories therefore could not be established.

Neither required Windows command was run. Their complete stdout, stderr, and exit codes, the before and after scheduler inventories and comparison, the disposable task name and path, and an independent exact-name absence check are unavailable. No Windows task was created by this run. Windows validation remains blocked and the review finding remains unresolved. No production code was changed because no Windows failure was observed.

The following portable Linux test ran with worktree-local writable target and temporary directories, using `rustc 1.101.0 (4fe83d837 2026-12-22)` and `cargo 1.101.0 (6b5fa4792 2026-12-16)`. It exited 0; its complete combined stdout and stderr follow. This result does not validate the Windows PowerShell query or scheduler integration.

```sh
mkdir -p target/validation-tmp && set -o pipefail && PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" TEMP="$PWD/target/validation-tmp" TMP="$PWD/target/validation-tmp" cargo test scheduler_query -- --nocapture 2>&1 | tee target/validation-tmp/scheduler-query-output.txt
```

```text
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
   Compiling unicode-ident v1.0.27
   Compiling stable_deref_trait v1.2.1
   Compiling writeable v0.6.4
   Compiling utf_types v1.0.0
   Compiling litemap v0.8.3
   Compiling version_check v0.9.5
   Compiling zerocopy v0.8.66
   Compiling icu_normalizer_data v2.4.0
   Compiling icu_properties_data v2.4.0
   Compiling smallvec v1.16.7
   Compiling cfg-if v1.0.5
   Compiling find-msvc-tools v0.1.18
   Compiling shlex v2.0.1
   Compiling once_cell v1.21.4
   Compiling vcpkg v0.2.15
   Compiling pkg-config v0.3.34
   Compiling serde_core v1.0.229
   Compiling cc v1.15.0
   Compiling zmij v1.0.23
   Compiling libc v0.2.191
   Compiling utf8_iter v1.1.0
   Compiling percent-encoding v2.3.2
   Compiling serde_json v1.0.154
   Compiling memchr v2.8.3
   Compiling bitflags v2.13.2
   Compiling itoa v1.0.18
   Compiling ahash v0.8.17
   Compiling form_urlencoded v1.2.3
   Compiling fallible-streaming-iterator v0.1.9
   Compiling fallible-iterator v0.3.0
   Compiling syn v3.0.9
   Compiling libsqlite3-sys v0.30.1
   Compiling hostname v0.4.2
   Compiling synstructure v0.14.0
   Compiling zerovec-derive v0.11.7
   Compiling displaydoc v0.2.7
   Compiling zerofrom-derive v0.1.8
   Compiling yoke-derive v0.8.4
   Compiling zerofrom v0.1.8
   Compiling yoke v0.8.4
   Compiling zerovec v0.11.9
   Compiling zerotrie v0.2.5
   Compiling hashbrown v0.14.5
   Compiling tinystr v0.8.5
   Compiling potential_utf v0.1.6
   Compiling icu_collections v2.4.0
   Compiling hashlink v0.9.1
   Compiling icu_locale_core v2.4.0
   Compiling icu_provider v2.4.0
   Compiling icu_normalizer v2.4.0
   Compiling icu_properties v2.4.0
   Compiling idna_adapter v1.2.2
   Compiling idna v1.1.0
   Compiling url v2.5.9
   Compiling rusqlite v0.32.1
   Compiling reposuite v0.4.0 (/home/rseng/eng-contour/ws/worktrees/runs/prj_8de52e02e7c8d46de57250229beb0541/run-3506a6ed6586c6fef63856ec70fc7329)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 9.71s
     Running unittests src/main.rs (target/debug/build/reposuite/9d5095427780c8e5/out/reposuite-9d5095427780c8e5)

running 2 tests
test scheduler_query::tests::classifies_only_the_reserved_missing_status_as_absent ... ok
test scheduler_query::tests::terminated_query_is_an_error ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.00s

     Running tests/local_debug_cli.rs (target/debug/build/reposuite/2a74ac4ff40253a5/out/local_debug_cli-2a74ac4ff40253a5)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s

     Running tests/pairing.rs (target/debug/build/reposuite/3b7520e316f27549/out/pairing-3b7520e316f27549)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.00s

     Running tests/supervisor.rs (target/debug/build/reposuite/901ebcabcd496d31/out/supervisor-901ebcabcd496d31)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s

```

## Implementation run at 9f95350 (2026-12-31)

This run checked out clean revision `9f95350ca4564733a9e446dbb3301467ba50dbb7` on Linux host `devin-box`. The supplied context identifies no accessible, explicitly authorized non-production native Windows host other than the excluded owner PC. Both required Windows tests remain blocked and were not run. Their Windows stdout, stderr and exit codes, before and after scheduler inventories and comparison, disposable task identity, and independent exact-name absence check are unavailable. No Windows task was created by this run. No production code was changed; Windows validation remains outstanding.

The portable test below ran with worktree-local writable target and temporary directories using `rustc 1.101.0 (4fe83d837 2026-12-22)` and `cargo 1.101.0 (6b5fa4792 2026-12-16)` on `x86_64-unknown-linux-gnu`. Its exit code was 0. Complete combined stdout and stderr follow; this does not validate Windows PowerShell or scheduler integration.

```sh
mkdir -p target/validation-tmp && set -o pipefail && PATH="/home/rseng/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/target/validation-tmp" TEMP="$PWD/target/validation-tmp" TMP="$PWD/target/validation-tmp" cargo test scheduler_query -- --nocapture 2>&1 | tee target/validation-tmp/scheduler-query-output.txt
```

```text
   Compiling proc-macro2 v1.0.107
   Compiling unicode-ident v1.0.27
   Compiling quote v1.0.47
   Compiling stable_deref_trait v1.2.1
   Compiling litemap v0.8.3
   Compiling writeable v0.6.4
   Compiling utf_types v1.0.0
   Compiling version_check v0.9.5
   Compiling icu_normalizer_data v2.4.0
   Compiling icu_properties_data v2.4.0
   Compiling zerocopy v0.8.66
   Compiling shlex v2.0.1
   Compiling cfg-if v1.0.5
   Compiling smallvec v1.16.7
   Compiling find-msvc-tools v0.1.18
   Compiling vcpkg v0.2.15
   Compiling pkg-config v0.3.34
   Compiling once_cell v1.21.4
   Compiling serde_core v1.0.229
   Compiling cc v1.15.0
   Compiling utf8_iter v1.1.0
   Compiling zmij v1.0.23
   Compiling libc v0.2.191
   Compiling percent-encoding v2.3.2
   Compiling serde_json v1.0.154
   Compiling fallible-iterator v0.3.0
   Compiling ahash v0.8.17
   Compiling fallible-streaming-iterator v0.1.9
   Compiling bitflags v2.13.2
   Compiling memchr v2.8.3
   Compiling form_urlencoded v1.2.3
   Compiling itoa v1.0.18
   Compiling syn v3.0.9
   Compiling libsqlite3-sys v0.30.1
   Compiling hostname v0.4.2
   Compiling synstructure v0.14.0
   Compiling zerovec-derive v0.11.7
   Compiling displaydoc v0.2.7
   Compiling zerofrom-derive v0.1.8
   Compiling yoke-derive v0.8.4
   Compiling zerofrom v0.1.8
   Compiling yoke v0.8.4
   Compiling zerovec v0.11.9
   Compiling zerotrie v0.2.5
   Compiling hashbrown v0.14.5
   Compiling tinystr v0.8.5
   Compiling potential_utf v0.1.6
   Compiling icu_collections v2.4.0
   Compiling icu_locale_core v2.4.0
   Compiling hashlink v0.9.1
   Compiling icu_provider v2.4.0
   Compiling icu_normalizer v2.4.0
   Compiling icu_properties v2.4.0
   Compiling idna_adapter v1.2.2
   Compiling idna v1.1.0
   Compiling url v2.5.9
   Compiling rusqlite v0.32.1
   Compiling reposuite v0.4.0 (/home/rseng/eng-contour/ws/worktrees/runs/prj_8de52e02e7c8d46de57250229beb0541/run-88f577f090b81128671261b2712b274d)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 9.54s
     Running unittests src/main.rs (target/debug/build/reposuite/9d5095427780c8e5/out/reposuite-9d5095427780c8e5)

running 2 tests
test scheduler_query::tests::terminated_query_is_an_error ... ok
test scheduler_query::tests::classifies_only_the_reserved_missing_status_as_absent ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.00s

     Running tests/local_debug_cli.rs (target/debug/build/reposuite/2a74ac4ff40253a5/out/local_debug_cli-2a74ac4ff40253a5)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s

     Running tests/pairing.rs (target/debug/build/reposuite/3b7520e316f27549/out/pairing-3b7520e316f27549)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.00s

     Running tests/supervisor.rs (target/debug/build/reposuite/901ebcabcd496d31/out/supervisor-901ebcabcd496d31)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s

```
