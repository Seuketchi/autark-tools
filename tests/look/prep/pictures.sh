#!/bin/sh
# Pictures and media for Viewer, Player and Files: the video thumbnailer Files ships, put where the private HOME's
# Files looks for it. The samples themselves are made by the caller, outside any real HOME.
here=$(cd "$(dirname "$0")/../../.." && pwd)
dir=${XDG_DATA_HOME:-$HOME/.local/share}/thumbnailers
mkdir -p "$dir"
cp "$here/crates/autark-files/data/autark-video.thumbnailer" "$dir/"
