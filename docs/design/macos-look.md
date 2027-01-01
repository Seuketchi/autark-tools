# A macOS-like look for Autark ("Frost")

Ticket #40 (LOOK-1), re-scoped on 2026-11-02. The owner chose a macOS-like look on every surface: the bar as a
menu bar, the dock, the launcher as Spotlight, notifications, the lock screen, Settings and the Island. Vorssaint's
own panels, Island and switcher are the reference for those pieces.

**Ground rules**
- Use no Apple assets, and nothing under Apple's licences. That rules out SF Pro, SF Mono, SF Symbols, Apple icons,
  wallpapers, logos and sounds.
- Use no Vorssaint code, CSS or assets.
- Look at screenshots, measure them, then draw our own. Reference images are fetched into a local cache for
  comparison and are **never committed** (see [Acceptance harness](#acceptance-harness)).
- The new look is called **Frost**. "Aqua" and "Liquid Glass" are Apple's names and we don't use them. Frost sits
  beside Linen as a second look in `theme.toml`, so Linen stays available and the change can be reverted.

Every value in this doc is tagged with where it came from:
- **(H)** published in Apple's Human Interface Guidelines.
- **(M)** measured by me from a public screenshot. The Vorssaint README images are 2× captures; values are halved to
  points, and 1 pt = 1 px at scale 1.
- **(E)** my estimate, to be tuned against the reference in the acceptance check.

---

## One pane: the confirmed design (2026-12-24)

The owner picked the direction called "One pane" and kept the Island. It is what Frost draws from now on; where a later
section or an older brief says otherwise, this one wins. It was drawn at 1440 by 900 and has not been signed off on a
device. Linen looks as it did, except that the Island takes the capsule shape there too.

One desktop at two hours, for someone who works in Files and the Terminal all day. Windows are one pane of glass with a
solid sheet laid in. The Island says what is going on, and is where search opens.

**Set aside by the owner on 2026-12-24**, both decided earlier:
- *App windows without blur* (§4.1). App windows and popups are to be blurred, so that their frame can be see-through.
- *A black Control Center* (§3.6). Control Center is glass, like a menu.

The Island stays black, but is a capsule centred 4 px into the bar, and no longer hangs below it.

### In and out

- **Music or the timer:** clicking its side of the Island grows it down into a black card.
- **The launcher:** Super + Space. The Island grows wide and takes what is typed; the results open under it.
- **Another page:** the row of icons at the foot of the open Island. At rest, a click opens the Island on its first page.
- **Out:** a click elsewhere or Escape. It shrinks back to where it was.

### The Island's states

The Island is one component with one variant per state, all solid black (`#000000`) day and night, with no line, rim or
shadow. All hang from the same point: centred on the screen, 4 px into the 32 px bar, so the bar's glass runs round it.

| State | Width x height | Corner | What it holds |
|---|---|---|---|
| Rest | 72 x 24 | 12, half the height | nothing |
| Compact | 240 x 24 | 12, half the height | art and title at the left, timer and its sign at the right; the middle 72 px is kept empty |
| Music | 352 x 124 | 28 | art, title, pause, skip and the page icons |
| Timer | 352 x 124 | 28 | time left, pause, stop and the page icons |
| Launcher | 640 x 56 | 28, half the height | the search sign and what is typed |

- **Round things sit in round ends:** the compact art is a circle, 4 px in from a 12 px end. Opened, the art has a
  12 px corner, 16 px in from a 28 px one.
- **Growing:** width, height and corner move together, from the top centre. The middle 72 px of Compact is Rest, so
  nothing jumps. Reduce motion jumps.
- **One live thing** shows on its one side of Compact. While music is open the timer is out of sight, and comes back
  when the Island shrinks.
- **Page icons:** Clipboard, Files, Recent captures, Scratchpad, Manor, and a grid that opens every page. Icons only;
  the names show on pointing and to a screen reader, and are the ones the pages have. No new words.
- **Launcher results** are a pane of glass 8 px under the Island and as wide as it, radius 18.
- **Caret and focus ring** on the black are `island_accent`.
- What is not drawn (the hover strip, banners, the round quick buttons, the other pages, the launcher's chips, Browse
  and footer) keeps its current look and keeps working. Notifications stay where they are.

### Components and fills

Percent solid, day / night:

| Surface | Token | Fill |
|---|---|---|
| Menu bar | `bar` | 57 / 65 |
| Dock | `glass_thin` | 34 / 28 |
| Island | (black) | 100 / 100 |
| Launcher results, notification, small label | `glass` | 57 / 71 |
| Sidebar, toolbar, title bar, status line | `glass_window` | 57 / 71 |
| Content: list, preview, Terminal text | `surface` | 100 / 100 |
| Menus, app popovers, Control Center | `glass_menu` | 57 / 71 |
| Settings, frame and content | `glass_window` and `surface` | 57 / 71 and 100 / 100 |

- **The window** is one pane (`glass_window`) with its content on a solid sheet inset 8 px, radius 8. Header and
  sidebar have no fill of their own. An app opts in with the classes `app-pane` (the window) and `app-sheet` (the
  content), from the shared sheet `app.css`; an app that has not is as it was. A child of the sheet that paints its own
  fill needs `overflow: hidden` on the sheet to keep the corners.
- **The selected row** is the solid accent. With the green accent that is `#2C6049` with white words by day and
  `#93CDB1` with `#0D1D17` words by night: a green light enough for 3:1 on the night glass is too light for white.
- **Window dots** have a 1 px ring in `text`, inside their 12 px.
- **Dock signs** wear a 1 px ring in the opposite tone.
- **Words on glass** are always the main ink (`text`), quieter by size and weight, never `text2` or `text3`. Words on the
  Island are white.
- **Blur:** one strength everywhere. With blur off, every glass fill is at least 94 % solid.
- **Corners:** window 12, sheet 8, launcher results and notification 18, small label 12, dock 24, the open Island 28.

### Turning the app glass on

App glass ships **off**: `window_blur = false` in `theme.toml`. Until it is on, `glass_window` and `glass_menu` are at
least 94 % solid by day and 95 % by night (at 94 the night window lets what is behind show at 1.24:1, over the 1.20
limit). To turn it on:

1. Copy the `[blur]` section of `data/wayfire/blur.ini` into `wayfire.ini` and have `blur` in `[core] plugins`. It blurs
   app windows and popups as well as the shell.
2. Set `window_blur = true` (and leave `blur = true`) in `theme.toml`.

In that order: a 57 % window with nothing blurring it shows what is behind it sharp. `theme.toml` rejects unknown keys,
so every Autark binary must be rebuilt and restarted together before the key is added to a live file.

### Accessibility

- All words pass 4.5:1 over any wallpaper; words on the Island are 21:1. Icons, dock signs, window dots and the night
  selected row pass 3:1.
- The resting Island is 1.18:1 against the night bar. It carries nothing then.
- By day the selected row's green is 3.99:1 against the glass as drawn, but 2.26:1 over a pure black wallpaper. Its
  white bold word also marks it.
- The Island is 24 px high at its smallest, its page buttons 28, pause and skip 36. The window dots are 12 px and do not
  meet the 24 px target rule.
- The Island's icon buttons carry no words, so each has its name for a screen reader and on pointing. The Island takes
  the keyboard when it opens and gives it back when it closes.

---

## 1. References per surface

Vorssaint is a macOS menu bar app (Swift, GPL-3.0, macOS 14+). It draws only its own panels, Island, switcher,
Command Bar and settings window. Everything else on a Mac is Apple's. So macOS itself is the reference for the bar,
dock, Spotlight, notifications, lock screen and System Settings. Vorssaint is the reference for the drop-down
panels, the Island and the switcher.

| Surface | Our crate | Reference (public) | What to take from it |
|---|---|---|---|
| Menu bar | `autark-bar` | HIG, [The menu bar](https://developer.apple.com/design/human-interface-guidelines/the-menu-bar); [macOS Tahoe newsroom](https://www.apple.com/newsroom/2025/06/macos-tahoe-26-makes-the-mac-more-capable-productive-and-intelligent-than-ever/) | 24 pt tall **(H)**. Fully translucent over the wallpaper (Tahoe). Logo mark at the left, then the app name in bold. Monochrome status items and the clock at the right **(H)** |
| Bar drop-downs (Wi-Fi, volume, battery…) | `autark-bar` | Vorssaint [panel-mixer.png](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/panel-mixer.png), [panel-system.png](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/panel-system.png), [panel-controls.png](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/panel-controls.png), [panel-utilities.png](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/panel-utilities.png) | 358 pt wide panel, radius ≈ 16–18 pt **(M)**, 12 pt padding **(M)**. Uppercase, letter-spaced section labels. Rows grouped in rounded cards a step lighter than the panel. A segmented icon strip at the top |
| Control Center (quick toggles) | `autark-notifyd` (quick toggles), `autark-bar` (button) | [Control Center on Mac](https://support.apple.com/guide/mac-help/mchl50f94f8f/26/mac/26); Vorssaint panel-controls.png | Square-ish tiles in a grid; a lit tile is filled with the accent. Same material as the drop-downs |
| Island | `autark-bar` (`src/island/`) | Vorssaint README and site text: an island "for Macs with or without a camera cutout", with hover expansion. The README has no Island screenshot | A black capsule hanging from the top centre that grows on hover into a rounded panel. We have no notch, so ours is the notchless variant |
| Dock | `autark-dock` | [macOS Tahoe newsroom](https://www.apple.com/newsroom/2025/06/macos-tahoe-26-makes-the-mac-more-capable-productive-and-intelligent-than-ever/), [New software design](https://www.apple.com/newsroom/2025/06/apple-introduces-a-delightful-and-elegant-new-software-design/) | A bottom-centred glass shelf with large radius, rounded-square app icons, small dots under running apps, a divider before recent apps, and magnification |
| Launcher as Spotlight / Command Bar | `autark-launcher` | [Spotlight on Mac](https://support.apple.com/guide/mac-help/mchlp1008/mac); Vorssaint Command Bar (text only) | A floating search capsule in the upper third with no dimmed backdrop. Large type in the field. Results grow below it in the same glass. Filter chips appear as you type (Tahoe) |
| Switcher | `autark-switcher` (not yet in this repo) | Vorssaint [window-switcher.gif](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/window-switcher.gif) | A dark glass tray with a 1 px light edge. Window thumbnails with the app icon at the bottom-right corner and the title below. The current one is ringed in the accent |
| Notifications | `autark-notifyd` | [Get notifications on Mac](https://support.apple.com/guide/mac-help/mchle7f8a9b0/mac), [Notification Center](https://support.apple.com/guide/mac-help/mh40609/mac) | Banners at the top right with the app icon at the left, bold title, body and time, in glass. Stacks per app. The centre slides in from the right with widgets below |
| Lock screen | `autark-lock` | [Lock Screen settings](https://support.apple.com/guide/mac-help/change-lock-screen-settings-on-mac-mh11784/26/mac/26), [Lock the screen](https://support.apple.com/guide/mac-help/lock-the-screen-of-your-mac-mchl8e8b6a34/mac) | The blurred wallpaper. Date and a very large clock at the top centre. Avatar, name and a capsule password field at the bottom centre |
| Settings | `autark-settings` | [Customize your Mac with System Settings](https://support.apple.com/guide/mac-help/change-system-settings-mh15217/26/mac/26); Vorssaint [features-hub.png](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/features-hub.png) | A translucent sidebar with a capsule search at the top. Each pane has a small coloured rounded-square icon with a white glyph. The selected row is filled with the accent. Content is grouped into inset rounded cards with hairline separators. Window buttons sit at the top left |
| Files | `autark-files` | [Organize your files in the Finder on Mac](https://support.apple.com/guide/mac-help/organize-your-files-in-the-finder-mchlp2605/mac); our drawn states in the project's Files design | A toolbar with the view switch and search; a sidebar of places with coloured signs beside one sheet of content; icon, list and gallery views; Quick Look on Space; right-click menus that name their keys. Ours adds a copy card at the lower right and pages that open on a picture (Home, Inbox, Trash, a drive) |
| Window buttons (all our apps) | `autark-common` (`chrome.rs`) | Vorssaint features-hub.png | Three coloured dots at the top left: close, minimise, zoom |
| Notes | `autark-notes` | [Notes User Guide for Mac](https://support.apple.com/guide/notes/welcome/mac); [Spotlight on Mac](https://support.apple.com/guide/mac-help/mchlp1008/mac) for quick open; our drawn states in the project's Notes design | A sidebar of folders, counts and tags; a list with pinned notes first; the note beside them. A header with the search pill and a new-note button. A map of the links under the note and a Graph page. Quick open as a panel over the window. The pages a folder, tag or search opens are paper cards |
| Mail | `autark-mail` | [Mail User Guide for Mac](https://support.apple.com/guide/mail/welcome/mac); our drawn states in the project's Mail design | A sidebar of mailboxes with coloured signs and unread counts; a list of letters under Today, Yesterday and Earlier; one sheet for the open message. Ours opens on All inboxes, shows the unread letters as envelopes, folds a sent one away, and shows which line is broken when mail cannot come |
| Contacts | `autark-contacts` | [Contacts User Guide for Mac](https://support.apple.com/guide/contacts/welcome/mac); our drawn states in the project's Contacts design | A search and a list of faces under letters beside one card of rounded rows. Ours opens on everyone standing in their groups, shows a person under their own hour of the sky, and brings who fits a search forward |

The Apple support pages carry screenshots of the real UI. LOOK-0 picks one image per surface from them and
records its exact URL in `tests/look/refs.txt`. Apple's public pages don't make clear which screenshot shows the lock
screen, Control Center or System Settings best. That pick is part of LOOK-0, and I have not done it.

The three images that best show the look are
[panel-mixer.png](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/panel-mixer.png) (panel
material, cards and controls), [features-hub.png](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/features-hub.png)
(settings window, sidebar and window buttons) and
[window-switcher.gif](https://github.com/vorssaint/vorssaint-utils/raw/main/docs/assets/readme/window-switcher.gif)
(glass over a wallpaper).

---

## 2. Visual language

### 2.1 Colour

Measured from the Vorssaint screenshots **(M)**. All of these are dark mode; the README has no light-mode image.

| Thing | Sample |
|---|---|
| Panel (drop-down) fill | `#181818` |
| Card on the panel | `#292929` |
| Control (pop-up button) | `#434343`; Frost uses the neutral `#3A3A3C` |
| Slider fill (accent) | `#007AFF` |
| Slider track | `#484847` |
| Warning fill ("boost" slider) | `#FF9E33` |
| Settings sidebar | `#2C2A28`, a warm tint; Frost uses the neutral `#2C2C2E` |
| Settings content / title bar | `#2A2928`, the same tint; Frost uses the neutral `#2A2A2C` |
| Settings list row | `#3D3C3B`, separator `#333232` |
| Selected sidebar row | `#3478F6` |
| Window dots (close, minimise, zoom) | `#EC6765`, `#F7CE46`, `#65C466` (anti-aliased centre samples) |

The HIG system colours were updated in June 2025 and are one cross-platform table **(H)**,
[Color](https://developer.apple.com/design/human-interface-guidelines/color):

| | Blue | Red | Orange | Yellow | Green | Mint | Teal | Cyan | Indigo | Purple | Pink | Gray |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Light | `#0088FF` | `#FF383C` | `#FF8D28` | `#FFCC00` | `#34C759` | `#00C8B3` | `#00C3D0` | `#00C0E8` | `#6155F5` | `#CB30E0` | `#FF2D55` | `#8E8E93` |
| Dark | `#0091FF` | `#FF4245` | `#FF9230` | `#FFD600` | `#30D158` | `#00DAC3` | `#00D2E0` | `#3CD3FE` | `#6D7CFF` | `#DB34F2` | `#FF375F` | `#8E8E93` |

The Vorssaint screenshots still render the accent as `#007AFF` (the pre-2025 value). Frost uses the measured
`#007AFF`/`#0A84FF` for the accent, because that is what controls look like on a Mac today. It uses the 2025 table
for the Settings icon tiles and badges.

Colour values are facts, not assets, and copying them is fine.

### 2.2 Materials (translucency and blur)

The HIG ([Materials](https://developer.apple.com/design/human-interface-guidelines/materials)) says:
- Glass is for the control and navigation layer (bars, sidebars, popovers, menus), never for content **(H)**.
- The "regular" material blurs what's behind it and adjusts its luminosity **(H)**.
- "Clear" glass needs a dimming layer over bright content **(H)**.
- macOS blends behind the window or within it **(H)**.

The fills are colour tokens; the blur itself comes from Wayfire (see §4).

| Material | Used for | Day | Night |
|---|---|---|---|
| `bar` | menu bar | `rgba(247,249,249,0.57)` | `rgba(19,30,53,0.65)` |
| `glass_thin` | dock | `rgba(255,255,255,0.34)` | `rgba(42,64,102,0.28)` |
| `glass` | launcher results, notification, small label | `rgba(250,251,251,0.57)` | `rgba(27,43,74,0.71)` |
| `glass_window` | a window's frame: sidebar, toolbar, title bar | `rgba(247,249,249,0.57)` | `rgba(27,43,74,0.71)` |
| `glass_menu` | menus, popovers, Control Center | `rgba(250,251,251,0.57)` | `rgba(27,43,74,0.71)` |
| `glass_thick` | lock-screen cards, OSD, the polkit dialog (not drawn: unchanged) | `rgba(236,236,236,0.84)` | `rgba(44,44,46,0.84)` |
| `glass_app` | alerts, tooltips, and the sidebar of an app that is not a pane yet | `rgba(236,236,236,0.95)` | `rgba(27,35,48,0.95)` |
| `card_on_glass` | grouped rows inside a glass panel | `rgba(255,255,255,0.55)` | `rgba(255,255,255,0.04)` |

**What nothing blurs must read with its backdrop sharp.** `glass_app` always, and `glass_window` and `glass_menu` until
`window_blur` is on, are nearly solid. `frost_app_text_reads_over_unblurred_content` in `theme.rs` holds them over solid
black and solid white: text, headings and section labels at 4.5:1 or more, and what is behind showing at no more than
1.20:1 against itself by night and 1.15:1 by day. 4.5:1 alone would allow about 0.7, where a terminal behind a sidebar
is still easy to read. With `window_blur` on, text and headings still pass 4.5:1 over black and white. The card on
glass is 4 % white by night (it was 7 %): more lightens the night glass over a white wallpaper to under 4.5:1.

Every glass surface also has a 1 px inner highlight (`glass_edge`) and a 1 px outer hairline (`glass_line`). That is
how a Mac panel reads as a lit sheet of glass, and it is the cheapest way to fake Tahoe's specular edge.

### 2.3 Corner radii

| Thing | Radius | Source |
|---|---|---|
| Drop-down / Control Center panel | 18 px | ≈ 16–18 pt **(M)** |
| Card inside a panel | 10 px | ≈ 8–10 pt **(M)** |
| Window | 12 px | ≈ 13 pt **(M)** in the Vorssaint settings window; macOS 26 windows look rounder **(E)** |
| Content sheet in a window | 8 px | One pane |
| Selected row, buttons, pop-up buttons | 6 px | ≈ 6 pt **(M)** |
| Search fields, password field, Spotlight field, chips | capsule (`999px`) | **(M)** features-hub search; Tahoe |
| Dock shelf | 24 px | **(E)** |
| Notification banner | 18 px | **(E)**, same family as the panel |
| App icon tile | 22.5 % of the side, as a continuous-curvature squircle | **(E)** Our own drawing; don't trace Apple's mask |

The HIG publishes no window or panel radius.

### 2.4 Shadows

macOS floats panels and windows on soft, wide, low-alpha shadows. A darker hairline sits close to the edge.

| Level | CSS | Source |
|---|---|---|
| Window, focused | `0 22px 70px rgba(0,0,0,0.35), 0 0 0 1px @glass_line` | **(E)** |
| Window, unfocused | `0 10px 30px rgba(0,0,0,0.22), 0 0 0 1px @glass_line` | **(E)** |
| Panel / banner / Spotlight | `0 10px 32px rgba(0,0,0,0.25), 0 0 0 1px @glass_line` | **(E)** |
| Dock, menu bar | none (glass edge only) | **(E)** |

Layer-shell windows must **leave room for their shadow**. Each panel window needs a transparent margin as large as
the shadow's reach, or the shadow is cut off. The headless test showed this already happens to the Island today: its
22 px shadow is clipped by a 32 px-tall surface.

### 2.5 Spacing

The grid is 4 px. Panels have 12 px padding **(M)**, 8 px between cards, 6–8 px between rows, and 14 px
horizontal padding inside cards **(M)**. Menu bar items are 24 px tall **(H)**, with 10 px horizontal padding and
4 px gaps **(E)**. Menu rows are 22 px **(E)** and list rows 28 px.

### 2.6 Type

The HIG's macOS text styles, in points, which are px at 1× **(H)**,
[Typography](https://developer.apple.com/design/human-interface-guidelines/typography):

| Style | Size / leading | Weight |
|---|---|---|
| Large Title | 26/32 | Regular |
| Title 1 | 22/26 | Regular |
| Title 2 | 17/22 | Regular |
| Title 3 | 15/20 | Regular |
| Headline | 13/16 | Bold |
| Body | 13/16 | Regular |
| Callout | 12/15 | Regular |
| Subheadline | 11/14 | Regular |
| Footnote | 10/13 | Regular |
| Caption 1 / 2 | 10/13 | Regular / Medium |

The face is **Inter 4** (OFL-1.1) instead of SF Pro. Below 20 px use Inter (text optical size); at 20 px and above
(titles, the Spotlight field, the lock-screen clock) use **Inter Display**. Inter is already a choice in
`theme.toml`, but **it is not installed** on the dev machine (`fc-list` finds no Inter), so it must be packaged. Use
tabular numbers for clocks and percentages, as Linen does. Section labels in panels are 11 px semibold uppercase
with +0.06em tracking **(M)**, coloured `text2`.

### 2.7 Icons

- **Status and toolbar glyphs.** macOS uses SF Symbols, which we can't use. Use **Phosphor** (MIT), regular weight
  at 16 px in the bar and 1.5 px strokes elsewhere. Its "regular/fill/duotone" weights cover the filled-when-on
  states that Control Center uses. The alternative is **Lucide** (ISC; icons derived from Feather are MIT). Tabler
  (MIT) and Fluent UI System Icons (MIT) also qualify. **Don't use Remix Icon**: since January 2026 its licence
  forbids use as an app icon or in a competing icon pack.
- **App icons.** These are Autark's own artwork in `~/autark-icons`. Frost puts each on a squircle tile with a
  subtle top-lit gradient and a 1 px inner edge. That is a mask and style we draw ourselves, not Apple's icon
  template. Third-party apps without a square icon get a neutral tile behind their icon.
- **Settings pane icons.** Today these are `icon.rs` glyphs drawn with cairo. Put them on 20 px rounded squares
  filled with the system colours above, with the glyph in white.

### 2.8 Motion

macOS motion is quick and springy, with no long fades.

| Thing | Feel | Implementation |
|---|---|---|
| Drop-downs, Spotlight, banners | Appear in about 150–200 ms with a slight scale from 0.98 and an opacity fade **(E)** | GTK CSS `transition`, plus Wayfire `animate` fade for overlays |
| Island expand / collapse | A spring with a small overshoot, about 300 ms **(E)** | `cubic-bezier(0.34, 1.3, 0.64, 1)`. GTK accepting y > 1 is unverified; check it in LOOK-3 |
| Windows open | A fast zoom, about 200 ms **(E)** | Wayfire `animate`: `open_animation = zoom`, `duration = 200ms` (now 400 ms) |
| Minimise | A genie-like squeeze into the window's dock icon and back out of it, about 300 ms | `autark-dock` tells Wayfire where each window's icon is; Wayfire `animate`: `minimize_animation = squeezimize`, `squeezimize_duration = 300ms linear` (`data/wayfire/animate.ini`) |
| Dock magnification | Already exists | Keep it; ease the release |
| Reduce motion | Everything instant | Already handled by `theme.rs` (`transition-duration: 0s`) |

Use one easing curve for standard moves: `cubic-bezier(0.25, 0.1, 0.25, 1)` **(E)**.

---

## 3. Mapping onto the theme system

### 3.1 How it works today

`autark_common::theme`, in `crates/autark-common/src/theme.rs`:
- `Theme` is `theme.toml`: `theme`, `accent`, `wallpaper`, `text_size`, `font`, `reduce_motion`, `contrast`.
- `Palette::linen(dark, accent, contrast)` gives 20 colour tokens that `install()` emits as `@define-color` lines.
  The tokens are `ground surface sidebar border text text2 text3 heading faint accent on_accent accent_soft
  accent_text wall bar raised danger warning good shadow`.
- `adjust()` swaps the font stack, scales `font-size:` values and boosts `alpha(@text, …)` for contrast.
- `chrome::CSS` styles the window buttons.
- `write_gtk_css()` writes `gtk-4.0/gtk.css` for libadwaita apps.

GTK CSS `@define-color` covers colours only. Lengths (radii, spacing) are hard-coded in each crate's CSS. On GTK
4.22.4, the runtime here, **CSS custom properties parse** without errors: `:root { --r: 18px }` with
`border-radius: var(--r)`, and also `var(--missing, 12px)`. I checked with a throwaway GTK program. That GTK also
reported no error for an undefined `@colour` means parse-clean doesn't prove the value applies. LOOK-1's first step
is to confirm in a screenshot that a `var()` radius really renders.

### 3.2 `theme.toml` additions

```toml
look = "frost"     # "linen" (today) or "frost". New; default "linen" until the Frost tickets land, then "frost"
blur = true        # New. Ask Wayfire to blur glass; false makes every glass fill near-opaque
window_blur = false # true once Wayfire blurs app windows and popups (data/wayfire/blur.ini): see One pane
controls = "dots"  # New. "dots" (coloured, top left: Frost) or "quiet" (Linen's grey buttons, top right)
font = "Inter"     # Existing. Frost's default becomes Inter
accent = "blue"    # Existing key. Frost's default is blue
```

- `Theme::palette()` picks `Palette::linen` or the new `Palette::frost`.
- Accent names map across: `sage→green`, `teal→teal`, `plum→purple`, `coral→red`, `stone→graphite`, `blue→blue`.
  Frost adds `orange`, `pink`, `yellow` and `graphite`, as Apple's accent row does.
- `deny_unknown_fields` is on, so old binaries reject the new keys. All crates must be rebuilt together. Note this
  in the LOOK-1 PR.

### 3.3 Existing tokens: Frost values

| Token | Frost light | Frost dark | Note |
|---|---|---|---|
| `ground` | `#F2F4F3` | `#1B2330` | window background, opaque |
| `surface` | `#FCFCFB` | `#151C27` | the content sheet |
| `sidebar` | `#F2F4F3` | `#1B2330` | opaque fallback; a see-through sidebar uses `glass_window` or `glass_app` |
| `border` | `#DDE2E0` | `#2C3645` | |
| `text` | `#17201D` | `#F1F4F5` | |
| `text2` | `#48554F` | `#B9C4CF` | 4.5:1 on every ground and button fill; not for words on glass |
| `text3` | `#5F5F63` | `#A5A5AA` | 4.5:1 on every ground; the HIG gray `#8E8E93` is not |
| `heading` | `#151E1B` | `#F1F4F5` | the main ink, so that it reads on glass; a step darker by day, for the Terminal's coloured backgrounds |
| `faint` | `#C7C7CC` | `#48484A` | |
| `accent` | `#007AFF` | `#0A84FF` | blue, the default, **(M)**, see §2.1; drawn up to a fifth darker where that lets white read on it (`readable_fill`). Green (and `sage`) is `#2C6049` / `#93CDB1` |
| `on_accent` | `#FFFFFF` | `#FFFFFF` | `#1D1D1F` on a light accent (yellow, teal, orange); `#0D1D17` on the night green. Only for text on `accent`: it is not "white" |
| `accent_soft` | `mix(accent, surface, 0.16)` | `mix(accent, surface, 0.22)` | as Linen does it |
| `accent_text` | `#0062CC` | `#4DA3FF` | a start: moved towards black or white until it reads at 4.5:1 on every ground and on `accent_soft`. Links, marks and the focus ring |
| `wall` | `#D9DEE6` | `#1C1C1E` | fallback behind the wallpaper |
| `bar` | see §2.2 | see §2.2 | |
| `raised` | `#F5F5F7` | `#161D29` | by night no lighter than the sheet, so that a field on a card stands off it; the hairline draws the card |
| `danger` | `#AB2528` | `#FF9597` | the HIG red **(H)**, deeper or lighter so it reads as text; the pure red is `sys_red` |
| `on_danger` | `#FFFFFF` | `#1D1D1F` | text and symbols on `danger` |
| `warning` | `#9B5600` | `#FF9230` | Light is darkened for text on white; dark **(H)** |
| `good` | `#1F7734` | `#30D158` | Light is darkened for text on white; dark **(H)** |
| `shadow` | `#000000` | `#000000` | |

For `contrast = true`, raise text2/text3/border/faint as Linen does, and raise every glass alpha to ≥ 0.92 (`glass_window`
and `glass_menu` to ≥ 0.94 by day and 0.95 by night, as with `window_blur` off).

### 3.4 New tokens

**Colours** (emitted as `@define-color` like the rest; Linen gets values too, so shared CSS works in both looks):

| Token | Frost light | Frost dark | Linen value (so CSS keeps working) |
|---|---|---|---|
| `glass_thin` | §2.2 | §2.2 | Linen `bar` |
| `glass` | §2.2 | §2.2 | `alpha(surface, 0.94)` |
| `glass_window` | §2.2 | §2.2 | `glass_app` |
| `glass_menu` | §2.2 | §2.2 | `glass` |
| `glass_thick` | §2.2 | §2.2 | `alpha(sidebar, 0.94)` |
| `glass_app` | §2.2 | §2.2 | `alpha(sidebar, 0.94)` |
| `island_accent` | `#93CDB1` | `#93CDB1` | `accent` |
| `card_on_glass` | `rgba(255,255,255,0.55)` | `rgba(255,255,255,0.04)` | `raised` |
| `glass_edge` | `rgba(255,255,255,0.90)` | `rgba(255,255,255,0.42)` | `transparent` |
| `glass_line` | `rgba(28,42,51,0.12)` | `rgba(0,0,0,0.24)` | `alpha(text, 0.10)` |
| `control` | `#E9EDEB` | `#263041` | `alpha(text, 0.06)` |
| `control_hover` | `#DDE2E0` | `#34415A` | `alpha(text, 0.12)` |
| `track` | `#D1D1D6` | `#3C4860` | `alpha(text, 0.12)` |
| `selection_inactive` | `#DCDCDC` | `#3A465C` | `alpha(text, 0.08)` |
| `dot_close` / `dot_minimize` / `dot_zoom` | `#EC6765` / `#F7CE46` / `#65C466` **(M)** | same | unused |
| `sys_red`, `sys_orange`, `sys_yellow`, `sys_green`, `sys_mint`, `sys_teal`, `sys_cyan`, `sys_blue`, `sys_indigo`, `sys_purple`, `sys_pink`, `sys_gray` | HIG light **(H)** | HIG dark **(H)** | same as Frost |

When `blur = false`, glass fills are raised to alpha 0.94 so text stays readable without blur.

`Palette::tokens()` changes from `[_; 20]` to the new length. Every caller that matches on it needs to change.

**Lengths** are emitted by `install()` as CSS custom properties on `:root`, before each crate's CSS:

```css
:root {
  --radius-window: 12px;  --radius-panel: 18px;  --radius-card: 10px;
  --radius-control: 6px;  --radius-capsule: 999px; --radius-dock: 24px;  --radius-sheet: 8px;
  --space-1: 4px; --space-2: 8px; --space-3: 12px; --space-4: 16px; --space-5: 20px; --space-6: 24px;
  --bar-height: 32px;     --row-height: 28px;     --menu-row: 22px;
  --shadow-panel: 0 10px 32px rgba(0,0,0,0.25);
  --shadow-window: 0 22px 70px rgba(0,0,0,0.35);
  --ease: cubic-bezier(0.25, 0.1, 0.25, 1);
  --ease-spring: cubic-bezier(0.34, 1.3, 0.64, 1);
  --dur-fast: 150ms; --dur: 200ms; --dur-spring: 300ms;
}
```

Linen emits its current values (16px panels, 8px controls, 31px bar…), so moving a crate onto `var()` changes
nothing under Linen. That lets each crate ticket land without breaking Linen.

**Font stack:** `font_stack()` gets `"Inter Display"` for display sizes. Add a `.display` class convention: crates
put it on large labels, and `adjust()` maps it to `font-family: "Inter Display", "Inter", sans-serif`.

### 3.5 Shared chrome and GTK apps (`autark-common`)

- `chrome.rs`: with `controls = "dots"`, `controls()` packs at `PackType::Start` with layout `close,minimize,maximize:`.
  Each button is drawn as a 12 px circle in `@dot_*`, with the glyph shown only while the pointer is over the group.
  This is a CSS circle with our own glyph, not an Apple asset. Many free GTK themes use the same convention; the
  owner can switch back to `quiet`.
- `write_gtk_settings`: `gtk-decoration-layout` follows `controls` (`close,minimize,maximize:` for dots).
- `write_gtk_css`: write Frost's colours for libadwaita apps. Add `window { border-radius: var(--radius-window) }`
  only if libadwaita accepts it; otherwise leave libadwaita's own radius alone, since it is close already.

### 3.6 Per-crate CSS and layout changes beyond tokens

| Crate | File(s) | Changes beyond swapping tokens |
|---|---|---|
| `autark-bar` (bar) | `bar.css`, `main.rs`, `logo.rs`, `clock.rs` | `min-height` 32 (`--bar-height`); `bar` fill with no bottom border (Tahoe's bar is borderless; `glass_thin` leaves the text under 2:1 over a picture of the other shade). Item padding 10 px; status glyphs 16 px Phosphor. App name in bold right after the logo, as macOS shows the app menu. The clock keeps today's "Mon 2 Nov 13:41" format. Add a Control Center button (two-toggle glyph) before the clock to open notifyd's quick toggles |
| `autark-bar` (drop-downs) | `bar.css` (`popover.panel`), `wifi/`, `volume.rs`, `battery.rs`, `menu.rs` | Rebuild each panel the Vorssaint way: `glass` panel, 18 px radius, 12 px padding, an uppercase section label, rows grouped in `card_on_glass` cards, sliders with a 6 px `track` and a white round knob. Remove the GTK popover arrow (`has-arrow = false`). Panels hang 6 px under the bar |
| `autark-bar` (Island) | `island/island.css`, `island/mod.rs` | Sizes and place as in One pane above. Black (`#000`) in both modes, with no 0.55-opacity grey. Strip and expanded states grow with `--ease-spring`. Expanded content is white on black, buttons use `rgba(255,255,255,0.12)`. No shadow |
| `autark-dock` | `dock.css`, `main.rs` | `glass_thin` shelf, 24 px radius, `glass_edge` inset, no border. Icons on squircle tiles. 4 px dots in `text` under running apps. A 1 px divider before running/recent apps exists already. Tooltip becomes a small `glass` capsule above the icon |
| `autark-launcher` | `launcher.css`, `main.rs`, `search.rs`, `apps.rs` | Drop the `.backdrop` dim (alpha 0) so the whole screen isn't blurred. Move the dialog to about 22 % of the screen height. Width 680 px. A capsule field 52 px tall with a 22 px Inter Display placeholder and a magnifier glyph at the left. Empty state is the field only; results grow below inside the same `glass` panel, with an `accent` selected row and `--radius-control`. Category chips ("Apps", "Files", "Actions", "Clipboard") as capsules under the field once typing starts. |
| `autark-notifyd` | `notifyd.css`, `card.rs`, `centre.rs`, `main.rs` | Banners: 344 px wide **(E)**, `glass`, 18 px radius, a 32 px app icon at the left, bold 13 px title, 13 px body, time at the top right in `text3`, and a close × that shows on hover at the top left. Stacks show two offset cards behind. Centre: no outer panel; cards float on glass directly over the wallpaper. The widgets grid uses 18 px tiles. Quick toggles become Control Center tiles: round `control` buttons that fill with `accent` and turn white when on, label below |
| `autark-lock` | `lock.css`, `main.rs` | Background: the **wallpaper blurred by the client** (see §4.3), dimmed 20 %. Date (17 px semibold) above a 96–120 px Inter Display clock at the top centre. Avatar 64 px, name, and a 30 px-tall capsule password field in `glass_thick`, all at the bottom centre. Notifications sit under the clock as `glass_thick` cards |
| `autark-settings` | `settings.css`, `main.rs`, `ui.rs`, `icon.rs`, `panes/appearance.rs` | The window background is transparent under the sidebar and the sidebar uses `glass_window`, so Wayfire's toplevel blur shows the desktop through it. Capsule search at the top of the sidebar. Nav rows get 20 px `sys_*` tiles with white glyphs, and the selected row is filled with the accent and has 6 px radius. Groups are inset cards (`--radius-card`) with separators indented past the icon. Window dots at the top left. Appearance pane: add Look (Linen / Frost), Blur (on/off) and Window buttons (dots / quiet) |
| `autark-files` | `files.css`, `views.rs`, `icons.rs`, `thumbnails.rs` | The views take the window's accent. Folders are drawn in the accent itself (the widget's CSS `color`, as the sidebar glyphs do: front face = accent, back = the accent 22 % darker) with a white emblem for Desktop, Documents, Downloads (the Inbox), Pictures, Music, Videos, Apps and the PARA folders. Pages carry a glyph for their kind (document, picture, play, note, archive, code) and the extension on a badge. Links wear a small arrow, a broken link is drawn at 45 % opacity, and Show Hidden dims hidden items to 50 %. On a selected row the folder turns `on_accent`. Rows and tiles ease `background-color` over `--dur-fast`/`--ease` (nothing at rest; `reduce_motion` stops them, and the Icons/List crossfade); a folder that would take a drop gets a 2 px accent outline and a 16 % accent fill. The list's columns resize, sizes are right-aligned with tabular figures, Kind is 210 px. A rename is a field on the item itself (1 px accent border, 3 px accent halo). Icon view: Ctrl+= / Ctrl+- step 48/64/80/96/128 px, Sort By in the empty-space menu, both kept in `state`; typing a name selects it. Thumbnails: only for items on screen, two at a time, never a FIFO or device; PDFs and videos through an installed `.thumbnailer` |
| `autark-osd` | its CSS | A rounded `glass_thick` HUD with a 4 px `track` bar, placed where the macOS volume HUD sits (top right in Tahoe) **(E)** |
| `autark-common` | `theme.rs`, `chrome.rs`, `wallpaper.rs` | §3.2–3.5, plus the Frost wallpaper (§5) |
| everything else | per-app CSS | Picks up tokens and `var()` only. Per-app layout is a follow-up, not in this split |

---

## 4. What Wayfire can do, and where the look must degrade

Facts checked against Wayfire **0.11.0** on this machine (wlroots 0.20.2) and its `metadata/blur.xml`,
`metadata/animate.xml` and source.

### 4.1 Blur works on layer-shell, and I tested it

Wayfire's `blur` plugin blurs any view matching `blur_by_default`. The default, `type is "toplevel"`, **leaves
layer-shell surfaces out**. Layer-shell maps to types as follows: TOP is `panel`, OVERLAY is `overlay`, and
BACKGROUND/BOTTOM are `background`.

I ran it headless (`WLR_BACKENDS=headless WLR_RENDERER=gles2`, `WLR_RENDER_DRM_DEVICE` set to the Intel GPU's node) with the
real `autark-wallpaper`, `autark-bar` and `autark-dock` over a high-contrast striped wallpaper:
- `blur_by_default = all`: the bar and the dock's shelf are frosted, and the stripes outside the dock's rounded
  corners stay sharp.
- `blur_by_default = type is "toplevel"`: the stripes show through the bar and dock unblurred.
- `window-rules/list-views` over IPC reported `autark-bar` (`panel`), `autark-dock` (`panel`), `autark-island`
  (`overlay`) and `autark-wallpaper` (`background`). The app-id is the layer-shell namespace.

Blur strength follows each pixel's alpha: `clamp(a / alpha_threshold) ^ alpha_exponent`. Transparent margins and
the area outside rounded corners get no blur, and opaque pixels skip it. Shapes are therefore free; the dock's full
1280 px-wide surface only blurs under the shelf.

The `[blur]` values live in `data/wayfire/blur.ini`; Wayfire's `blur` plugin also has to be listed in `[core] plugins`.
Settings can set the values live over IPC, as `autark-settings/src/wayfire.rs` already does for keyboard options.

**The rule** is `data/wayfire/blur.ini`, a `[blur]` section to copy into `wayfire.ini` (as `decoration.ini` is). It blurs
the bar, the dock and the other panels, the overlays but not the Island, Autark's own app windows (`org.autark.`) and
popups. It goes with `window_blur = true` (see One pane).

Before One pane, app windows other than Settings were left unblurred (a copy of that rule is in
`crates/autark-keys/tests/fixtures/wayfire.ini`): blurring them all was tried and dropped, as it cost 1.4 to 1.8 times
the GPU time and 4 to 5 times the CPU while an app animates, for a gain hardly visible through a 0.95 fill, and
`blur_by_default = all` did not reach popovers. The owner set that aside on 2026-12-24; `tests/power/gpu.sh` measures
what the new rule costs.

### 4.2 Limits and degradations

| macOS does | Wayfire / GTK can | Frost does instead |
|---|---|---|
| Blur behind any glass | Blur behind, with the **GLES2 renderer only**. With pixman or Vulkan the plugin logs "requires GLES2" and turns itself off | `blur = false` in `theme.toml` (and a Settings switch) raises glass alpha to 0.94. Settings (LOOK-8) shows the Blur switch off and greyed out when Wayfire reports no blur plugin over IPC |
| Clients ask for blur | No client protocol: Wayfire implements neither `ext-background-effect-v1` nor KDE's blur, and gtk4-layer-shell has no blur API | Blur is chosen in config by type/app-id plus pixel alpha, which covers us (§4.1) |
| Per-material blur strength (menu vs HUD vs sidebar) | One global method and radius for all views | One blur radius; materials differ only in fill alpha and colour |
| Vibrancy (text and glyphs blended with what's behind) | None | Plain text colours with enough contrast; `text2` instead of vibrant grey |
| Liquid Glass refraction, specular rim, lensing | None | A 1 px `glass_edge` highlight on top plus a 1 px `glass_line` hairline. The Liquid Glass look is not attempted |
| Within-window blur (toolbars over scrolling content) | None. Blur is only behind a whole surface | Opaque toolbars with a hairline when content scrolls under them |
| Lock screen over a blurred desktop | `ext-session-lock` hides every other surface, so compositor blur has nothing to blur | `autark-lock` blurs the wallpaper itself: downscale ×8, box-blur 3 passes in cairo, upscale, cached per output and wallpaper |
| Shadows on any window | No `winshadows`/`pixdecor` installed (they're in wayfire-plugins-extra), and `decoration` has no radius or shadow | Our apps use client-side decorations (`preferred_decoration_mode = client`), so GTK draws their corners and shadows. Server-decorated and X apps stay square |
| Rounded corners on every window | Same: client-side only | Same. libadwaita apps already draw their own rounded corners |
| Shadow pixels blur a little | Partial blur at low alpha | `alpha_exponent = 2.0` (E); check in LOOK-2 for halos |
| Global app menu (File, Edit…) in the bar | GTK4 apps export no menus. `kde-appmenu` exists but only serves KDE apps | Bar shows the logo and the bold app name only; clicking the name opens a small menu of window actions (Hide, Quit) |
| A notch | No notch | The Island is a capsule at the bar's centre, 4 px into it, with the bar's glass round it |
| Open/close animations for panels | `animate`: `fade` for overlays (default `fade_enabled_for = type equals "overlay"`) and `zoom` for toplevels | GTK CSS transitions inside the surface plus Wayfire's fade. Set `duration = 200ms`, `minimize_animation = squeezimize` |
| Blur costs nothing visible | Kawase blur repaints the region on every damaged frame | Keep iterations ≤ 3. The pulsing Island dot already redraws every frame; under blur, measure GPU cost on the laptop in LOOK-2 |

---

## 5. Assets that would be Apple's, and the free alternatives

| Apple asset | Free alternative | Licence |
|---|---|---|
| SF Pro / SF Pro Display | **Inter 4.1** with the `opsz` axis, or static **Inter Display** for ≥ 20 px ([rsms/inter](https://github.com/rsms/inter/releases/tag/v4.0)) | SIL OFL-1.1 |
| SF Pro Rounded (some clocks and widgets) | None needed; use Inter Display | n/a |
| SF Mono | **Geist Mono**, already installed ([vercel/geist-font](https://github.com/vercel/geist-font)); or JetBrains Mono | OFL-1.1 (both) |
| SF Symbols | **Phosphor** ([phosphor-icons/core](https://github.com/phosphor-icons/core)); or Lucide ([licence](https://github.com/lucide-icons/lucide/blob/main/LICENSE)), Tabler ([tabler-icons](https://github.com/tabler/tabler-icons)) | MIT; Lucide ISC (+MIT for Feather-derived icons); Tabler MIT |
| Apple app icons (Finder, Safari, Settings…) | Autark's own icons in `~/autark-icons`, on our squircle tile | Autark's |
| macOS icon theme look for third-party apps | Keep Adwaita/hicolor. Don't use WhiteSur: it is GPL-3.0 and bills itself as a "MacOS Big Sur style" clone, which is the imitation we want to avoid. Papirus and Colloid are GPL-3.0 alternatives if a full theme is wanted | GPL-3.0 (an installed icon theme isn't linked, so it's usable) |
| macOS wallpapers (Tahoe, Sequoia…) | **Draw our own**, as `wallpaper.rs` already does for Linen/Ridge/Dusk/Daylight: a new "Frost" scene of large soft colour fields and gradients, light and dark variants. No picture files. Unsplash photos are allowed by its [licence](https://unsplash.com/license) but can't be bundled into a competing collection, so don't ship them | Autark's |
| Apple logo in the menu bar | The Autark Loop logo (already there) | Autark's |
| System sounds | Out of scope; keep Autark's chime | Autark's |
| Traffic-light glyphs | Our own CSS circles and ×/–/+ strokes (§3.5) | Autark's |

---

## 6. Implementation tickets

Every ticket owns its crates exclusively, so tickets run in parallel after LOOK-1. The one exception is LOOK-9:
it touches `autark-common/src/wallpaper.rs`, so it runs after LOOK-1 merges. Ticket numbers here are local;
head-chef assigns board numbers.

Each acceptance check uses the [harness](#acceptance-harness). The check passes when:
1. `tests/look/shoot.sh <surface> light` and `… dark` produce screenshots,
2. the side-by-side with the reference (`tests/look/compare.sh <surface>`) is reviewed by a person or a vision
   model and the listed points match, and
3. `tests/look/measure.py` passes the listed numeric checks, within ±2 px and ±6 per colour channel unless stated.

| # | Title | Owns | Depends on | Acceptance (headless Wayfire vs reference) |
|---|---|---|---|---|
| **LOOK-0** | Screenshot harness | `tests/look/` (new: `shoot.sh`, `compare.sh`, `measure.py`, `refs.txt`, `.gitignore`) | n/a | `shoot.sh bar light` makes `out/bar-light.png` at 1280×800 in < 30 s on this machine. `refs.txt` lists one public reference URL per surface, and `compare.sh` fetches it into `~/.cache/autark-look/` (never into git) and writes a side-by-side. `measure.py` can sample a pixel, measure a bar height and measure a corner radius |
| **LOOK-1** | Frost tokens, `look`/`blur`/`controls` keys, length variables, window dots | `autark-common` (`theme.rs`, `chrome.rs`) | n/a | Unit tests: `Palette::frost` light/dark values match §3.3–3.4, and Linen's values are unchanged. `var()` renders, shown by a test window with `border-radius: var(--radius-panel)` whose corner `measure.py` reads as 18 px. Under Linen, every surface's screenshot is pixel-identical to before. A Frost test window shows three dots at the top left in `#EC6765/#F7CE46/#65C466` |
| **LOOK-2** | Wayfire blur, animations and fallback | Autark repo: `config/wayfire/wayfire.ini` (the `[core] plugins`, `[blur]` and `[animate]` sections) | n/a (can land before LOOK-1) | Striped-wallpaper shot (`shoot.sh blur`): the stripe contrast under the dock shelf drops by ≥ 80 % against the same shot with blur off, and stays sharp 2 px outside its corners. No visible halo around a panel shadow. With `WLR_RENDERER=pixman`, the session still starts |
| **LOOK-3** | Menu bar, drop-downs and Island | `autark-bar` | LOOK-1 | Bar is 24 px tall **(H)** and blurred, with no bottom border. Wi-Fi and volume panels (opened with `stipc` clicks) side by side with `panel-mixer.png` match on 18 px radius, 12 px padding, uppercase label and card grouping. Island at rest is a black capsule centred 8 px under the bar, and its shadow isn't clipped. Light + dark |
| **LOOK-4** | Dock | `autark-dock` | LOOK-1 | Shelf radius 24 px, blurred, with squircle tiles and running dots, compared with the Tahoe dock reference. Magnification still works (`stipc` pointer move) |
| **LOOK-5** | Spotlight-style launcher | `autark-launcher` | LOOK-1 | Empty state: one capsule field at about 22 % of the height, 680 px wide, with no dimmed backdrop (the pixel 100 px left of the field equals the wallpaper ±6). After typing "te" with `stipc`, results grow below in the same panel, the first row is accent-filled, and chips show. Compared with the Spotlight reference |
| **LOOK-6** | Notifications, Notification Center, Control Center tiles | `autark-notifyd` | LOOK-1 | `notify-send` on the private bus gives a banner at the top right that is 344 px wide, radius 18, with icon left and bold title. The centre with three notifications from one app shows a stack. Quick toggles render as round tiles with the on-state accent fill. Compared with the Apple notifications and Control Center references |
| **LOOK-7** | Lock screen | `autark-lock` | LOOK-1 | `autark-lock` started headless: the screenshot shows the blurred, dimmed wallpaper (stripe contrast down ≥ 80 %), the clock at the top centre, and a capsule field at the bottom centre. Compared with the Lock Screen reference. Unlock still works. Capturing while locked is **unverified**: LOOK-0 finds out whether screencopy shows the lock surface, and if not this check uses the lock's own `--preview` window (add it) |
| **LOOK-8** | System Settings look and Appearance options | `autark-settings` | LOOK-1 | The sidebar is translucent (striped wallpaper shows blurred through it), with capsule search, coloured pane tiles, an accent-filled selected row, inset grouped cards, and dots at the top left. Compared with `features-hub.png` and the System Settings reference. The Appearance pane switches Linen ↔ Frost live |
| **LOOK-9** | Frost wallpaper | `autark-common/src/wallpaper.rs`, `autark-wallpaper` | LOOK-1 merged | A new `frost` scene, light and dark, drawn in code. Compared beside the Tahoe newsroom wallpaper for mood only, not shape. No image files are added to git |
| **LOOK-10** | OSD HUD | `autark-osd` | LOOK-1 | The volume HUD in `glass_thick` with a 4 px track, compared with the macOS volume HUD reference |
| **LOOK-11** | Switcher | `autark-switcher` (on its own branch; starts when it merges) | LOOK-1, LOOK-2 | Side by side with `window-switcher.gif` frame 20: dark glass tray, 1 px light edge, accent ring on the current thumbnail, app icon at the thumbnail's bottom right, title below |
| **LOOK-12** | Fonts and icons packaged | Autark repo `scripts/pkg/` (new `inter.sh`, `phosphor.sh`) | n/a | `fc-list` shows Inter and Inter Display. Phosphor's symbolic SVGs are installed as an icon theme that GTK can find. Licences are recorded in the package notes |

Order: LOOK-0, LOOK-1, LOOK-2 and LOOK-12 first, in parallel. Then LOOK-3 to LOOK-8 and LOOK-10 in parallel. LOOK-9
comes after LOOK-1, and LOOK-11 after the switcher lands. When all are done, flip the `look` default to `frost`.

### Acceptance harness

This is what worked on this machine on 2026-11-02:

```sh
# a private session bus: autark tools are single-instance on D-Bus, so without this they hand off to the
# real session's copies and exit
dbus-run-session -- sh -c '
  export HOME=$tmp/home XDG_CONFIG_HOME=$tmp/home/.config        # isolated theme.toml, screenshot folder
  export WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_RENDER_DRM_DEVICE=$node   # picked by driver, see the notes
  unset WAYLAND_DISPLAY DISPLAY
  wayfire -c $tmp/wayfire.ini &          # plugins = blur ipc ipc-rules (+ stipc for input); output 1280x800
  # read the socket name from Wayfire's log ("Using socket name wayland-N"), export WAYLAND_DISPLAY
  autark-wallpaper & autark-bar & autark-dock &
  sleep 3; autark-shot screen            # lands in $HOME/Pictures/Screenshots
'
```

Notes:
- The render node is picked by driver, not by number: NVIDIA's fails EGL init here, and the numbers can swap at a boot.
  `tests/look/session.sh` takes the first `i915`, `xe` or `amdgpu` node unless `WLR_RENDER_DRM_DEVICE` is set.
- `XDG_RUNTIME_DIR` must be a short path, because a Wayland socket path over 108 bytes fails.
- `grim` isn't installed; `autark-shot screen` works as the capture tool.
- Wayfire's `stipc` plugin (installed) gives scripted pointer and keyboard input for opening popovers and typing in
  the launcher.
- Fix the clock (`faketime`, or a test hook in the bar) so that shots compare.

---

## 7. Open points

1. **Trade dress.** Colour dots at the top left and a top-centre black Island are conventions many free themes
   use, but they are the most Mac-like pieces. `controls = "quiet"` keeps an exit.
2. **Measured values are dark-mode only.** Vorssaint's README has no light screenshots, so Frost-light values are
   estimates **(E)** until LOOK-0 has Apple light-mode references.
3. **GTK `var()`** parses on 4.22.4 but isn't yet proven to render (LOOK-1's first check). If it doesn't, fall back to
   `adjust()` substitution of placeholder lengths, as it already does for font sizes.
4. **macOS 27 "Golden Gate"** is current on apple.com and adds a Liquid Glass intensity slider. Frost tracks Tahoe-era
   visuals; nothing here depends on 27.
