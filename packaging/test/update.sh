#!/bin/bash
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# A confirmed update inside a container with systemd: what can go wrong, then what has to work, and
# a new version that does not start.
# usage: update.sh <deb|arch> <old> <new> <broken>
kind=$1 old=$2 new=$3 broken=$4 bad=0
api=http://127.0.0.1:7420/api/v1
ok()  { echo "ok   $1"; }
no()  { echo "FAIL $1"; bad=1; }
is()  { if [ "$2" = "$3" ]; then ok "$1"; else no "$1: '$2' instead of '$3'"; fi; }
t()   { local n=$1; shift; if "$@" >/tmp/o 2>&1; then ok "$n"; else no "$n"; head -c 1500 /tmp/o; fi; }
not() { ! "$@"; }
get() { curl -s "$api/$1"; }
send() { curl -s -X "$1" -H 'content-type: application/json' -d "$3" "$api/$2"; }
# value of a path like last.outcome in the JSON on the standard input
val() { python3 -c '
import json, sys
try:
    value = json.load(sys.stdin)
    for key in sys.argv[1].split("."):
        value = value[int(key)] if isinstance(value, list) else value.get(key)
    print("" if value is None else value)
except Exception: print("")' "$1"; }
wait_up() { for i in $(seq 60); do curl -sf $api/system/health >/dev/null 2>&1 && return 0; sleep .5; done; return 1; }
put() { if [ $kind = deb ]; then apt-get install -y --allow-downgrades "/out/ferrosky_$1_$(dpkg --print-architecture).deb"; else pacman -U --noconfirm "/out/ferrosky-$1-1-$(uname -m).pkg.tar.zst"; fi; }
offer() { echo "$1" > /tmp/latest; send POST system/update/check '{}' | val available.version; }
# start an update and wait for the end of its job; prints its state and the reason
job() {
    local id state
    id=$(send POST system/update/install "{\"version\":\"$1\"}" | tee /tmp/answer | val id)
    [ -n "$id" ] || { echo "refused $(val reason < /tmp/answer)"; return; }
    for i in $(seq 240); do
        state=$(get "jobs/$id" | tee /tmp/answer | val state)
        case $state in succeeded | failed | cancelled) echo "$state $(val error.reason < /tmp/answer)"; return ;; esac
        [ -f /tmp/stop ] && [ "$i" = 8 ] && curl -s -X DELETE "$api/jobs/$id" >/dev/null
        # The daemon forgets its jobs when it restarts.
        [ "$(val status < /tmp/answer)" = 404 ] && { echo restarted; return; }
        sleep .5
    done
    echo "no end"
}
settled() { for i in $(seq 180); do [ "$(get system/update | val last.version)" = "$1" ] && return 0; sleep 1; done; return 1; }

for i in $(seq 40); do systemctl is-system-running 2>/dev/null | grep -Eq 'running|degraded' && break; sleep .5; done
echo "== $(. /etc/os-release; echo $PRETTY_NAME)"
t "install" put $old
key=$(tail -1 /out/test.key.pub)
install -d /etc/systemd/system/ferrosky-update.service.d /etc/systemd/system/ferroskyd@default.service.d
printf '[Service]\nEnvironment=FERROSKY_RELEASES=http://127.0.0.1:8099 FERROSKY_RELEASES_KEY=%s\n' "$key" \
    > /etc/systemd/system/ferrosky-update.service.d/test.conf
printf '[Service]\nExecStart=\nExecStart=/usr/bin/ferroskyd --instance %%i --service --sim\n' \
    > /etc/systemd/system/ferroskyd@default.service.d/test.conf
install -d -o ferrosky -g ferrosky /etc/ferrosky/default
printf '[updates]\nurl = "http://127.0.0.1:8099"\nkey = "%s"\n' "$key" > /etc/ferrosky/default/ferroskyd.toml
chown ferrosky: /etc/ferrosky/default/ferroskyd.toml
systemctl daemon-reload
echo $old > /tmp/latest
setsid python3 /w/packaging/test/feed.py serve /out >/tmp/server.log 2>&1 &
t "start" ferrosky setup --web off --mcp off --start
t "daemon answers" wait_up
send POST profiles '{"name":"Kept"}' >/dev/null

is "the listener waits" "$(systemctl is-active ferrosky-update.path)" active
is "nothing new" "$(offer $old)" ""
is "a new version is found" "$(offer $new)" $new
is "the daemon can install it" "$(get system/update | val method)" daemon
is "another version is refused" "$(job 9.9.9)" "refused update-not-offered"
touch /tmp/bad;  is "a changed file is refused" "$(job $new)" "failed update-changed"; rm /tmp/bad
touch /tmp/cut;  is "an interrupted download fails" "$(job $new)" "failed update-unreachable"; rm /tmp/cut
touch /tmp/slow /tmp/stop; is "a download can be stopped" "$(job $new)" "cancelled "; rm /tmp/slow /tmp/stop
mv /out/v$new /out/v$new.x; cp -r /out/v$new.x /out/v$new; echo ' ' >> /out/v$new/ferrosky-release.json
is "a changed release is refused" "$(job $new)" "failed update-refused"
rm -r /out/v$new; mv /out/v$new.x /out/v$new

connect=$(send POST profiles/active/equipment/connect '{}' | val id)
for i in $(seq 60); do [ "$(get "jobs/$connect" | val state)" = succeeded ] && break; sleep .5; done
is "the equipment is connected" "$(get "jobs/$connect" | val state)" succeeded
send POST imaging/captures '{"exposureS":15}' > /tmp/capture; sleep 1
is "a running exposure blocks" "$(job $new)" "refused update-busy"
head -c 300 /tmp/capture; echo
sleep 18
is "still the old version" "$(get system/info | val version)" $old

echo "the update: $(job $new)"
t "it ends" settled $new
t "daemon answers" wait_up
is "the new version runs" "$(get system/info | val version)" $new
is "the update is reported" "$(get system/update | val last.outcome)" installed
is "the profile is kept" "$(get profiles | grep -c Kept)" 1
is "only the way back is kept" "$(ls /var/cache/ferrosky-update)" $new

is "a version that does not start is found" "$(offer $broken)" $broken
echo "the broken update: $(job $broken)"
t "it ends" settled $broken
t "daemon answers" wait_up
is "the version before runs again" "$(get system/info | val version)" $new
is "going back is reported" "$(get system/update | val last.outcome)" wentBack
is "the profile is kept" "$(get profiles | grep -c Kept)" 1

systemctl mask --now ferrosky-update.path >/dev/null 2>&1
is "switched off by the administrator" "$(get system/update | val method)" command
is "then the daemon refuses" "$(job $broken)" "refused update-not-supported"
systemctl unmask ferrosky-update.path >/dev/null 2>&1
t "back to the old version" put $old
wait_up; echo $new > /tmp/latest
export FERROSKY_RELEASES=http://127.0.0.1:8099 FERROSKY_RELEASES_KEY=$key
t "ferrosky update --check" ferrosky update --check; grep -q "$new" /tmp/o || no "it names the version"
t "ferrosky update --yes" ferrosky update --yes; tail -2 /tmp/o
t "daemon answers" wait_up
is "the new version runs" "$(get system/info | val version)" $new
[ $bad = 0 ] || { journalctl -u ferrosky-update --no-pager | tail -40; cat /var/lib/ferrosky-update/state.json; }
[ $bad = 0 ] && echo "RESULT ok" || echo "RESULT failed"
