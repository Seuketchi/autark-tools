#!/bin/sh
# Hardware: a made-up laptop's udev database, one of whose devices has a driver that isn't loaded.
set -eu

dmi=/sys/devices/virtual/dmi/id
mkdir -p "$FAKE_ROOT$dmi"
echo "$dmi" >>"$FAKE_ROOT/.replace"
echo "MSI" >"$FAKE_ROOT$dmi/sys_vendor"
echo "Made-up 15" >"$FAKE_ROOT$dmi/product_name"

mkdir -p "$FAKE_BIN" "$HOME/.local/share"
db=$HOME/.local/share/made-up-udev
record() { # <address> <class> <id> <driver or -> <maker> <model>
  printf 'P: /devices/pci0000:00/%s\nE: SUBSYSTEM=pci\nE: PCI_CLASS=%s\nE: PCI_ID=%s\nE: PCI_SLOT_NAME=%s\nE: ID_VENDOR_FROM_DATABASE=%s\nE: ID_MODEL_FROM_DATABASE=%s\n' \
    "$1" "$2" "$3" "$1" "$5" "$6" >>"$db"
  [ "$4" = - ] || printf 'E: DRIVER=%s\n' "$4" >>"$db"
  printf '\n' >>"$db"
}
: >"$db"
record 0000:00:02.0 30000 8086:A7A8 i915 "Intel Corporation" "Raptor Lake-P [UHD Graphics]"
record 0000:01:00.0 30200 10DE:25A2 nvidia "NVIDIA Corporation" "GA107M [GeForce RTX 3050 Mobile]"
record 0000:00:14.3 28000 8086:51F1 iwlwifi "Intel Corporation" "Raptor Lake WiFi"
record 0000:02:00.0 20000 10EC:8168 r8169 "Realtek Semiconductor" "Gigabit Ethernet"
record 0000:00:14.0 c0330 8086:51ED xhci_hcd "Intel Corporation" "USB 3.2 controller"
record 0000:03:00.0 10802 144D:A80D nvme "Samsung Electronics" "PM9C1a SSD"
record 0000:00:1f.3 40380 9999:0001 - "Made-up Audio" "Sound"
record 0000:00:06.0 60400 8086:A74D pcieport "Intel Corporation" "PCIe port"
record 0000:00:1f.0 60100 8086:519D - "Intel Corporation" "LPC controller"
printf '#!/bin/sh\ncat %s\n' "$db" >"$FAKE_BIN/udevadm"
chmod +x "$FAKE_BIN/udevadm"
