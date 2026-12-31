# The Mouse & Touchpad page on the fake laptop: a built-in touchpad (with the mouse it also poses as) and a mouse.
input() { # <number> <name> <wire> <properties> <abs> <rel>
  dir="$FAKE_ROOT/sys/class/input/input$1"
  mkdir -p "$dir/capabilities"
  printf '%s\n' "$2" >"$dir/name"
  printf '%s\n' "$3" >"$dir/phys"
  printf '%s\n' "$4" >"$dir/properties"
  printf '%s\n' "$5" >"$dir/capabilities/abs"
  printf '%s\n' "$6" >"$dir/capabilities/rel"
}
input 1 'Fernway Mouse' i2c-pad 0 0 3
input 2 'Fernway Touchpad' i2c-pad 5 2e0800000000003 0
input 3 'MX Master 3S' usb-1 0 0 903
