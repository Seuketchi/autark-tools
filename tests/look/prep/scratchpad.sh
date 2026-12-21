#!/bin/sh
# The Scratchpad page with three pads, the first with Markdown to show: a heading, emphasis, a list and checkboxes.
# PREP=scratchpad STEPS='...ctrl+Return...' shows the preview; the pads are written where the page reads them.
state=${XDG_STATE_HOME:-$HOME/.local/state}
mkdir -p "$state/autark"
cat >"$state/autark/scratchpad.json" <<'JSON'
{"active":0,"pads":[
 {"id":1,"name":"Launch notes","text":"# Launch checklist\nWrite the **release notes** and tell *everyone*, see [the plan](https://example.com/plan).\n\n- [x] Freeze the branch\n- [ ] Tag `v1.4`\n- [ ] Post the announcement\n\n1. Smoke test\n2. Ship it\n\n> Done is better than perfect.\n"},
 {"id":2,"name":"Groceries","text":"- oat milk\n- coffee\n- lemons\n"},
 {"id":3,"name":"Ideas","text":""}
]}
JSON
