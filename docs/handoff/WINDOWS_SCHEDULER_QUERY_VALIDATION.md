# Windows scheduler query validation handoff

The scheduler query changes at `c69631ca807534691f726e1c2ba04bed9d4d3a1c` still need validation on an authorized non-production Windows host other than the owner PC. The implementation environment was Linux; it did not run PowerShell or the live scheduler test. No disposable task was created or cleaned up there.

On the authorized host, check out that exact revision in a clean worktree. Set `CARGO_TARGET_DIR` to a writable directory inside the worktree and `TMPDIR`, `TEMP`, and `TMP` to a writable temporary directory. Capture the complete output and exit code of each command:

```powershell
cargo test scheduler_query_runs_powershell_and_classifies_failures_by_scope -- --nocapture
cargo test scheduler_query_live_missing_and_existing_task -- --ignored --nocapture
```

The ignored test creates a uniquely named disabled task and attempts to remove it. Its cleanup guard suppresses deletion errors, and the test does not print the generated task name. Before running it, capture an appropriately scoped Task Scheduler inventory; compare it afterward, even if the test fails. Independently verify that the task created by the test is absent. If it remains, identify it positively before deleting it; do not remove unrelated tasks. Record the host authorization, inventory or task identity, cleanup evidence, complete outputs, and exit codes.

If either test exposes a failure, fix it in the implementation worktree, rerun the relevant tests on the authorized host, and commit the fix. A successful Linux classifier test alone does not validate the PowerShell query or the live scheduler integration.
