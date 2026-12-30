# Update transaction

Setup, update apply and explicit binary rollback use the same transaction on
Linux and Windows. The CLI holds the runtime change lock throughout. The
service manager owns the public supervisor. The installer runs the staged
supervisor directly for the private check.

## States and transitions

1. **Active → Staged.** Check Relay sessions (unknown fails closed for a
   running installation). Create an exclusive generation under
   `versions/.stage-<release>~<id>`, including for a same-release setup. Copy both
   workers and the supervisor. Leave the selected generation, config, service
   definition and all public endpoints alone.
2. **Staged → Isolated.** Open the selected host.sqlite3 read-only, record
   SQLite data_version and take a consistent SQLite online backup into a
   private check directory. This includes committed WAL pages. Keep the same
   connection for change detection. An empty installation gets an empty
   private store. The initial source for an installation without a generation
   is gateway/store. Never copy a connector, socket, lock, or Relay home.
3. **Isolated → Proven.** Run `supervise-check` from the new bin directory.
   Both workers get cleared environments, disposable homes, a private socket
   and a fresh Relay endpoint. Only the copy is passed as --data-dir.
   An absent REPOSUITE_CLOUD_WSS disables Gateway transport. No gateway.env,
   cloud credentials or inherited Control settings enter the check. Require
   offline, unpaired Gateway status and authenticated Relay readiness. Stop
   and reap the check, move its store into the generation and discard the
   rest. The old public service still owns its socket and identity. This
   fence uses the trusted packaged workers' configuration contract. It is
   not a sandbox for arbitrary hostile programs.
4. **Proven → Prepared.** Recheck sessions and source freshness. Flush
   every file in the generation, including the supervisor, workers, previous
   version, task marker, SQLite files and any sidecars. Linux syncs directories
   bottom up and syncs the parent after each rename. Windows flushes files
   through write handles and publishes the tree with a write-through move.
   The published directory is `versions/<release>~<id>` on both platforms.
   Persist the candidate slot and recovery data in `.update-pending` before
   changing public services.
5. **Prepared → Quiescent.** Arm boot recovery before stopping the old
   writers. Publish the shared unit or task XML and any missing config
   via synced temporary files and atomic replacement. Preserve existing
   configuration. Linux syncs systemd enablement. Windows verifies task
   registration before disabling the old task. Hold the Windows supervisor
   lock and exclusive handles to the old worker images through publication.
   Recheck the source connection after shutdown. The operator must stop
   any writers outside service management.
6. **Quiescent → Committed.** Replace the selector and complete the durability
   barrier. Linux syncs the parent of `current` after renaming the symlink.
   Windows moves a flushed `current-version` file with write-through. A
   visible rename with a failed barrier leaves both generations and the
   journal intact. Never unwind a visible new selector.
7. **Committed → Serving.** Disarm recovery and clear the journal. Only now
   request public start. A racing Linux supervisor checks the selected
   executable and syncs the selector directory itself before spawning.
   A scheduled candidate encountering a journal must acquire the installer
   lock and complete recovery before taking the supervisor lock. Unselected
   tasks cannot admit workers. After both public health probes pass, persist
   a `healthy` receipt in the generation before retiring the old task and
   deleting any superseded generation store. A public start or cleanup
   failure never rewinds the selector.

## Boot recovery

The CLI replays the journal under the runtime lock before the next service
change. Boot recovery uses the same code. The selector is the sole decision
record. If the candidate won, complete the barrier and keep it selected.
Otherwise restore the previous service. Recovery can itself be interrupted
and retried.

* On Linux an independent `reposuite-recover.service` points at the staged
  CLI directly. Its unit and link under `default.target.wants` are durable
  before the first legacy disable. The journal contains the original config,
  unit contents, enablement and activity. Replay atomically repairs the files,
  reloads systemd, reinstates enablement and starts the old services. The
  recovery unit needs neither the shared service file nor its environment.
* On Windows the journal names the old task, probe and candidate before
  registration. The new task doubles as the boot or logon recovery trigger.
  Its private XML is flushed before registration. An unattended installation
  requires a working S4U replacement. If the old selector survived, re-enable
  and start the old task before removing the candidate. This relies on Task
  Scheduler retaining a successfully registered and queried task.

A crash before recovery is armed leaves the old service intact. An interrupted
transaction can leave private scratch files, an unused generation, a disabled
probe or a superseded store. They do not authorize public admission.

The selected generation contains live data. Uninstall preserves its selector
as detached state for the next setup. Explicit rollback checks previous
worker binaries against a new copy of the **latest** store, so it cannot
silently discard writes or force a schema downgrade. Previous binaries are
retained for this command. Superseded generation stores can be removed after
successful public health. There is no installer backup or restore command.

## Crash tests

Run `cargo build --locked` and `python3 tests/crash-update.py` on Linux
with strace syscall injection. The test traces the order of syncs, kills
the installer at filesystem and systemctl boundaries, exercises interrupted
replay, and starts the enabled commands with fixture workers to check both
APIs. `cargo test --locked --test task_crash -- --nocapture` runs the
Windows transaction and recovery code against a filesystem scheduler shim
on Unix. These tests model process death. Native Task Scheduler, real
systemd boot and storage power loss require separate platform tests.
