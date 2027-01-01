# The writing window, a forward with its files, to three people. Its draft is made here, dated tomorrow so that it
# is the newest, and so the first row, whatever time of day the sample drafts carry.
MAIL_STATE=
# Only inside the sandbox: pim.sh reads this file outside it too, where HOME is a real one.
if [ "${HOME:-}" = /tmp/home ]; then
  drafts=$XDG_STATE_HOME/autark/mail-drafts
  mkdir -p "$drafts"
  printf '{"id":"3.c","from":"alex@example.org","to":"sam@example.com, bea@example.org, priya@example.com","names":{"sam@example.com":"Sam Whitfield","bea@example.org":"Bea Lindqvist","priya@example.com":"Priya Nair"},"subject":"Fwd: Site visit notes, 21 December","body":"All,\\n\\nThe plan and the levels from the visit. Can we settle the gate on Tuesday?\\n\\nAlex","attachments":[{"name":"site-plan.pdf","content_type":"application/pdf","data":"AJ//"},{"name":"levels.csv","content_type":"text/csv","data":"AJ//"}],"saved":%s}' "$(($(date +%s) + 86400))" >"$drafts/3.c.json"
fi
STEPS='click:94,89;sleep:1;click:340,80;sleep:1'
