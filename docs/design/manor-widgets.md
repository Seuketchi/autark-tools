# Autark Manor widgets: spec for direction D, "Manor at home, rich" (read-only v1)

**The Widgets tab is gone.** It went with the notification panel. The Manor's cards are on the desktop now, drawn as the
desktop's widgets are (`crates/autark-notifyd/src/widgets/manor/`), and this file's colours, sizes and checks for the
tab are the record of the first design, not of what is drawn. Never money or approvals still holds for the desktop. The
Island's page is as written here.

File: `autark-manor-widgets.figcraft`, same folder. No images are exported, at the owner's request.
Direction D joins A (the wall's warm colours, Figtree, big light numerals, round shapes) with C's detail (the day line, power by the hour, progress and budget bars).
Read from `origin/main` 815dca7. The local checkout (`monitor-session-apps`) is older and has no Island.

| Page | Shows |
| --- | --- |
| D Widgets tab | the six cards: Fresh, Stale, Empty, Offline, in all four looks |
| D Island | the Manor page: money masked, money shown, Stale, Empty, Offline, and the closed Island, in all four looks |
| D parts | the components; each card and tile is one component with a State variant |
| A, B, C, Direction parts | the earlier directions, for reference |

The looks are one variable collection, `Manor`, with four modes. Rounds 1 to 3 are in the file's version history.

## 1. Rules

1. **One hero number per card,** in light numerals (weight 300). Any chart or progress is smaller and beside or below it.
2. **One solid colour block per surface.** In the Widgets tab it is Fridge power; in the Island it is Alfred asks. Everything else sits on a neutral warm card.
3. **Solid means live.** A solid block turns neutral when it is stale, empty or offline.
4. **Colour marks the category:** icon, hero number and chart. Names and details stay neutral. Meal and event times use the wall's warm time colour.
5. **Never money or approvals in the Widgets tab.** No buttons in v1, apart from showing and hiding Money.

## 2. Data needed from the wall

Field names are mine; map them to the wall's own. **New** marks what direction A alone did not need.

| Source | Field | Type | Used for | |
| --- | --- | --- | --- | --- |
| each source | `updated_at` | time | "as of", "Offline since" | |
| calendar | `events[].title` | text | next three events | |
| calendar | `events[].start` | date and time | hero, countdown, rows, day line | |
| calendar | `events[].end` | date and time | length of a block on the day line | **New** |
| chores | `left[].title` | text | list (Widgets tab) | |
| chores | `left_count` | number | hero | |
| chores | `total_count` | number | ring, "1 of 5 done" (done is total less left) | |
| groceries | `items[].name` | text | chips, Island line | |
| groceries | `items[].amount` | text | chips (Widgets tab) | |
| groceries | `count` | number | hero, "+4" | |
| meal | `name` | text | title | |
| meal | `ready_at` | time | hero | |
| meal | `serves` | number | detail (Widgets tab) | |
| meal | `start_at` | time | "Start at 18:20" | **New** |
| fridge | `items[].name` | text | rows, Island line; **later** | |
| fridge | `items[].use_by` | date | "today", "1 day" and the days-left bars; **the wall has no dates yet** | |
| fridge | `use_soon_count` | number | hero; **later**, it needs the dates | |
| fridge power | `now_w` | number, watts | hero; the smart plug on the fridge, not the whole home | |
| fridge power | `peak_w` | number, watts | "peak 180 W", chart height | |
| fridge power | `peak_at` | time | "at 07:00" (Widgets tab) | **New** |
| fridge power | `hourly_w[0..23]` | 24 numbers in watts, empty for hours to come | bars | **New** |
| Alfred | `questions[].text` | text | list (Island) | |
| Alfred | `count` | number | badge, closed-Island chip | |
| money | `left_this_month` | amount | hero (Island) | |
| money | `budget_this_month` | amount | bar, "left of 2,000.00" | **New** |

**Until the wall has use-by dates,** Fridge shows its empty state, "No dates yet", in v1. The boards are drawn that way. The Fresh and Stale forms with the count and the days-left bars are kept in D parts for when the dates arrive.

Five fields are new. If one is missing, leave out only its part:
- no `end`: draw the block one hour long
- no `start_at`: show "Serves 4"
- no `hourly_w`: no chart; the hero and the peak stay
- no `peak_at`: show "peak 180 W"
- no `budget_this_month`: no bar; the line reads "left this month"

`peak_at` can be worked out from `hourly_w`, to the hour.

## 3. Type

Figtree in both looks. It is not on this laptop, so Autark has to ship it.

| Role | Size / weight / line |
| --- | --- |
| Next event, Widgets tab | 60 / 300 / 64 |
| Hero: power, groceries, fridge; next event in the Island | 48 / 300 / 52 |
| Hero in Island tiles: power, groceries, fridge | 40 / 300 / 44 |
| Chore ring and meal time, Widgets tab | 34 / 300 / 38 |
| Chore ring, meal time and money, Island | 30 / 300 / 34 |
| Event title | 18 / 600 / 24 |
| Meal name, unit, Island event title | 15 / 600 / 20 |
| Card label | 14 / 500 / 18 |
| Row, question, empty line | 14 / 400 / 20 |
| Row time, switch | 13 / 600 / 18 |
| Pill, chip | 12 / 600 / 16 |
| Detail, Island label | 12 / 500 / 16 |
| Chart hours, Island small line | 11 / 500 / 14 |

## 4. Colour

| Token | Use | Frost light | Frost dark | Linen light | Linen dark |
| --- | --- | --- | --- | --- | --- |
| `manor_card` | card fill (last two digits are alpha) | `#FFFDFAEB` | `#1F1B18EB` | `#FFFFFFF0` | `#26241FF0` |
| `manor_line` | card border, 1 px | `#0000001F` | `#0000008C` | `#24221E1A` | `#ECE8E11A` |
| `manor_chip` | chips, "as of" pill | `#F1E8DC` | `#2F2925` | `#F1EEE7` | `#35312A` |
| `manor_rule` | day line | `#E4D9CB` | `#3A332D` | `#E2DDD3` | `#3F3B34` |
| `manor_text` | names | `#2A231D` | `#F4EFEA` | `#24221E` | `#ECE8E1` |
| `manor_text2` | labels, details | `#5E544A` | `#B5ACA3` | `#5A544D` | `#B6B0A7` |
| `manor_time` | event and meal times | `#7D4F0C` | `#FFE2B8` | `#71511D` | `#F0DDBB` |
| `cat_calendar` | calendar | `#2857B8` | `#8AB4FF` | `#3150BC` | `#A3B8FF` |
| `cat_calendar_ink` | text on the countdown pill | `#FFFFFF` | `#14110F` | `#FFFFFF` | `#14110F` |
| `cat_chores` | chores | `#865206` | `#F5B661` | `#80550F` | `#E8B762` |
| `cat_food` | groceries, fridge, meal icon | `#1F6B3F` | `#7ED9A0` | `#2F6149` | `#96CCB2` |
| `cat_power` | fridge power | `#6F5600` | `#FFD95A` | `#6A5A10` | `#E3D06A` |
| `cat_power_solid` | the solid Fridge power card | `#FFD95A` | `#FFD95A` | `#EBD66B` | `#E3D06A` |
| `cat_money` | money | `#5F3DB0` | `#C2A8FF` | `#6548B8` | `#BFAEF5` |
| `cat_alert` | "today", Alfred when not solid | `#A33022` | `#FF9C91` | `#A03F2E` | `#F5A595` |
| `manor_switch` | selected half of the switch | `#3A2F25` | `#FFE2B8` | `#3E3A34` | `#F0DDBB` |
| `manor_switch_ink` | its text | `#FFF6E8` | `#14110F` | `#FFFFFF` | `#1A1916` |
| `cat_alert_solid` | the solid Alfred tile, closed-Island count | `#FF6F61` | `#FF6F61` | `#F5A595` | `#F5A595` |
| `manor_tile` | Island tile | `#1F1B18` | `#1F1B18` | `#211F1B` | `#211F1B` |

- Text on a solid block is `#14110F`.
- **The Island is always black** (`#000000`), so it uses the look's **dark** column in light mode too.
- Past hours in the power chart: `cat_power` at 0.45, or `#14110F` at 0.5 on solid yellow. Peak hour and current hour: full strength. Hours to come: a 3 px stub.
- Empty part of a ring or bar: `manor_text` at 0.10. "+4" chip: `cat_food` at 0.11 in light, 0.17 in dark.
- Glow behind Coming up: a soft blue ellipse at the top right, 0.27 or less at its centre and 0.20 or less in the Island. No text in grey sits on its centre in the Widgets tab.
- Meal picture: orange `#FF9B3D` to green `#2FBF71`, both at about 0.4, with the `utensils` icon. The wall's recipe card does the same.
- These colours do not follow the accent the user picks.
- Frost keeps the wall's stronger colours. Linen uses Autark's own Linen surfaces and text, with softer category colours.

## 5. Widgets tab

| | Frost | Linen |
| --- | --- | --- |
| Column | 344 | 380 |
| Half card, two per row, gap 10 | 167 | 185 |
| Fill opacity | 0.92 | 0.94 |

Radius 20, border 1 px inside. Padding 16; half cards 14. Gap between cards 10. Header 24 high: icon 16, gap 8, label.
The whole column is 978 high when fresh (994 once Fridge has dates), so it scrolls on most screens.

| Card | Fresh | Height |
| --- | --- | --- |
| Coming up | Countdown pill at the right. Hero start time, title, day line with hours, then the next two events. | 266 |
| Chores (half) | Ring 72 with the number left inside, "1 of 5 done", two names, "and 2 more". | 210 (226 beside a Fridge with dates) |
| Fridge (half) | v1: "No dates yet". Later: hero count, then three foods with days-left bars. | as tall as Chores; 226 later |
| Fridge power | Solid yellow. Hero watts and peak at the left, 24 bars at the right, 46 high. | 136 |
| Tonight's meal | Picture 72 x 72, ready time as hero, name, start time and servings. | 142 |
| Groceries | Hero count, three chips and "+4". | 136 |

**Charts**
- **Day line:** starts at the current hour and ends at the last event's end today, at least six hours. Blocks 12 high, fully round. The upright mark is now. Tomorrow's events are not on it.
- **Fridge power:** whole watts, as "90 W" with "peak 180 W at 07:00". One bar an hour, 2 apart, scaled to today's peak, 3 px at least.
- **Chore ring:** clockwise from the top, filled by the share done.
- **Days left:** 4 high; a full bar is seven days, and "today" shows a short stub in the alert colour.

**States**

| State | Full card | Half card | Height, full / half |
| --- | --- | --- | --- |
| Stale | "as of 14:05" pill with `history` icon at the right of the header; it takes the countdown's place. Fridge power turns neutral. | last line, `history` icon and "as of 14:05" | same / 26 more |
| Empty | header and one line | the same; Chores shows a full ring, 0, "All done", "5 of 5" | 88 / 84, Chores 136 |
| Offline | icon and label grey, then `cloud-off` and "Offline since 14:05"; no old data | the same | 86 / 82 |

- Stale data stays at full strength; it is never dimmed.
- With no chores set at all, use the one-line form: "No chores today".
- Loading: the Empty form with "Reading…". Not drawn.

Empty lines: "Nothing coming up", "No dates yet" (Fridge; "Nothing to use up" once there are dates and none is near), "No reading yet", "No meal planned", "Nothing to buy".

## 6. Island "Manor" page

540 x 448, black. Padding 10 at the top, 14 at the sides and bottom. Title row 28, then gap 8. Tiles: radius 20, gap 8.
Bottom corners 18 in Frost, 16 in Linen (`stage.rs corner_radius`).

| Row | Height | Tiles (width) |
| --- | --- | --- |
| 1 | 156 | Coming up (304), Fridge power (200) |
| 2 | 104 | Chores, Groceries, Fridge, Tonight (122 each) |
| 3 | 112 | Alfred asks (304), Money (200) |

This replaces the 5 x 3 grid of equal cells: the light numerals and charts need the wider tiles. It is the meal tile's narrow width that shortens its label to "Tonight".

| Tile | Fresh |
| --- | --- |
| Coming up | countdown, hero time and title, next two events at the right, day line without hours |
| Fridge power | hero watts, "peak 180 W", 24 bars 38 high |
| Chores | ring 56 with the number left |
| Groceries | hero count, first items on one line |
| Fridge | v1: "No dates yet". Later: hero count, the most urgent food in the alert colour |
| Tonight | ready time, name, start time |
| Alfred asks | solid coral, the total in a dark badge, up to three questions |
| Money | six dots, empty bar, "Click to show" |

**States:** tiles never change size.
- **Stale:** "as of 14:05" at the right of the title in the wide tiles. In the 122 tiles it takes the place of the small line. Alfred asks turns neutral.
- **Empty:** "No questions" for Alfred, "No figure yet" for Money, the lines in section 5 for the rest. Chores shows the full ring and "All done".
- **Offline:** grey, "Offline since 14:05"; on two lines in the 122 tiles.

**Money**
- Masked by default, always six dots. The bar is empty while masked, because its length would give the figure away.
- The whole tile is the button. A click shows the figure, the bar and "left of 2,000.00". A second click hides it, and so does closing the Island.
- Accessible name while masked: "Money, hidden". Never the figure.
- Hover and keyboard focus are not drawn: use the Island's own (white 0.16, and the `.hot` ring).

**Closed Island**
- Count chip off by default. The notch stays 200 wide, 28 high in Frost and 36 in Linen.
- On: `house` icon 14 and a coral count at the trailing end, gap 6. Nothing at 0; "9+" above nine.

## 7. Icons

Lucide 1.67.0, as the bar pins it. Already there: `eye`, `wallet`.
To add with `stroke-to-fill`: `calendar-days`, `list-checks`, `shopping-basket`, `utensils`, `refrigerator`, `zap`, `message-circle-question-mark`, `history`, `cloud-off`, `eye-off`, `house`.
autark-notifyd has no Lucide icons on main, so it needs the same resource step.

## 8. Checks

Lowest text contrast, by the formula in `theme.rs`. Cards are measured over black, white and the look's own wall colour.

| Look | Widgets tab | Island |
| --- | --- | --- |
| Frost light | 4.61 | 5.11 |
| Frost dark | 5.47 | 5.11 |
| Linen light | 5.37 | 5.41 |
| Linen dark | 4.96 | 5.41 |

`design.audit` at a 2 px grid: D Widgets tab 82, D Island 80, with low findings only. D parts scores 0, with 10 high findings that I checked by eye and by number and left as they are:
- the number inside the chore ring reads as 1:1, because the check compares it with the ring's own box; its real ground is the card
- the glow is cut off by the card's edge, on purpose

The rest are medium or low: 5 px gaps, the meal picture's two-colour gradient, the number of type sizes, and numbers not tied to a variable.

## 9. For the builder

- Treat tile heights as minimums at text size 115 and 130. Larger text is not drawn.
- The ring, the bars and the day line need drawing code; `battery.rs` already draws a ring and `resources.rs` a meter.
- The charts are decoration for a screen reader: the numbers beside them carry the meaning.
- If every source is offline at once, one message would read better than eight. Not drawn.

## 10. Assumed, to confirm

- **Neighbours:** Clock, Battery and Resources keep today's look, so these warm cards will sit beside cooler ones in Frost. Decide whether that is wanted.
- **Words:** there was no `words.md`; the state lines are mine and need a copy check.
- **Money** is what is left this month, with no currency shown.
- **The closed-Island count** is the number of Alfred's questions.
- All names, foods, times and figures are placeholders.
