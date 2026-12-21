# The Island's Budget page: what we build

Budget is the sixteenth module of the Island. It is not in the reference (Vorssaint's island has no money page); it is
Autark's own, a small window onto the payday plan that `autark-budget` keeps. The page does not hold a plan of its own: it
reads the same `budget.toml` and the same data files, through the same library (`autark-finance`), and logs spending the
way `autark-budget spend` does, so the window, the terminal and the Island always agree.

## 1. What the page shows

One wide card (540 px, about 230 px tall; never more than 300):

- **Left today**: today's share of the payday, less what was spent today, with "of ₱N a day" under it. Amber when today is
  over.
- **Left this payday**: what the payday has left after everything that falls due and everything spent, with the days to go
  ("13 days to go", "last day"). Amber when it is below zero.
- **Next payday**: its date, and "in 13 days", "tomorrow" or "today".
- **Due before the next payday** (left column): the items of this payday that are not yet ticked off as paid, soonest
  first, up to four, then "and N more". The electricity bill the meter projects is one of them, as it is in the plan, and
  an amount that is not fixed (an estimate, a guess) is written with a `~` in front.
- **Can I afford this?** (right column): a price field. As you type, the answer under it says whether the price fits in what
  this payday has left, what each day would get after it, and, if it does not fit, how far over it is and the first later
  payday that could take it. It is the answer `autark-budget afford` gives, in fewer words.
- **Spent on** (bottom row): the plan's spending buttons (at most five, in the plan's order) and Other. A click logs the
  price in the field as spent today on that category, empties the field, reads the plan again and says "Spent ₱120 on Food."
  under the field. With nothing typed it says "Type how much first."
- **Open Budget**: hides the Island and starts `autark-budget`.

With no paydays set the card says so and the buttons are not shown; Open Budget is still there.

## 2. Where it is

- A tile in the grid (id `budget`, the wallet icon, shortcut Super+Alt+U, found by "money", "payday", "spend", "bills",
  "afford" and "electricity"), and a Budget tile on the Tools page that opens the page.
- Sixteen tiles are four rows of five at the card's width, of which the grid shows three and steps by a row.
- The price field has the focus when the page opens; the compositor hands the card the keyboard on the first click, as it does
  for every page of the Island.
- Escape empties the price field first; with it empty, Escape closes the Island as on any page.

## 3. Data sources and cost

- `budget.toml` (`[finance]` and `[electric]` tables) from the user's config, then `/etc/autark`, as `autark-budget` loads it;
  `$XDG_DATA_HOME/autark-budget/` (`payments.jsonl`, `spending.jsonl`, `readings.jsonl`, `bills.jsonl`).
- The page reads all of it once when it becomes the shown page, and again when a file monitor (inotify) says that
  `budget.toml` or a `.jsonl` file changed, once the main loop is idle however many files changed. Answers to the price
  field are worked out from what was read, so typing reads nothing.
- **Free when idle:** no timer. While the page is not the shown one it holds no monitor and no data. The day turning over
  while the page stays open is not noticed until it is opened again.

## 4. Left out

- Undo for a spend (use `autark-budget spend undo`), editing the plan, ticking off bills, the calendar and electricity
  readings: all of them are in the Budget window.
- A sign in the closed Island (a bill due today, say). That is for the strip's own ticket.
