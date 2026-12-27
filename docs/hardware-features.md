# Hardware: what the app does

The Hardware window (`autark-hw`) shows what needs attention, the laptop's own controls and every device. This file
covers what it does beyond what the kernel's standard interfaces offer; `hardware/README.md` has the rest.

## Keyboard light

A card shown when the laptop has MSI's four-zone "MysticLight MS-1565" controller (USB `1462:1601`), which no kernel
driver runs. It is separate from "Keyboard backlight" above it, which is the embedded controller's four levels.

| Control | What it does | Used by |
| --- | --- | --- |
| Effect | Off, Static, Breathing, Colour cycle, Wave | |
| Wave direction | Left or Right, the way the wave travels | Wave |
| Colours | One for each zone, left to right | Static, Breathing |
| Same colour for all zones | A colour picked for one zone is every zone's | Static, Breathing |
| Speed | A cycle of 12 seconds (0 %) down to 3 (100 %) | Breathing, Colour cycle, Wave |
| Brightness | Dims the colours themselves | all but Off |

Colour cycle and Wave run through a fixed rainbow. A pick is sent at once, a slider when it is let go.

**The choice.** The keyboard can't be asked what it shows, so the window shows what was last picked there, kept in
`~/.config/autark/keyboard-light.toml`. Opening the window sends nothing. `autark-hw watch` sends the saved choice
once at login. OpenRGB marks the controller as saving its settings itself, so this may never be needed; that has not
been checked on the keyboard.

**Permission.** The controller's `hidraw` node is root's. `./install.sh --root` installs
`/usr/lib/udev/rules.d/70-autark-kbd-light.rules`, which gives whoever is at the machine that one device and no other.
Until then the card says it is not allowed yet. Rolling the root pieces back removes the rule; access already given
lasts until a reboot.

**How it talks to the keyboard.** Two 64-byte HID feature reports (`crates/autark-hw/src/kbd_light.rs`): one names the
zones, one the effect, its cycle and its keyframes. `hidraw` numbers move as devices come and go, so the controller is
looked for at each pick and the node is asked who it is before anything is written: all but USB `1462:1601` is refused. The byte layout was learnt from
[OpenRGB's controller](https://gitlab.com/CalcProgrammer1/OpenRGB/-/tree/master/Controllers/MSIKeyboardController/MSIKeyboard1565Controller)
(GPL-2.0-or-later); the code here is our own.

**Not yet tried on the real keyboard.** The tests check the bytes against that layout with a stand-in device. One
OpenRGB report describes an MSI Mystic Light device becoming unresponsive after an effect was sent, so try Static first.
