# RepoSuite

*Your machines. Your projects. Your AI agents. One control plane.*

RepoSuite is a cloud-managed AI development platform connecting your
computers, projects, and AI agents into one workspace. The `reposuite`
CLI installs the local Gateway and Relay under one per-user supervisor. The Gateway
connects to RepoSuite Control over outbound WSS. No inbound ports are needed.

## Install and pair a Gateway

You can set up a remote machine over SSH or ask an agent to do it. The
account owner can approve the connection from a phone or another computer.
The remote machine needs no browser or access to the owner's GitHub credentials.

### Ask an agent

> Install RepoSuite on this VM.

**For agents following this guide:** run the setup interactively under the
intended OS user. If the Gateway is already paired, report its status and
stop. Otherwise, offer the owner the pairing link and code privately,
keep the command running, and verify the connection after approval.
Leave sign-in and approval to the owner.

### 1. On the machine running the Gateway

Use Linux x64 or Windows x64 with Node.js 18 or later and npm. Linux also
requires a working user systemd session. Run the following as the intended
OS user.

```bash
npm install -g reposuite
reposuite setup
reposuite status
```

If `paired: yes` appears, keep the current binding. If you want to pair
later, stop here and run `reposuite pair` when the owner is ready.

On Linux, after successful interactive setup, an unpaired Gateway offers browser pairing.
Press **Enter** or **Y** to start now, or **N** to defer. Redirected input or
output and `reposuite setup --quiet` skip the prompt. On Windows, or to pair
later, run

```bash
reposuite pair
```

To suggest a display name and key, use `reposuite pair --label "Build VM" --key BUILD`
instead. The owner reviews both values before approval.

Keep the command running. Send the **full verification URL** and the
**reference code** from the terminal to the owner in a private message.
Include the machine label so the owner can identify the request. The CLI
waits up to 10 minutes.

### 2. On the owner's device

1. Open the link for the machine you asked to connect. Check the site
   address before signing in. For production, use `https://app.reposuite.com`.
2. Sign in with GitHub. Compare the code in the browser with the code
   from the terminal. If the codes differ or the request is unexpected,
   decline it.
3. Review the Gateway name and key, then approve. The Gateway completes
   pairing automatically.

For a manual invite, run `reposuite pair --invite` and enter it at the
hidden prompt. To supply it through a pipe without putting the secret in
process arguments, use `reposuite pair --invite -`; it reads one line from
standard input. `reposuite pair --invite VALUE` is also supported, but the
value may be visible in process arguments and shell history.

### 3. Verify on the Gateway machine

```bash
reposuite status
reposuite doctor
```

Check for both `paired: yes` and `cloud online: yes`. The latter includes
the Gateway key. Run `doctor` after approval because it checks pairing too.

- **Expired or declined** — when the owner is ready, run `reposuite pair`
  again and use the fresh link and code. No reinstall is necessary.
- **Paired but offline** — check `reposuite doctor` and outbound connectivity.
  Keep the existing pairing.

### Bind a project checkout

Bind a project checkout for agent execution:

```bash
reposuite-gateway project bind-workspace --project <key> --path /abs/checkout --agent-exec true
```

## Update / rollback

```bash
npm update -g reposuite
reposuite update apply            # activates the installed version — defers while agent sessions run
reposuite rollback                # re-activate the previous runtime version
```

## Services

On Linux, the CLI manages one `systemd --user` unit, `reposuited.service`. Its staged
`reposuite supervise` process starts Gateway and Relay and retries each independently.
On upgrade, `reposuite setup` disables, stops and removes the old individual units.

Setup preserves existing `gateway.env` settings. Shell defaults apply only when
creating that file. Even on the same version, setup restarts an active service
only after Relay reports zero sessions. Active or unknown session counts block
setup. Without user systemd, setup exits nonzero after staging binaries. Run
setup again with a working user session to activate and verify both local APIs.

Enable user lingering for boot persistence
(`loginctl enable-linger $USER`). State lives under
`~/.local/share/reposuite*` and `~/.reposuite` — preserved across
upgrades and `uninstall` unless `purge-state` is run explicitly.

On Windows, the CLI uses a per-user scheduled task to run the supervisor.
It selects a boot trigger when an S4U task can run, and otherwise uses a
logon trigger. State lives under `%LOCALAPPDATA%\reposuite`. Windows setup
requires that the service is not already installed; use `reposuite update apply`
to activate an updated runtime.

## Platforms

Linux x64 (Ubuntu 22.04+) and Windows x64.

## Links

- Web Admin / Control: https://app.reposuite.com
- Issues: https://github.com/reposuite/reposuite/issues
- Updating: UPDATING.md · Releasing: RELEASING.md

## License

CLI + packaging: MIT. Native platform binaries: proprietary (see LICENSE.md).

## Architecture note

The canonical `reposuite` CLI is the **Rust binary** (`src/main.rs`),
shipped in the platform package. The npm entry point
installs a platform-matched optional dependency (`@reposuite/linux-x64` or
`@reposuite/win32-x64`). Its launcher (`bin/reposuite.js`) resolves the native binary
and forwards argv, stdio, signals and exit status — it implements no
product logic. There is exactly one `reposuite` command implementation.

Local services remain Go: `reposuite-gateway` (local authority + embedded
cloud transport) and `reposuite-relay` (native agent sessions).
