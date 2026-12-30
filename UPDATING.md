# Updating RepoSuite

```bash
reposuite update check     # installed vs npm latest
npm update -g reposuite    # fetch the new package
reposuite update apply     # activate — defers while agent sessions run
```

Upgrades preserve state: projects, Gateway identity, credentials,
transcripts and Relay sessions live under `~/.local/share/reposuite*` and
`~/.reposuite` — outside the versioned runtime. The systemd units always
point at the activated `current` symlink, so an npm replacement can never
leave a running service pointing at deleted paths.

```bash
reposuite rollback         # re-activate the previous runtime version
reposuite uninstall        # remove units + activation; state preserved
reposuite purge-state      # explicit full state removal
```

## Windows service mode

Windows setup and updates check the effective token for membership in the
Administrators group. For an administrator, the CLI also registers and
runs a temporary, disabled-trigger S4U task using its `version` command.
This exercises Task Scheduler registration and a real batch logon, including
group and deny policies; checking an account's direct rights alone would miss
those policies. The temporary task is removed after the probe. If the probe
does not succeed, the CLI selects a logon-trigger task with an interactive
token. Otherwise it selects an unattended boot-trigger task with S4U.
`reposuite doctor` reports the registered mode. A logon-mode service requires
the user to sign in after a reboot.

Updates register separate candidate and readiness tasks before stopping the
existing service. Their triggers remain disabled during staging. The old task
definition is retained if staging or pre-admission readiness fails; recovery
attempts to restart it if it was running. Once the public service starts,
automatic store rollback is disabled because clients may have written data.
An error after that point reports the retained old task and the candidate for
operator inspection. If retiring the old task fails after activation, the CLI
reports both the active new service and the old task that needs removal.

## Beta.2 store migration on Linux

Use the new package's `reposuite update apply`. Leave the user service under
CLI control throughout the update. Stop any independent writers first.
The CLI stops the previous service and runs the candidate against the real
store with a private socket, empty connector state and disposable Relay home.
The public socket and paired cloud connection remain offline during this check.
Allow 30 seconds for readiness plus service stop and start time.

If the private check fails, the CLI restores the newly published v3 snapshot
when present, restores the previous runtime and checks its health. A failed
update exits nonzero even after successful recovery. Check `reposuite status`
and retry the same update after fixing the cause. A displaced candidate store
remains beside the store as `failed-*`. Protect it like live user data.

**The public start request ends automatic recovery.** If public startup fails,
inspect `journalctl --user -u reposuited.service`. A client may already have
written data. Ordinary `reposuite rollback` changes binaries only. Beta.2
cannot read v15.

### Operator-only return to beta.2 after admission

1. Fence access and reconcile or explicitly authorize loss of all changes
   since migration. Run `systemctl --user disable --now reposuited.service`.
   Confirm all writers have stopped. Preserve a private copy of the complete
   data root, unit and working binaries before proceeding.
2. Resolve the actual store directory D with
   `realpath "${XDG_DATA_HOME:-$HOME/.local/share}/reposuite/gateway/store"`.
   Inspect the owner-only sibling `D.v3-backup/host.sqlite3` with SQLite
   read-only. Require `PRAGMA integrity_check` to return `ok`, the Gateway
   schema in `rsg_meta` to be 3, and `rsg_installation` to match the live
   installation. Stop if any check fails.
3. Move D intact to an unused sibling. Recreate D with mode 0700 and copy
   only the verified snapshot into D as `host.sqlite3` with mode 0600.
   Keep the connector identity and matching credentials outside D.
4. Run the verified beta.2 package's `reposuite setup --quiet` and check
   `reposuite status`, installation ID and project data before reopening
   traffic. Keep the displaced store for reconciliation.
