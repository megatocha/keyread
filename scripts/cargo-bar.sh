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
# prove liveness every 20 seconds instead of a frozen screen.
(
    trap 'exit 0' TERM
    while :; do
        sleep 20 || exit 0
        now=$(date +%s)
        unit=$(cat "$cur" 2>/dev/null)
        [ -z "$unit" ] && unit="working"
        printf 'progress [....................] ~~ %s (%ss elapsed)\n' \
            "$unit" "$((now - start))"
    done
) &
hb=$!
"$@" 2>&1 | awk -v total="$total" -v full="█" -v empty="░" \
    -v curfile="$cur" -v start="$start" '
function bar(pct,   s, i) {
  s = ""
  for (i = 0; i < 20; i++) s = (s ((i * 5 < pct) ? full : empty))
  return s
}
function elapsed(   now) {
  "date +%s" | getline now
  close("date +%s")
  return (now - start < 0 ? 0 : now - start)
}
BEGIN { last = -5 }
/^ *(Fresh|Compiling) / {
  is_new = ($0 ~ /Compiling /)
  n++
  if (n > total) n = total
  pct = int(n * 100 / total)
  if (int(pct / 5) != int(last / 5)) {
    last = pct
    name = $0
    sub(/^ *(Fresh|Compiling) /, "", name)
    print name > curfile
    close(curfile)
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
