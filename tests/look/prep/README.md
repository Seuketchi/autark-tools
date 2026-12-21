# Preparing a page for a shot

`PREP=<id> tests/look/shoot.sh bar dark` runs `prep/<id>.sh` once the private desktop is up and before the
fakes and the surface start. It runs with `sh`, in the session's environment: `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
`XDG_STATE_HOME` and `XDG_RUNTIME_DIR` are the private ones.

Use it for what a page reads from disk: a few files in `~/Downloads`, a calendar file, a config in
`$XDG_CONFIG_HOME/autark/`. A script must only write inside `HOME` (which holds the XDG folders), and
must not start a process (the shot fails if something outlives it). Name the script after the page's id
(`prep/downloads.sh` for the Downloads page), and open the page in the same shot with `ISLAND_PAGE=<id>`.
