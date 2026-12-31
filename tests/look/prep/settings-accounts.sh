# The Accounts page on the fake laptop: you and one other person. Every name in it is made up.
fake() { # <path under FAKE_ROOT> <content>
  mkdir -p "$(dirname "$FAKE_ROOT$1")"
  printf '%s\n' "$2" >"$FAKE_ROOT$1"
}
fake /etc/passwd "root:x:0:0:root:/root:/bin/bash
ada:x:$(id -u):$(id -g):Ada Fernway:/tmp/home:/bin/bash
sam:x:1999:1999:Sam Cruz:/home/sam:/bin/bash"
fake /etc/shells "/bin/bash
/bin/sh"
