#!/bin/sh
# Puts the public reference for a surface, or a picture of your own, beside our screenshot of it.
#
#   tests/look/compare.sh <surface> [n] [--mode light|dark] [--ours FILE]
#   tests/look/compare.sh --ref PNG --ours FILE
#
# <surface> is a name in refs.txt (bar, dock, launcher, notify, control, panel, lock, settings, switcher); [n] picks
# the n-th reference for it when there are several. The reference is fetched into ~/.cache/autark-look/ (or
# $AUTARK_LOOK_CACHE) and never anywhere in this repository. Our screenshot is out/<surface>-<mode>.png from
# shoot.sh, unless --ours says another file. The result is out/compare-<surface>-<mode>.png: the reference on the
# left, ours on the right, both scaled to the same height, and its path is printed. Needs curl and ffmpeg.
# --ref takes a local picture (a design frame, say) instead of fetching one; with no <surface> the result is named for
# --ours, out/compare-<its name>.png.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here" && git rev-parse --show-toplevel 2>/dev/null || echo "$here/../..")
cache=${AUTARK_LOOK_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/autark-look}
height=800

usage() {
  sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'
  exit "${1:-2}"
}

surface=
n=1
mode=light
ours=
given=
while [ $# -gt 0 ]; do
  case $1 in
    -h | --help) usage 0 ;;
    --mode)
      [ $# -ge 2 ] || usage
      mode=$2
      shift
      ;;
    --ours)
      [ $# -ge 2 ] || usage
      ours=$2
      shift
      ;;
    --ref)
      [ $# -ge 2 ] || usage
      given=$2
      shift
      ;;
    [0-9]*) n=$1 ;;
    -*) usage ;;
    *) surface=$1 ;;
  esac
  shift
done
[ -n "$surface" ] || { [ -n "$given" ] && [ -n "$ours" ]; } || usage
case $mode in light | dark) ;; *) usage ;; esac

# The reference named in refs.txt, fetched into the cache: sets ref.
fetch_reference() {
# The cache is outside the repository, always: a reference picture committed by mistake would be Apple's.
mkdir -p "$cache"
cache=$(cd "$cache" && pwd)
case $cache/ in
  "$(cd "$repo" && pwd)"/*)
    echo "compare.sh: the cache ($cache) is inside the repository; set AUTARK_LOOK_CACHE to somewhere outside it" >&2
    exit 2
    ;;
esac

# The n-th line of refs.txt for this surface: "surface url [frame=N]".
line=$(grep -v '^[[:space:]]*#' "$here/refs.txt" | awk -v s="$surface" '$1 == s' | sed -n "${n}p")
if [ -z "$line" ]; then
  echo "compare.sh: no reference number $n for '$surface' in refs.txt (surfaces: $(grep -v '^[[:space:]]*#' "$here/refs.txt" | awk 'NF {print $1}' | sort -u | tr '\n' ' '))" >&2
  exit 2
fi
url=$(echo "$line" | awk '{print $2}')
frame=$(echo "$line" | tr ' ' '\n' | sed -n 's/^frame=//p')

key=$(printf '%s %s' "$url" "${frame:-}" | sha1sum | cut -c1-16)
raw=$cache/$key.raw
ref=$cache/$key.png
if [ ! -s "$ref" ]; then
  curl -fsSL --max-time 60 -A "Mozilla/5.0 (autark-look)" -o "$raw" "$url" || {
    echo "compare.sh: could not fetch $url" >&2
    rm -f "$raw"
    exit 1
  }
  if [ -n "$frame" ]; then
    ffmpeg -v error -y -i "$raw" -vf "select=eq(n\\,$((frame - 1)))" -frames:v 1 -fps_mode passthrough "$ref"
  else
    ffmpeg -v error -y -i "$raw" -frames:v 1 "$ref"
  fi
  rm -f "$raw"
fi
}

if [ -n "$given" ]; then
  [ -f "$given" ] || {
    echo "compare.sh: no picture at $given" >&2
    exit 1
  }
  ref=$given
else
  fetch_reference
fi

[ -n "$ours" ] || ours=$here/out/$surface-$mode.png
if [ ! -f "$ours" ]; then
  echo "compare.sh: no screenshot at $ours; run tests/look/shoot.sh $surface $mode first" >&2
  exit 1
fi

mkdir -p "$here/out"
if [ -n "$surface" ]; then
  out=$here/out/compare-$surface-$mode.png
else
  name=${ours##*/}
  out=$here/out/compare-${name%.png}.png
fi
ffmpeg -v error -y -i "$ref" -i "$ours" \
  -filter_complex "[0:v]scale=-2:$height:flags=lanczos[a];[1:v]scale=-2:$height:flags=lanczos[b];[a][b]hstack=inputs=2" \
  -frames:v 1 "$out"
echo "$out"
