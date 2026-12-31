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
