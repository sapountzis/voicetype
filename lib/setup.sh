# shellcheck shell=bash
# Helpers for the voicetype installer.

# Steps run in a subshell with `set -e`, so a step is a function whose first failing command fails it.
# A step reaches the terminal only through setup_say/setup_skip (file descriptor 3); everything else goes to the log.

setup_init() {
  SETUP_TOOL=$1
  SETUP_DIR=$(readlink -f "$2")
  SETUP_LOG=$SETUP_DIR/state/setup.log
  SETUP_BIN=$HOME/.local/bin
  SETUP_YES=${SETUP_YES:-0}
  SETUP_MISSING=()
  SETUP_TODO=$(mktemp)
  SETUP_LOGGED=0
  trap 'rm -f "$SETUP_TODO"' EXIT
}

setup_need_arch() {
  local m a
  m=$(uname -m)
  if [ "$(uname -s)" != Linux ]; then SETUP_MISSING+=("Linux (this is $(uname -s))"); return; fi
  for a in "$@"; do [ "$m" = "$a" ] && return; done
  SETUP_MISSING+=("a $* machine (this is $m)")
}

setup_need_cmd() {
  command -v "$1" >/dev/null 2>&1 || SETUP_MISSING+=("$1: $2")
}

setup_check_platform() {
  if [ ${#SETUP_MISSING[@]} != 0 ]; then setup_missing_exit; fi
  if [ "${SETUP_CHECK_ONLY:-0}" = 1 ]; then exit 0; fi
}

setup_missing_exit() {
  echo "$SETUP_TOOL setup needs:" >&2
  printf '  %s\n' "${SETUP_MISSING[@]}" >&2
  exit 2
}

setup_confirm() {
  echo "$1"
  if [ "$SETUP_YES" = 1 ]; then return; fi
  if [ ! -t 0 ]; then echo "Use --yes to allow downloads" >&2; exit 2; fi
  local a
  read -rp "Go on? [Y/n] " a
  case "$a" in [nN]*) echo "Stopped. Nothing was changed."; exit 1 ;; esac
}

setup_step() {
  local label=$1 rc
  shift
  if [ "$SETUP_LOGGED" = 0 ]; then
    mkdir -p "$(dirname "$SETUP_LOG")"
    printf '\n=== %s setup, %s\n' "$SETUP_TOOL" "$(date -Is)" >>"$SETUP_LOG"
    SETUP_LOGGED=1
  fi
  printf '▸ %s\n' "$label"
  printf -- '--- %s\n' "$label" >>"$SETUP_LOG"
  set +e
  (set -e; "$@") 3>&1 >>"$SETUP_LOG" 2>&1
  rc=$?
  set -e
  if [ $rc != 0 ]; then
    echo "setup failed at: $label. Log: $SETUP_LOG" >&2
    exit $rc
  fi
}

setup_say() { echo "  $*" >&3; }
setup_skip() { setup_say "${1:-already done}"; exit 0; }
setup_todo() { echo "$*" >>"$SETUP_TODO"; }

setup_finish() {
  if [ -s "$SETUP_TODO" ]; then
    echo "Left for you:"
    sed 's/^/  /' "$SETUP_TODO"
  else
    echo "Nothing left to do."
  fi
}

setup_fetch() {
  local url=$1 dest=$2 sha=$3
  if [ -f "$dest" ] && echo "$sha  $dest" | sha256sum -c --status; then return; fi
  mkdir -p "$(dirname "$dest")"
  curl -fsSL --retry 3 -o "$dest.part" "$url" || { rm -f "$dest.part"; return 1; }
  if ! echo "$sha  $dest.part" | sha256sum -c --status; then
    rm -f "$dest.part"
    echo "checksum mismatch: $url does not have the pinned sha256 $sha" >&2
    return 1
  fi
  mv "$dest.part" "$dest"
}

# True when ~/.local/bin/<name> is a symbolic link whose target lies in this voicetype checkout.
setup_link_ours() {
  local link=$SETUP_BIN/$1
  [ -L "$link" ] && case "$(readlink "$link")" in "$SETUP_DIR"/*) true ;; *) false ;; esac
}

setup_link() {
  local name=$1 target=$2 link=$SETUP_BIN/$1
  case ":$PATH:" in
    *":$SETUP_BIN:"*) ;;
    *) setup_say "$SETUP_BIN is not on PATH"; setup_todo "add $SETUP_BIN to PATH, so that \`$name\` is found" ;;
  esac
  if [ -L "$link" ] && [ "$(readlink "$link")" = "$target" ]; then setup_skip; fi
  if [ -e "$link" ] || [ -L "$link" ]; then
    if ! setup_link_ours "$name"; then
      setup_say "$link exists and is not a link into $SETUP_DIR; move it away and run setup again"
      return 1
    fi
  fi
  mkdir -p "$SETUP_BIN"
  ln -sfn "$target" "$link"
}

setup_unlink() {
  local link=$SETUP_BIN/$1
  if setup_link_ours "$1"; then rm "$link"
  elif [ -e "$link" ] || [ -L "$link" ]; then setup_say "$link is not a link into $SETUP_DIR; left as it is"
  else setup_skip "no link"; fi
}
