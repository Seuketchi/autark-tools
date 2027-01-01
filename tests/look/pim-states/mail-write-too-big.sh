# The writing window, a file over the limit picked.
MAIL_STATE=
# Only inside the sandbox: pim.sh reads this file outside it too, where HOME is a real one.
if [ "${HOME:-}" = /tmp/home ]; then
  mkdir -p "$HOME"
  truncate -s 69M "$HOME/harbour-tour.mp4"
fi
STEPS='click:1210,23;sleep:1;click:385,694;sleep:2;type:/tmp/home/harbour-tour.mp4;sleep:1;key:KEY_ENTER;sleep:2'
