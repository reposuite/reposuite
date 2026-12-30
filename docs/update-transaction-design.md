# Update transaction

Setup, update apply and explicit binary rollback use the same transaction on
Linux and Windows. The CLI holds the runtime change lock throughout. The
service manager owns the public supervisor. The installer runs the staged
supervisor directly for the private check.

## States and transitions

1. **Active → Staged.** Check Relay sessions (unknown fails closed for a
   running installation). Create an exclusive generation under
   `versions/<release>~<id>`, including for a same-release setup. Copy both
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
4. **Proven → Quiescent.** Recheck sessions and source freshness. Only now
   stop the old service. Prepare the systemd unit pointing through current
   or the new scheduled task with its name stored in the generation. Disable
   the old Windows task before stopping it. Check the source again after
   stop, including any final writes. Other writers outside service management
   must be stopped by the operator. A changed source requires a fresh attempt.
5. **Quiescent → Committed.** The sole commit is atomic replacement of
   `current` (Linux symlink rename) or `current-version` (Windows file
   replacement). The selector resolves the bin directory, the proven store
   and on Windows the task name together. A staged public supervisor must
   match the selected generation before opening public state. No live
   migration, multi-file exchange or replay of a migration backup occurs.
6. **Committed → Serving.** Start the public supervisor with the durable
   connector and Relay home. Check public readiness and retire the disabled
   old task. Public start or cleanup failure reports the committed generation
   for repair. Never rewind after the swap, even if the start reply was lost.

## Failure and retention

Before quiescence, rejection removes only transaction-owned files. No stop
or restart is issued. A failed cutover before the selector replacement
restores service configuration and resumes the previous service if it was
running. The old binaries and database are still in place. Report failed
recovery explicitly. An abrupt installer death can leave private staging
files or a stopped service during cutover. Inspect the selector before
restarting. The lock serializes CLI changes, not machine crashes or external
service-manager commands.

The selected generation contains live data. Uninstall preserves its selector
as detached state for the next setup. Explicit rollback checks previous
worker binaries against a new copy of the **latest** store, so it cannot
silently discard writes or force a schema downgrade. Previous binaries are
retained for this command. Superseded generation stores can be removed after
successful public health. There is no installer backup or restore command.
