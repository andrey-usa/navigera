#!/bin/bash
# usage: axprof.sh <navigera exe> <out dir> <n>
# callgrind on the session server: goto $PAGE (default page_a) from $FX
# (default bench/ladder/fixtures), then <n> `ax` calls. Run it with n=0 and
# with n=20: per call = (summary(20) - summary(0)) / 20.
exe=$1; d=$2; n=$3; rm -rf "$d"; mkdir -p "$d"
here=$(cd "$(dirname "$0")" && pwd)
fx=${FX:-$here/../ladder/fixtures}; page=${PAGE:-page_a}
export NAVIGERA_SESSION=cg-$(basename "$d") NAVIGERA_SHARED_BROWSER=0
valgrind --tool=callgrind --trace-children=yes --trace-children-skip=*chrome*,*crashpad* \
  --callgrind-out-file="$d/cg.%p" "$exe" start --chromium "${CHROME_BIN:-/opt/google/chrome/chrome}" >/dev/null 2>&1
"$exe" goto "file://$fx/$page.html" >/dev/null
for i in $(seq "$n"); do "$exe" ax >/dev/null; done
"$exe" quit >/dev/null 2>&1
for i in $(seq 60); do pgrep -f "$d/cg" >/dev/null || break; sleep 1; done
grep -l ' serve' "$d"/cg.* | xargs grep -h '^summary'
