#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
if [ "${1-}" = --desktop ]; then
    shift
    state=${XDG_STATE_HOME:-"$HOME/.local/state"}/steamframe-twitchchat
    mkdir -p -- "$state"
    exec "$here/steamframe-twitchchat" "$@" >>"$state/overlay.log" 2>&1
fi
exec "$here/steamframe-twitchchat" "$@"
