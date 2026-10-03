#!/bin/sh
# cargo-bar — run cargo and show progress snapshots.
# Neither BuildKit nor stable cargo has a compile progress bar, so this
# wrapper approximates one. Call it with -v (see Dockerfile): verbose mode
# additionally reports Fresh units, so warm cached builds sweep the bar
# instead of sticking at 1/N.
#
# How it works: awk counts completed units into a state file on every
# Fresh/Compiling line; a sampler loop wakes every ~0.1s and prints a
# snapshot only if the state changed since the previous one. Stall
# longer than ~5s and it prints a spinner heartbeat instead, so a long
# single-crate compile never looks frozen. Warnings, errors and the
# final status pass through untouched.
# Usage: cargo-bar.sh cargo build ... -v
set -o pipefail 2>/dev/null || true
total=$(grep -c '^name = ' Cargo.lock 2>/dev/null)
case "$total" in '' | *[!0-9]*) total=0 ;; esac
[ "$total" -lt 1 ] && total=1
# Sub-second sleep where supported, plain seconds otherwise.
if sleep 0.1 2>/dev/null; then TICK=0.1; HB_EVERY=50; else TICK=1; HB_EVERY=5; fi
# The opening zero snapshot always goes out first, even if cargo itself
# stays silent (fully cached build).
empty_bar=""
i=0
while [ "$i" -lt 30 ]; do
    empty_bar="${empty_bar}░"
    i=$(( i + 1 ))
done
printf 'progress [%s]   0%% (0/%d) (0s)\n' "$empty_bar" "$total"
start=$(date +%s)
cur=$(mktemp /tmp/cargo-bar.XXXXXX)
cur_name=$(mktemp /tmp/cargo-bar.XXXXXX)
last=""
stall=0
(
    trap 'exit 0' TERM
    while :; do
        sleep "$TICK" || exit 0
        [ -s "$cur" ] || continue
        line=$(cat "$cur")
        if [ "$line" != "$last" ]; then
            last=$line
            stall=0
            printf '%s (%ss)\n' "$line" "$(( $(date +%s) - start ))"
        else
            stall=$(( stall + 1 ))
            if [ "$stall" -ge "$HB_EVERY" ]; then
                stall=0
                now=$(date +%s)
                unit=$(cat "$cur_name" 2>/dev/null)
                [ -z "$unit" ] && unit="working"
                case $(( (now - start) / 5 % 10 )) in
                    0) sp="⠋";; 1) sp="⠙";; 2) sp="⠹";; 3) sp="⠸";; 4) sp="⠼";;
                    5) sp="⠴";; 6) sp="⠦";; 7) sp="⠧";; 8) sp="⠇";; *) sp="⠏";;
                esac
                printf 'progress %s ~~ %s (%ss elapsed)\n' \
                    "$sp" "$unit" "$(( now - start ))"
            fi
        fi
    done
) &
hb=$!
"$@" 2>&1 | awk -v total="$total" -v full="█" -v empty="░" \
    -v p1="▏" -v p2="▎" -v p3="▍" -v p4="▌" -v p5="▋" -v p6="▊" -v p7="▉" \
    -v curfile="$cur" -v namefile="$cur_name" '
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
/^ *(Fresh|Compiling) / {
  n++
  if (n > total) n = total
  pct = int(n * 100 / total)
  name = $0
  sub(/^ *(Fresh|Compiling) /, "", name)
  printf "progress [%s] %3d%% (%d/%d) %s", bar(pct), pct, n, total, name > curfile
  close(curfile)
  print name > namefile
  close(namefile)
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
rm -f "$cur" "$cur_name"
exit "$rc"
