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
    local pid
    pid=$(systemctl --user show reposuited.service -p MainPID --value)
    [[ $pid -gt 0 ]]
    if REPOSUITE_FAULT_INJECT=before-admission "$rc" "$@" > "$root/check.log" 2>&1; then exit 1; fi
    cat "$root/check.log"
    grep -q 'injected before admission' "$root/check.log"
    [[ $(systemctl --user show reposuited.service -p MainPID --value) == "$pid" ]]
    kill -0 "$pid"
}
fail_before_admission update apply
ready
[[ $(readlink "$root/current") == "$old" && $(schema "$db") == 3 ]]
[[ ! -e $gateway/store.v3-backup ]]
! compgen -G "$root/.check-*"
diff "$root/original.sql" <(sqlite3 -readonly "$db" '.dump')
"$rc" update apply
ready
[[ $(schema "$db") == 3 ]]
db=$root/current/store/host.sqlite3
[[ $(schema "$db") -ge 15 && $(identity) == "$original" ]]
schema_after=$(schema "$db")
active=$(readlink "$root/current")
# Simulate a committed domain edit after admission.
sqlite3 "$db" "update rsg_entity_index set current_rev=42 where project_uid='p';"
edited=$(identity)
[[ $edited != "$original" ]]
# A failed same-release setup must leave the new live generation untouched.
fail_before_admission setup --quiet
ready
[[ $(readlink "$root/current") == "$active" ]]
[[ $(schema "$db") == "$schema_after" && $(identity) == "$edited" ]]
