#!/bin/sh
# Activity with the design's sample laptop (words.md, "Sample data for the frames"), all of it made up: desktop files and
# icons for its apps, a /proc for its processes (~/fakeproc: ports, cgroup, stat, an exe link, btime) and their cgroups
# (~/fakecg/<cgroup>/cgroup.procs). The pids are above pid_max and are those examples/fake_activity.rs serves. Run with
#   PREP=activity FAKES=activity APP=autark-monitor AUTARK_PROC_ROOT='~/fakeproc' AUTARK_CGROUP_ROOT='~/fakecg'
# and WINDOW_BLUR=1 for the look with window blur on.
. "$(dirname "$0")/ports.sh"

apps=$HOME/.local/share/applications
icons=$HOME/.local/share/icons
mkdir -p "$apps" "$icons"
desktop() { # id name colour glyph (an SVG path, drawn in white)
  cat >"$icons/$1.svg" <<EOF
<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">
  <rect width="64" height="64" rx="14" fill="$3"/>
  <path d="$4" fill="none" stroke="#fff" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"/>
</svg>
EOF
  # Exec has to be a program that exists, or the entry is not listed.
  printf '[Desktop Entry]\nType=Application\nName=%s\nExec=true\nIcon=%s\n' "$2" "$icons/$1.svg" >"$apps/$1.desktop"
}
desktop kiln Kiln '#a8434a' 'M32 14a18 18 0 1 0 .1 0M32 26a6 6 0 1 0 .1 0'
desktop lantern Lantern '#3f6fa0' 'M32 14a18 18 0 1 0 .1 0M14 32h36M32 14c-10 10-10 26 0 36c10-10 10-26 0-36'
desktop autark-terminal Terminal '#2b3138' 'M16 22l11 10-11 10M32 43h16'
desktop chorus Chorus '#c0703c' 'M14 18h28v20H24l-10 8zM46 28h6v20l-8-6H30'
desktop tideline Tideline '#7d4f87' 'M16 28v8M24 20v24M32 26v12M40 18v28M48 28v8'
desktop autark-files Files '#3d7a5d' 'M14 20h14l5 6h17v20H14z'
desktop autark-notes Notes '#b8912f' 'M18 14h22l8 8v28H18zM24 28h16M24 38h16'

printf 'cpu  0 0 0 0 0 0 0 0 0 0\nbtime %s\n' "$(date -d 'today 00:00' +%s)" >"$root/stat"
cgroups=$HOME/fakecg
put() { # pid comm cgroup exe: started 2:06 PM and its pid's last three digits after boot, as fake_activity says
  dir=$root/$1
  mkdir -p "$dir" "$cgroups/$3"
  printf '%s\n' "$2" >"$dir/comm"
  printf '0::/%s\n' "$3" >"$dir/cgroup"
  printf '%s (%s) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 %s 0 0\n' "$1" "$2" $((5076000 + $1 % 1000)) >"$dir/stat"
  printf '%s\0' "$4" >"$dir/cmdline"
  ln -sfn "$4" "$dir/exe"
  echo "$1" >>"$cgroups/$3/cgroup.procs"
}
many() { # first count comm helper cgroup exe
  n=0
  while [ $n -lt "$2" ]; do
    name=$4
    [ $n -ne 0 ] || name=$3
    put $(($1 + n)) "$name" "$5" "$6"
    n=$((n + 1))
  done
}
user=user.slice/user-1000.slice/user@1000.service
launched() { echo "$user/app.slice/app-autark-$1-1a2b3c4d.scope"; }
rm -rf "$cgroups"

kiln=$(launched kiln)
put 9004101 kiln "$kiln" /opt/kiln/bin/kiln
for pid in 9004117 9004118 9004119 9004120 9004121; do
  put $pid kiln-worker "$kiln" /opt/kiln/bin/kiln
done
many 9005201 22 lantern lantern-tab "$(launched lantern)" /opt/lantern/bin/lantern
many 9006301 14 autark-terminal zsh "$(launched 'autark\x2dterminal')" /usr/bin/autark-terminal
many 9007401 9 chorus chorus-helper "$(launched chorus)" /opt/chorus/bin/chorus
many 9008501 3 tideline tideline-io "$(launched tideline)" /opt/tideline/bin/tideline
many 9009601 1 autark-files '' "$(launched 'autark\x2dfiles')" /usr/bin/autark-files
many 9010701 1 autark-notes '' "$(launched 'autark\x2dnotes')" /usr/bin/autark-notes
many 9011001 12 postgres postgres "$user/user.slice/docker-4f2a9c0000000000000000000000000000000000000000000000000000000000.scope" /usr/bin/postgres
pid=9012001
for part in autark-bar autark-dock autark-launcher autark-notifyd autark-lock autark-wallpaper autark-nightlight \
  autark-displays autark-power autark-stats oo7-daemon ssh-agent; do
  put $pid "$part" "$user/app.slice/$part.service" "/usr/bin/$part"
  pid=$((pid + 1))
done
many 9013001 134 tmux zsh user.slice/user-1000.slice/session-1.scope /usr/bin/tmux

[ "${WINDOW_BLUR:-}" != 1 ] || echo 'window_blur = true' >>"$XDG_CONFIG_HOME/autark/theme.toml"
