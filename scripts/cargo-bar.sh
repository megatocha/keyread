#!/bin/sh
# cargo-bar — run cargo and print periodic progress snapshots.
# Neither BuildKit nor stable cargo has a compile progress bar, so this
# wrapper approximates one: total work from Cargo.lock, completed units
# from "Compiling" lines. Snapshots go to stdout (visible in both plain
# and tty build progress); warnings, errors and the final status pass
# through untouched.
# Usage: cargo-bar.sh cargo build ...
set -o pipefail 2>/dev/null || true
total=$(grep -c '^name = ' Cargo.lock 2>/dev/null)
case "$total" in '' | *[!0-9]*) total=0 ;; esac
[ "$total" -lt 1 ] && total=1
"$@" 2>&1 | awk -v total="$total" -v full="█" -v empty="░" '
BEGIN { last = -5 }
function bar(pct,   s, i) {
  s = ""
  for (i = 0; i < 20; i++) s = (s ((i * 5 < pct) ? full : empty))
  return s
}
/^ *Compiling / {
  n++
  if (n > total) n = total
  pct = int(n * 100 / total)
  if (int(pct / 5) != int(last / 5)) {
    last = pct
    name = $0
    sub(/^ *Compiling /, "", name)
    printf "progress [%s] %3d%% (%d/%d) %s\n", bar(pct), pct, n, total, name
  }
  next
}
/^error/ { failed = 1 }
{ print }
END { if (failed) exit 1 }
'
