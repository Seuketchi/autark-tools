# The widgets are shown and nothing changes (no stats to read, the clock fixed): notifyd commits nothing. A surface
# with nothing in it would get no buffer and commit for ever.
stats=off
before='export WAYLAND_DEBUG=1'
after='commits() { grep -c -- "-> wl_surface[#@][0-9]*\.commit(" "$LK_TMP/autark-notifyd.log"; }
ticks() { awk "{ print \$14 + \$15 }" "/proc/$notifyd/stat"; }
sleep 3; first=$(commits); used=$(ticks); sleep 10; more=$(($(commits) - first))
echo "in 10 s with nothing changing: commits=$more ticks=$(($(ticks) - used)) (before them: $first commits)"
[ "$first" -gt 0 ] && [ "$more" -le 5 ]'
