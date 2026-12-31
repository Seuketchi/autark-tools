#!/bin/sh
# How fast and how live Files' listing is, on files.sh's fake laptop with the files-app fixture.
#
#   tests/look/files.sh bench      prints the numbers and a verdict for each, and exits 1 if any misses
#
# files.sh sources this inside its sandbox, with the private desktop up; run by itself it only asks files.sh to.
#
# It opens ~/Big (20,000 files) with FILES_DEBUG=1 and reads Files' own log lines:
#   files: window up <ms>                          ms from the process starting to its window being mapped
#   files: listed <n> in <ms> ms (first <k> at <ms> ms)   a folder read, from asking to the last row
#   files: refresh <n>                             a change to the folder reached the list (n changes at once)
# then touches a file in Big on a schedule, and reads the CPU Files used from /proc/<pid>/stat.
#
# Targets (FILES-04):
#   Big's window up < 150 ms, fully listed < 1500 ms
#   a touch every 0.1 s for 5 s: at least 4 refreshes
#   a touch every 0.3 s for 6 s: under 0.6 s of CPU
#   idle for 10 s: 0 CPU ticks
#
# Environment: AUTARK_BIN (see session.sh; it needs autark-files). Files' log is left in out/files-bench.log.
set -eu

# Never on the real desktop, whose drives and Trash Files would list.
case ${1:-} in
  __measure) ;;
  *) exec "$(dirname "$0")/files.sh" bench ;;
esac

sh "$here/prep/files-app.sh"
log=$LK_TMP/autark-files.log
export FILES_DEBUG=1
session_run autark-files "$HOME/Big"
session_wait_view files 20 >/dev/null
pid=
for p in $LK_PIDS; do pid=$p; done

# Waits up to $2 seconds for a log line matching $1, and prints the last one.
wait_line() {
  i=0
  while [ $i -lt $(($2 * 10)) ]; do
    line=$(grep -E "$1" "$log" | tail -n 1 || true)
    [ -z "$line" ] || { echo "$line"; return 0; }
    sleep 0.1
    i=$((i + 1))
  done
  return 1
}

# The CPU ticks (1/100 s) Files has used: user and system time.
ticks() {
  awk '{ print $14 + $15 }' "/proc/$pid/stat"
}

refreshes() {
  grep -c '^files: refresh' "$log" || true
}

failed=0
verdict() {
  # $1 the name, $2 the value, $3 ok (1) or not, $4 the target.
  if [ "$3" = 1 ]; then mark=ok; else mark=MISS; failed=1; fi
  printf '%-34s %10s   %-4s (%s)\n' "$1" "$2" "$mark" "$4"
}

up=$(wait_line '^files: window up' 10 | awk '{ print $4 }') || up=
listed=$(wait_line '^files: listed 20' 20) || listed=
full=$(echo "$listed" | awk '{ print $5 }')
first=$(echo "$listed" | sed -n 's/.*(first \([0-9]*\) at \([0-9]*\) ms).*/\2/p')
verdict "Big: window up (ms)" "${up:-?}" "$([ -n "$up" ] && [ "$up" -lt 150 ] && echo 1)" "< 150"
verdict "Big: first rows (ms)" "${first:-?}" 1 "shown"
verdict "Big: fully listed (ms)" "${full:-?}" "$([ -n "$full" ] && [ "$full" -lt 1500 ] && echo 1)" "< 1500"

sleep 1
# Touching every 0.1 s for 5 s.
before=$(refreshes)
end=$(($(date +%s%N) + 5000000000))
while [ "$(date +%s%N)" -lt "$end" ]; do touch "$HOME/Big/file-1.txt"; sleep 0.1; done
sleep 1.5
count=$(($(refreshes) - before))
verdict "touch /0.1 s, 5 s: refreshes" "$count" "$([ "$count" -ge 4 ] && echo 1)" ">= 4"

sleep 1.5
# Touching every 0.3 s for 6 s.
start=$(ticks)
end=$(($(date +%s%N) + 6000000000))
while [ "$(date +%s%N)" -lt "$end" ]; do touch "$HOME/Big/file-2.txt"; sleep 0.3; done
sleep 1.5
used=$(($(ticks) - start))
verdict "touch /0.3 s, 6 s: CPU (s)" "$(awk "BEGIN { printf \"%.2f\", $used / 100 }")" "$([ "$used" -lt 60 ] && echo 1)" "< 0.60"

sleep 2
start=$(ticks)
sleep 10
idle=$(($(ticks) - start))
verdict "idle 10 s: CPU ticks" "$idle" "$([ "$idle" -eq 0 ] && echo 1)" "0"

cp "$log" /tmp/stage/logs/files-bench.log 2>/dev/null || true
exit $failed
