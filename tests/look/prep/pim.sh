# What Mail or Contacts finds in the made-up HOME of pim.sh, before anything starts. $1: mail, contacts or bare.
# Contacts needs nothing here: its people come from fake_carddav.
set -eu
# The person the accounts are for. sandbox.sh's base prep names ada.
printf 'root:x:0:0:root:/root:/bin/bash\nalex:x:%s:%s:Alex:/tmp/home:/bin/bash\n' "$(id -u)" "$(id -g)" >"$FAKE_ROOT/etc/passwd"
printf 'root:x:0:\nalex:x:%s:\n' "$(id -g)" >"$FAKE_ROOT/etc/group"
case $1 in
  mail)
    sh "$(dirname "$0")/mail-drafts.sh"
    mkdir -p "$HOME/Downloads"
    ;;
esac
