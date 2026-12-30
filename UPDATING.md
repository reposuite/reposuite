# Updating RepoSuite

```bash
reposuite update check
npm update -g reposuite
reposuite update apply
```

Setup and updates defer while Relay has active sessions. If an update reports
unknown session state, check `reposuite status` and restore Relay connectivity
before retrying. Stop independent database writers before updating.

The installer stages new binaries, takes a private SQLite snapshot including
committed WAL pages, and checks both workers with cloud transport disabled.
The old service stays online during this check. Allow space for a full store
copy and the candidate's migration work. If the check fails, the old runtime
and store remain selected. If the store changes during the check, retry when
the service is idle.

After readiness, **writes pause briefly** while the installer stops the old
service, locks and rechecks the source database, switches generations and
starts the selected service. Retry requests that failed during this pause.
If the database changed before the switch, the installer restores the
previous runtime. Retry the update when idle.

If the CLI reports a **committed** generation, check `reposuite status` and
`reposuite doctor`.
Repair that generation before resuming work. A public client may already have
written data. On Linux inspect `journalctl --user -u reposuited.service`.
If the CLI warns that the superseded store changed, preserve the reported
directory. Writes to that old store after the switch are not merged into
the selected store.

If the installer is interrupted during the switch, the next user service
startup or Windows boot or logon trigger recovers the selected runtime.
`reposuite start` also checks for an interrupted switch before starting.
Leave the generation directories and pending update file in place.

## State and rollback

The installation root is `${XDG_DATA_HOME:-$HOME/.local/share}/reposuite` on
Linux and `%LOCALAPPDATA%\reposuite` on Windows. **Keep the selected version
directory. It contains live data.** Linux resolves the database through
`current/store/host.sqlite3`. Windows reads the generation name from
`current-version` and uses `versions\<generation>\store\host.sqlite3`.
The first update from the previous layout reads `gateway/store`. That
directory no longer receives writes after the swap. The durable connector
and Relay home stay outside the generation.

```bash
reposuite rollback         # test previous workers against a copy of current data
reposuite uninstall        # remove service and preserve state for setup
reposuite purge-state      # permanently remove owned state
```

Rollback fails safely if the previous workers cannot open the current schema.
The [transaction design](docs/update-transaction-design.md) describes the
commit boundary and failure handling.

## Windows service mode

Setup and updates check the effective administrator token and exercise a
temporary S4U task. A successful probe selects an unattended boot trigger.
Without S4U, new installations use interactive logon. An existing unattended
installation keeps its old task if the replacement cannot run at boot.
`reposuite doctor` reports the mode. The staged task checks the activation marker before it can
start public workers. If retiring a disabled old task fails, the CLI names
the task to remove.
