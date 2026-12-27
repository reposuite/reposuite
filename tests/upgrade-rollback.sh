#!/usr/bin/env bash
# Disposable Linux user with a running systemd --user manager only.
# Arguments are beta and candidate package bin directories and Terra 1 beta_v3.sql.
set -euo pipefail
umask 077
beta=$1/reposuite
rc=$2/reposuite
root=${XDG_DATA_HOME:-$HOME/.local/share}/reposuite
gateway=$root/gateway
db=$gateway/store/host.sqlite3
[[ ! -e $root && ! -e $HOME/.config/systemd/user/reposuited.service ]]
mkdir -p "$gateway/store"
sqlite3 "$db" < "$3"
echo 'REPOSUITE_CLOUD_WSS=wss://127.0.0.1:1/gateway' > "$root/gateway.env"
ready() {
    for i in {1..40}; do
        status=$("$rc" status)
        if grep -q 'gateway API: *reachable' <<< "$status" && grep -q 'relay API: *reachable' <<< "$status"; then
            echo "$status"
            return
        fi
        sleep .25
    done
    return 1
}
schema() { sqlite3 -readonly "$1" 'select schema_version from rsg_meta'; }
identity() { sqlite3 -readonly "$db" 'select * from rsg_installation; select * from rsg_entity_index'; }
"$beta" setup --quiet
ready
old=$(readlink "$root/current")
original=$(identity)
[[ $(schema "$db") == 3 && -n $original ]]
sqlite3 -readonly "$db" '.dump' > "$root/original.sql"
fail_before_admission() {
    if REPOSUITE_FAULT_INJECT=before-admission "$rc" "$@" > "$root/check.log" 2>&1; then exit 1; fi
    cat "$root/check.log"
    grep -q 'injected before admission' "$root/check.log"
    grep -q 'previous runtime restored' "$root/check.log"
}
fail_before_admission update apply
ready
[[ $(readlink "$root/current") == "$old" && $(schema "$db") == 3 ]]
[[ $(schema "$gateway"/failed-*/host.sqlite3) == 15 ]]
diff "$root/original.sql" <(sqlite3 -readonly "$db" '.dump')
"$rc" update apply
ready
[[ $(schema "$db") == 15 && $(identity) == "$original" ]]
[[ $(schema "$gateway/store.v3-backup/host.sqlite3") == 3 ]]
# Simulate a committed domain edit after admission.
sqlite3 "$db" "update rsg_entity_index set current_rev=42 where project_uid='p';"
edited=$(identity)
[[ $edited != "$original" ]]
# A later failed check must never consume a retained v3 snapshot.
fail_before_admission setup --quiet
ready
[[ $(schema "$db") == 15 && $(identity) == "$edited" ]]
