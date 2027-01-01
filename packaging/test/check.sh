#!/bin/bash
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Installs, starts, updates and removes the packages inside a container with systemd.
# usage: check.sh <deb|arch> <old> <new>
kind=$1 old=$2 new=$3 bad=0
ok()  { echo "ok   $1"; }
no()  { echo "FAIL $1"; bad=1; }
t()   { local n=$1; shift; if "$@" >/tmp/o 2>&1; then ok "$n"; else no "$n"; head -c 1500 /tmp/o; fi; }
not() { ! "$@"; }
web() { curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:7420/; }
wait_up() { for i in $(seq 60); do curl -sf http://127.0.0.1:7420/api/v1/system/health >/dev/null 2>&1 && return 0; sleep .5; done; return 1; }
put() { if [ $kind = deb ]; then apt-get install -y "/out/ferrosky_$1_$(dpkg --print-architecture).deb"; else pacman -U --noconfirm "/out/ferrosky-$1-1-$(uname -m).pkg.tar.zst"; fi; }
for i in $(seq 40); do systemctl is-system-running 2>/dev/null | grep -Eq 'running|degraded' && break; sleep .5; done
echo "== $(. /etc/os-release; echo $PRETTY_NAME), glibc $(ldd --version | head -1 | awk '{print $NF}')"
t "install" put $old; tail -4 /tmp/o
t "user exists" id ferrosky; cat /tmp/o
t "unit file is valid" systemd-analyze verify ferroskyd@default.service
if [ $kind = arch ]; then t "not started by pacman" not systemctl is-active -q ferroskyd@default; fi
echo "-- ferrosky setup"; script -qec "ferrosky setup --web on --mcp off --start --firewall" /dev/null </dev/null 2>&1 | head -60
t "daemon answers" wait_up
t "service active" systemctl is-active -q ferroskyd@default
t "service enabled" systemctl is-enabled -q ferroskyd@default
[ "$(web)" = 200 ] && ok "web page is on" || no "web page is on: $(web)"
ss -ltnp | grep 7420
ferrosky setup --status
pid=$(systemctl show -p MainPID --value ferroskyd@default)
t "completions there" ls /usr/share/bash-completion/completions/ferrosky /usr/share/fish/vendor_completions.d/ferrosky.fish
t "hotspot script runs" ferrosky-hotspot help
t "hotspot service is valid" systemd-analyze verify ferrosky-hotspot.service
t "no hotspot without Wi-Fi" not ferrosky-hotspot possible
t "usb script runs" ferrosky-usb help
t "usb service is valid" systemd-analyze verify ferrosky-usb@sda1.service
t "power rule there" ls /usr/share/polkit-1/rules.d/50-ferrosky-host-power.rules
t "update" put $new; tail -4 /tmp/o
sleep 1; t "daemon answers after update" wait_up
[ "$(systemctl show -p MainPID --value ferroskyd@default)" != "$pid" ] && ok "restarted" || no "restarted"
[ "$(web)" = 200 ] && ok "web page still on" || no "web page still on: $(web)"
t "turn web off" ferrosky setup --web off
[ "$(web)" != 200 ] && ok "web page off" || no "web page off"
t "restart keeps the choice" systemctl restart ferroskyd@default; wait_up
[ "$(web)" != 200 ] && ok "web page still off" || no "web page still off"
journalctl -u ferroskyd@default --no-pager -p warning | tail -15
if [ $kind = deb ]; then t "remove" apt-get remove -y ferrosky; else t "remove" pacman -R --noconfirm ferrosky; fi
t "service stopped" not systemctl is-active -q ferroskyd@default
t "no process left" not pgrep ferroskyd
t "data kept" test -d /var/lib/ferrosky
if [ $kind = deb ]; then t "purge" apt-get purge -y ferrosky; fi
find /etc /usr -name '*ferrosky*' 2>/dev/null
echo "== second installation, answers given"
rm -rf /var/lib/ferrosky /etc/ferrosky /run/ferrosky
if [ $kind = deb ]; then
  printf 'ferrosky ferrosky/web boolean true\nferrosky ferrosky/mcp boolean false\n' | debconf-set-selections
  t "install with web on" put $new
  t "start" ferrosky setup --start
  wait_up; [ "$(web)" = 200 ] && ok "web on from the first start" || no "web on from the first start: $(web)"
  printf 'ferrosky ferrosky/web boolean false\n' | debconf-set-selections
  t "reconfigure" env DEBIAN_FRONTEND=noninteractive dpkg-reconfigure ferrosky
  [ "$(web)" != 200 ] && ok "reconfigure turned the web page off" || no "reconfigure turned the web page off"
  cat /etc/ferrosky/setup.toml
else
  t "install" put $new
  # First web setup asks for the password twice before the MCP question.
  # Keep the one-use answer inside this disposable container and out of logs.
  password=$(cat /proc/sys/kernel/random/uuid)
  (for a in j j "$password" "$password" n j j; do sleep 3; echo "$a"; done) |
    LANG=de_DE.UTF-8 script -qec "ferrosky setup" /dev/null 2>&1 |
    grep -vF "$password" | grep -v '47m' | head -40
  unset password
  LANG=C ferrosky setup --status | grep -q '^Access password: set' && ok "password set" || no "password missing"
  [ "$(web)" = 200 ] && ok "web on after the questions" || no "web on after the questions: $(web)"
fi
ferrosky setup --status
[ $bad = 0 ] && echo "RESULT ok" || echo "RESULT failed"
