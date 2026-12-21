# The Island's AI Agents page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has an "AI" page in its notch-style island. The owner
wants ours to match it feature for feature. This file is the list, written in our own words after reading its README and
the facts in its source (which files it reads, their formats, how it works out its numbers). **Nothing here is its code,
its wording or its assets**: the Rust is written from this list, with its source closed, and every string and price is
our own. Vorssaint is read for facts about other people's log formats, which are not its to own.

## 1. What the reference page is

One page of the expanded island, made of **cards** laid out two to a row (the two charts take a whole row). If the
content is taller than the page it scrolls. A **period menu** (today, last 7 days, last 30 days) sits in the island's top
row while any card that follows the period is shown. The page refreshes while it is open: the logs are watched, a clock
card ticks each second and the limit countdowns each 15 seconds; with the page closed nothing is read.

Only agents that left something on the machine get cards. With nothing at all the page says so; before the first read it
shows a small progress indicator.

### Cards

| Card | What it shows |
|---|---|
| **Limits** (one per agent) | The agent's name and plan chip, a pulse while it works. Up to two meters: the **session** window (about 5 h) and the longer one (weekly, or the most used of several, a per-model weekly one included). Each meter has a label, the share **left** (or **used**, a setting), a countdown to renewal ("2 h 10 min", "3 d 4 h"), a bar, and a tick on the bar for how far through the window time is ("pace"). A tooltip says used, left and the date of renewal. A reading older than 10 minutes says how old it is; a stale one is drawn quieter. Colour turns warm as the window fills. With no reading, Claude's card still says when the current 5-hour session ends, worked out from its first request. |
| **Spend / API value** | What the period's tokens would cost at the public API list prices ("API value", not a bill), big. A "≥" before it when some model has no known price. A bar split by agent. A footer with the token total and the cache hit rate; a tooltip with what caching saved. For 30 days, chips say how many times over the plan's monthly price the value is. |
| **Now** | Work in progress: for each agent working, its project, a running clock, the model, tokens written and cost so far; at most two, "+n" for more. With nothing running, each agent's row says when it was last active. |
| **Trend** | Bars of the period's tokens (or value, when fully priced): by hour for today, by day for 7 and 30 days. Axis marks are the hour, a day letter or a date. |
| **Models** | The top three models of the period by value (tokens if unpriced) with their share, a bar and the figure. |
| **Projects** | The same for the top three projects (the folder the agent ran in; a worktree inside a repository counts for the repository). |
| **Activity** | A heat map of days (about three months), the streak of days in a row with use (a flame chip), the total, the active days and the busiest day; hovering a day shows that day. |
| **Resets** | Codex only: banked resets the account holds and a button to use one (asks first). It needs the Codex program and the account, i.e. the network. |

### Closed island and notices

While an agent works the closed island shows, beside the camera, a figure of the user's choice: elapsed time, tokens,
cost or the limit. A notice says when a long task finishes (agent, duration, cost, tokens, project), and another when a
limit is nearly spent or has renewed, or when a budget the user set is reached.

### Settings

Built: the height of the page, in Settings > Island ("AI Agents page height", the page scrolls past it). The period and
left/used are chosen on the page itself. **Not built yet:** choosing which agents to show; which cards, and their order;
the readout of the closed island; a daily or monthly budget; more than one Codex home (`CODEX_HOME`) or Claude account,
each with its own limits card. Settings has no switch to hide a card or move it.

## 2. The agents and where each piece of data comes from

Everything is read from local files, read-only. The reference also asks the account over the network for some limits
(Codex's server, Claude's); **we do not**: a missing source shows "—".

| Agent | Session logs | What is in them that the page uses |
|---|---|---|
| **Claude Code** | `~/.claude/projects/<project folder>/<session>.jsonl`, one JSON object per line. Sub-agent work is in the same project folder or a `subagents` folder and belongs to the turn that started it. | User lines open a turn (skip meta and sidechain lines); assistant lines carry `message.model`, `message.usage` (input, output, cache read, cache creation, a 1-hour cache part, thinking tokens, web searches), `requestId`/`message.id` (the same reply is written several times as it streams: the biggest count wins), `stop_reason` (a turn ends on `end_turn`, `stop_sequence`, `max_tokens`, `refusal`), and every line has `sessionId`, `cwd` (the project) and `timestamp`. An interruption or a local command's output closes a turn. An error written in place of an answer (a spent limit) ends the turn as failed. **No limit percentages are in these logs.** The Claude desktop app keeps a month of plan percentages (session, weekly, per-model weekly) in a JSON file under its own folder (on macOS `Application Support/Claude/plan-usage-history.json`); Linux has no such app, so there is no local reading: the Limits card shows "—" and the 5-hour session block from the first request. |
| **Codex** | `~/.codex/sessions/<year>/<month>/<day>/rollout-<time>-<id>.jsonl` (the home can be moved with `CODEX_HOME`). | `session_meta` (the thread id, `cwd`, whether it is a sub-agent), `turn_context` (model, `cwd`, service tier), `event_msg` of types `task_started`, `task_complete`, `turn_aborted` (a turn, with `duration_ms`), and `token_count`. A `token_count` holds `info.total_token_usage` and `info.last_token_usage` (the response's own tokens) and **`rate_limits`**: a `primary` and a `secondary` window, each with `used_percent`, `window_minutes` and `resets_at` (seconds), a `plan_type`, and a `limit_id` (only the main one, none or `codex`, counts). Windows are told apart by their length, never their slot: up to 12 h is a session, 6 to 8 days is weekly. This is the one place a **limit comes from a log**. |
| **OpenCode** | `~/.local/share/opencode/storage/message/<session>/<message>.json`, one JSON document per message. | Assistant messages: model, provider, tokens (input, output, reasoning, cache read and write), a cost when the provider reported one, a path with the project, times. A sub-agent's session names its parent. |
| **GitHub Copilot** | `~/.copilot/session-state/<session>/events.jsonl` (CLI and app share the format). | Events: `user.message`, `assistant.turn_start`, `assistant.message` (model, a request id, output tokens), turn ends, and shutdown metrics with cumulative counts per model (tokens arrive when the session shuts down). Copilot logs no limits and bills by request, so its value is an estimate from base rates. |

Derived numbers:

- **Tokens**: input (without cache), output (reasoning included), cache read, cache write; total is the sum; the **cache
  hit rate** is cache read over everything read.
- **API value** of a response = tokens at the model's per-million list prices (input, output, cache read, cache write,
  long cache write), with a fast-tier surcharge for some. A model without a price counts as "unpriced". "Saved" is what
  cache reads cost less than full input.
- **Plan** (the chip): Codex says it in `plan_type`; Claude's comes from its account data (network); a monthly plan price
  is used only to say "n× the plan".
- **Claude session block**: the 5-hour window that starts at a first request after the last one has ended.
- **Live** work: a session with an open turn and recent activity; its start, model, project and tokens so far.
- **Day and hour buckets** come from each response's own timestamp.

## 3. Interactions

- The period menu changes Spend, Trend, Models and Projects together.
- Limits: left or used (a setting); hover for the date and the numbers.
- The Activity heat map: hover a day.
- Codex Resets: a button that asks before it spends.
- Per-account refresh button on a Limits card for a Codex home or Claude account that asks the account itself (network).
- The page scrolls; its height is set in Settings. Cards cannot be hidden or reordered yet (see Settings above).
- The closed island's readout and finish notices (above).

## 4. What we already have, and what we reuse

**`autark-agentd`** (`org.autark.Agents1`, read-only, counts and names only) already reads the logs of all four agents
(roots: `~/.claude/projects`, `~/.codex/sessions`, OpenCode's `storage/message`, `~/.copilot/session-state`) with
parsers tolerant of unknown lines, tracks sessions (state working/idle, model, turns, tokens in/out/cache read/write, turn
start, last seen), notices a limit being reached (`LimitReached`, `Limits` property: kind, reset time), and signals
`TurnStarted`, `TurnFinished(agent, session, model, duration, output tokens)`. It watches with inotify. It does **not**
yet keep: the project of a session, per-response times (so no day or hour buckets), a total per period, Codex's
`rate_limits` percentages, or prices.

**The #61 Island** already has: the live sign (the accent dot, pulsing once a second while an agent works), the strip
text ("Claude is working", "2 agents working"), the "finished" notice (agent, model, tokens, duration), an agents page
as plain text lines (`island/agents.rs`), the page registry and the page body switch (`body_of`) that #62 prepared, and
the satellites, the Now Playing page as the pattern for a page with widgets of its own.

So we **reuse** all of that, and **extend `autark-agentd` additively** (new properties; the existing ones stay as they
are) for what is missing: per-response history in day and hour buckets by agent, model and project; the project of each
session; Codex's limit windows. The bar page only reads the bus and draws.

## 5. Where we differ on purpose

- **No network, ever.** The reference's account checks, price downloads and Codex "banked resets" are left out; the
  Resets card is not built; a missing source reads "—".
- **API value** uses a price table we write from the vendors' public price pages, shipped with the code and overridable
  by a file in `~/.config/autark/`; a model not in it is unpriced ("≥" on totals).
- **Claude limits**: the logs hold no percentage, and Linux has no Claude desktop app to read one from. By default the
  card shows "—" and the 5-hour session block, plus a limit already hit (from the logs) with its reset time. One opt-in
  source exists: Claude Code hands its `statusLine` command a JSON with `rate_limits.five_hour` and
  `rate_limits.seven_day` (`used_percentage` 0–100 and `resets_at` in epoch seconds; each can be missing, and they are
  there only for claude.ai Pro, Max and Ultra accounts after the session's first answer). See the next section.

### Claude's Session and Week bars: the status line helper (opt-in)

`autark-agentd statusline` reads that JSON on stdin, keeps **only the two windows' numbers** (never a path, a prompt or a
model name) in `$XDG_STATE_HOME/autark/claude-limits.json` (default `~/.local/state/autark/…`, mode 0600, written atomically),
prints one short line for Claude Code's status bar (`5h 24% · 7d 41%`) and exits 0 whatever it was given. The daemon
notices the file when it changes and shows the two windows like Codex's. A reading older than ten minutes is drawn as
stale with its age, as for any agent; with no reading the card falls back to the "—" above.

To turn it on, put this in `~/.claude/settings.json` (the installed binary's path if it is not on `PATH`):

```json
{
  "statusLine": { "type": "command", "command": "autark-agentd statusline" }
}
```

Nothing edits that file for you. To turn it off, remove the setting; the state file can be deleted at any time. If Claude
Code's version does not send `rate_limits` (or the account is not a claude.ai subscription), the helper prints nothing
and writes nothing, and the card stays as before.
- **Refresh only while the page is open**: the page reads the bus when it opens and listens to the daemon's signals while
  it is open; the daemon itself keeps its own, cheap, watch (it also drives the sign and the finish notice).
- Settings are the few that matter at first: only the page height is in Settings; the period and left/used live on the
  page; the rest of the reference's settings (which cards and their order, readout choice, budgets, extra accounts) are
  not built yet.
