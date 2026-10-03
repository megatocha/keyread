#!/bin/sh
# cargo-bar — run cargo and print periodic progress snapshots.
# Neither BuildKit nor stable cargo has a compile progress bar, so this
# wrapper approximates one. Call it with -v (see Dockerfile): verbose mode
# additionally reports Fresh units, so warm cached builds sweep the bar
# instead of sticking at 1/N. Snapshots go to stdout (visible in both
# plain and tty build progress); rustc invocations are hidden, warnings,
# errors and the final status pass through untouched.
# Usage: cargo-bar.sh cargo build ... -v
set -o pipefail 2>/dev/null || true
total=$(grep -c '^name = ' Cargo.lock 2>/dev/null)
case "$total" in '' | *[!0-9]*) total=0 ;; esac
[ "$total" -lt 1 ] && total=1
start=$(date +%s)
cur=$(mktemp /tmp/cargo-bar.XXXXXX)
# Heartbeat: while one crate compiles for minutes with no new output,
# prove liveness with a spinner instead of a frozen screen.
(
    trap 'exit 0' TERM
    while :; do
        sleep 5 || exit 0
        now=$(date +%s)
        unit=$(cat "$cur" 2>/dev/null)
        [ -z "$unit" ] && unit="working"
        case $(( (now - start) / 5 % 10 )) in
            0) sp="⠋";; 1) sp="⠙";; 2) sp="⠹";; 3) sp="⠸";; 4) sp="⠼";;
            5) sp="⠴";; 6) sp="⠦";; 7) sp="⠧";; 8) sp="⠇";; *) sp="⠏";;
        esac
        printf 'progress %s ~~ %s (%ss elapsed)\n' \
            "$sp" "$unit" "$((now - start))"
    done
) &
hb=$!
"$@" 2>&1 | awk -v total="$total" -v full="█" -v empty="░" \
    -v p1="▏" -v p2="▎" -v p3="▍" -v p4="▌" -v p5="▋" -v p6="▊" -v p7="▉" \
    -v curfile="$cur" -v start="$start" '
function part(k) {
  if (k <= 0) return empty
  if (k == 1) return p1
  if (k == 2) return p2
  if (k == 3) return p3
  if (k == 4) return p4
  if (k == 5) return p5
  if (k == 6) return p6
  if (k == 7) return p7
  return full
}
function bar(pct,   s, i, eighths, f, r) {
  eighths = pct * 30 * 8 / 100
  f = int(eighths / 8)
  r = int(eighths % 8)
  s = ""
  for (i = 0; i < 30; i++) {
    if (i < f) s = (s full)
    else if (i == f) s = (s part(r))
    else s = (s empty)
  }
  return s
}
function elapsed(   now) {
  "date +%s" | getline now
  close("date +%s")
  return (now - start < 0 ? 0 : now - start)
}
BEGIN { last = -5 }
/^ *(Fresh|Compiling) / {
  n++
  if (n > total) n = total
  pct = int(n * 100 / total)
  name = $0
  sub(/^ *(Fresh|Compiling) /, "", name)
  print name > curfile
  close(curfile)
  # Fresh sweeps print on 5% crossings; every newly compiling crate
  # always prints (they are rare and say what is burning time now).
  if (int(pct / 5) != int(last / 5) || $0 ~ /Compiling /) {
    last = pct
    printf "progress [%s] %3d%% (%d/%d) %s (%ss)\n", \
        bar(pct), pct, n, total, name, elapsed()
  }
  next
}
/^ *Running / { next }
/^error/ { failed = 1 }
{ print }
END { if (failed) exit 1 }
'
rc=$?
kill "$hb" 2>/dev/null
wait "$hb" 2>/dev/null
rm -f "$cur"
exit "$rc"
