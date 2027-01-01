# Two unsent drafts for the Mail fixture, the design's two, so the sidebar shows "Unsent drafts (2)".
dir=$XDG_STATE_HOME/autark/mail-drafts
mkdir -p "$dir"
printf '{"id":"1.a","from":"alex@example.org","to":"luca@example.com","subject":"Re: Saturday dinner?","body":"Hi Luca, Yes please, keep it. There will be","saved":%s}' "$(date -d 18:58 +%s)" >"$dir/1.a.json"
printf '{"id":"2.b","from":"alex@example.org","to":"","subject":"Fwd: Site visit notes, 21 December","body":"Can we settle the gate","attachments":[{"name":"site-plan.pdf","content_type":"application/pdf","data":"AJ//"}],"saved":%s}' "$(date -d '2026-12-27 10:00' +%s)" >"$dir/2.b.json"
