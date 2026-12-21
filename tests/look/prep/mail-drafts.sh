# Two unsent drafts for the Mail fixture, so the sidebar shows "Unsent drafts (2)".
dir=$XDG_STATE_HOME/autark/mail-drafts
mkdir -p "$dir"
printf '%s' '{"id":"1.a","from":"ada@example.com","to":"luca@example.com","subject":"Re: Saturday dinner?","body":"Yes, keep the table.","saved":2}' >"$dir/1.a.json"
printf '%s' '{"id":"2.b","from":"ada@example.com","to":"","subject":"Fwd: Señor Ruiz 🎉","body":"","attachments":[{"name":"plan.pdf","content_type":"application/pdf","data":"AJ//"}],"saved":1}' >"$dir/2.b.json"
