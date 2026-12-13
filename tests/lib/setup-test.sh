# shellcheck shell=bash disable=SC2034  # OUT, RC and FAKEBIN are for the tests that source this
# Test harness for voicetype/setup: a scratch HOME, a PATH of chosen system commands plus fake ones, and checks.
# Source it, then call t_init. Nothing touches the real HOME, and only the commands on the list below are real.
#
#   t_init                      scratch HOME ($HOME), fake bin ($FAKEBIN), recorded calls ($CALLS); removed on exit
#   t_fake <cmd> [body]         a fake <cmd> that appends "<cmd> <args>" to $CALLS, then runs body (bash; default: exit 0)
#   t_unfake <cmd>              remove a fake command, so that <cmd> is missing
#   t_run <cmd>...              run with stdin from /dev/null; output in $OUT, exit code in $RC
#   t_check <description> <bash expression>   ok/FAIL line
#   t_out <description> <text>  $OUT contains text
#   t_called <description> <text>   $CALLS contains text
#   t_end                       exit 1 if any check failed

# Real commands the setups and their tests may use. Everything else is missing unless faked.
T_SYSTEM="bash sh env cat cp mv rm mkdir rmdir ln readlink dirname basename grep sed awk printf date mktemp
sha256sum head tail tr cut sort uniq wc touch chmod ls find tee sleep uname id true false diff cmp unzip stat"

t_init() {
  T_SCRATCH=$(mktemp -d)
  trap 'rm -rf "$T_SCRATCH"' EXIT
  export HOME=$T_SCRATCH/home FAKEBIN=$T_SCRATCH/fake CALLS=$T_SCRATCH/calls
  mkdir -p "$HOME" "$FAKEBIN" "$T_SCRATCH/system"
  : >"$CALLS"
  local c p
  for c in $T_SYSTEM; do
    if p=$(command -v "$c") && [ -x "$p" ]; then ln -s "$p" "$T_SCRATCH/system/$c"; fi
  done
  export PATH=$FAKEBIN:$T_SCRATCH/system
  T_FAIL=0
}

t_fake() {
  printf '#!%s\necho "%s $*" >>"%s"\n%s\n' "$(readlink -f "$(command -v bash)")" "$1" "$CALLS" "${2:-exit 0}" >"$FAKEBIN/$1"
  chmod +x "$FAKEBIN/$1"
}

t_unfake() { rm -f "$FAKEBIN/$1"; }

t_run() {
  set +e
  OUT=$("$@" </dev/null 2>&1)
  RC=$?
  set -e
}

t_check() {
  if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; T_FAIL=1; fi
}

t_out() {
  if grep -qF -- "$2" <<<"$OUT"; then echo "ok   $1"; else echo "FAIL $1"; echo "     output was:"; t_indent <<<"$OUT"; T_FAIL=1; fi
}

t_called() {
  if grep -qF -- "$2" "$CALLS"; then echo "ok   $1"; else echo "FAIL $1"; echo "     calls were:"; t_indent <"$CALLS"; T_FAIL=1; fi
}

t_indent() { local l; while IFS= read -r l; do echo "     | $l"; done; }

t_end() { exit "$T_FAIL"; }
