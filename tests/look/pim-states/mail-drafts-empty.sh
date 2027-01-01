# Unsent drafts with none left. Their line in the sidebar is only there while there is one, so the two are taken away
# once the app has counted them, and the line is pressed after that.
MAIL_STATE=
(sleep 10 && rm -rf "$XDG_STATE_HOME/autark/mail-drafts") &
STEPS='sleep:12;click:100,90;sleep:1'
