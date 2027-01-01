# A voice assistant on the Island

Shows what a connected voice assistant is doing, so the person can see whether it is on, heard them, is working, is
speaking, or did not know the voice. The Island knows no assistant by name: any program may say it is one.

## The bus

`org.autark.Island1` at `/org/autark/Island`:

- `Assistant(name, state, words, answer)`, all strings. `state` is `waiting`, `listening`, `finding`, `speaking`, `stranger`
  or `off`. `words` are shown in the closed Island, `answer` on the card. It is shown until the caller leaves the bus, so the
  call is made on a connection that is kept. Long texts are cut, and an unknown state is refused.
- `AssistantListen(b)`, a signal: the card's switch. The assistant turns its listening on or off and says its new state.

## What it shows

| State | Closed Island |
| --- | --- |
| waiting | a dim ring in the small capsule; beside other live things, at the right |
| listening | lit rings, and the capsule's edge lit from inside |
| finding | a dim ring with a lamplight part that goes round |
| speaking | a lit ring and a line of light at the right |
| stranger | an open, dim ring and dimmer words |
| off | nothing |

In a conversation it has the closed capsule to itself; the other signs are back when it ends. A click on its end opens the
card: the rings, the last answer on up to three lines, and the switch. It has no tile in the
grid, whose fifteen fill its rows, and no shortcut; `Open 'assistant'` opens it too.

## Cost

Waiting, off or not there: no timer. In a conversation: the Island's 4 Hz beat, which redraws the sign. No animation runs.

## Checks

`FAKES='assistant-speaking' tests/look/shoot.sh bar dark`, and `ISLAND_PAGE=assistant` for the card (needs
`cargo build -p autark-bar --examples`).
