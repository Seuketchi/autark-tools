#!/bin/sh
# Activity's Ports page: a made-up /proc (net/tcp, net/udp and the holders' fd links) under the private HOME, so the page lists
# the same four ports on every run and never the machine's own: the design's sample data (words.md). Run the shot with
# AUTARK_PROC_ROOT='~/fakeproc' (the monitor reads a leading ~/ as the private HOME), and FAKES=activity for the apps whose
# pids these are. PREP=activity runs this and adds the rest of the processes.
root=$HOME/fakeproc
mkdir -p "$root/net"
hdr='  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode'
row() { # slot local state inode
  echo "   $1: $2 00000000:0000 $3 00000000:00000000 00:00000000 00000000  1000        0 $4 1 0000000000000000 100 0 0 10 0"
}
{
  echo "$hdr"
  row 0 00000000:0016 0A 1001 # *:22
  row 1 0100007F:0BB8 0A 1002 # 127.0.0.1:3000
  row 2 0100007F:1538 0A 1003 # 127.0.0.1:5432
  row 3 00000000:22EB 0A 1004 # *:8939
} >"$root/net/tcp"
echo "$hdr" >"$root/net/udp"
# Stop is offered by the holder's cgroup.
user=/user.slice/user-1000.slice/user@1000.service
link() { # pid comm cgroup inode
  mkdir -p "$root/$1/fd"
  printf '%s\n' "$2" >"$root/$1/comm"
  printf '0::%s\n' "$3" >"$root/$1/cgroup"
  ln -sf "socket:[$4]" "$root/$1/fd/3"
}
link 9006301 autark-terminal "$user/app.slice/app-autark-autark\x2dterminal-1a2b3c4d.scope" 1002
link 9011001 postgres "$user/user.slice/docker-4f2a9c0000000000000000000000000000000000000000000000000000000000.scope" 1003
link 9007401 chorus "$user/app.slice/app-autark-chorus-1a2b3c4d.scope" 1004
# 22 is sshd, which this user cannot look inside: no owner.
