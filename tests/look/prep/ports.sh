#!/bin/sh
# Activity's Ports tab: a made-up /proc (net/tcp, net/udp and a few processes' fd links) under the private HOME, so the tab lists
# the same ports on every run and never the machine's own. Run the shot with AUTARK_PROC_ROOT='~/fakeproc' (the monitor reads
# a leading ~/ as the private HOME), and FAKES=activity for the apps whose pids these are.
root=$HOME/fakeproc
mkdir -p "$root/net"
hdr='  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode'
row() { # slot local state inode
  echo "   $1: $2 00000000:0000 $3 00000000:00000000 00:00000000 00000000  1000        0 $4 1 0000000000000000 100 0 0 10 0"
}
{
  echo "$hdr"
  row 0 0100007F:1F90 0A 1001 # 127.0.0.1:8080
  row 1 00000000:0016 0A 1002 # *:22
  row 2 0100007F:1538 0A 1003 # 127.0.0.1:5432
  row 3 00000000:2382 0A 1004 # *:9090
  row 4 0100007F:8384 0A 1005 # 127.0.0.1:33668
  row 5 00000000:22EB 0A 1006 # *:8939
} >"$root/net/tcp"
{
  echo "$hdr"
  row 0 00000000:14E9 07 1007 # *:5353
  row 1 00000000:5678 07 1008 # *:22136
} >"$root/net/udp"
# Stop is offered by the holder's cgroup: a launched app, or for avahi-daemon a system service, whose Stop is off.
apps=/user.slice/user-1000.slice/user@1000.service/app.slice
link() { # pid comm cgroup inode...
  pid=$1
  comm=$2
  cgroup=$3
  shift 3
  mkdir -p "$root/$pid/fd"
  echo "$comm" >"$root/$pid/comm"
  echo "0::$cgroup" >"$root/$pid/cgroup"
  n=3
  for inode in "$@"; do
    ln -sf "socket:[$inode]" "$root/$pid/fd/$n"
    n=$((n + 1))
  done
}
link 9000001 firefox $apps/app-firefox-1.scope 1004
link 9000010 code $apps/app-code-1.scope 1001
link 9000020 postgres $apps/app-postgres-1.scope 1003
link 9000030 syncthing $apps/app-syncthing-1.scope 1006 1008
link 9000050 telegram $apps/app-telegram-1.scope 1005
link 9000060 avahi-daemon /system.slice/avahi-daemon.service 1007
# 22 is sshd, which this user cannot look inside: no owner.
