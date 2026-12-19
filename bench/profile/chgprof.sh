#!/bin/bash
# usage: chgprof.sh <exe> <dir> <arm> <n> [warm]
# callgrind the session server: goto page_a, <warm> unmeasured
# reps, then <n> reps of <arm>; compare a run with n=20 against one with n=0 (same warm):
# per rep = (summary(20) - summary(0)) / 20.
#   flow:    ax; batch (fill #cust ada, fill #qty 2, click #place); reset eval
#   control: batch; reset eval                       (no earlier read: no change report)
#   ax:      ax; reset eval                          (the read alone, to split it out of flow)
# TOGGLE=<fn pattern>: collect only inside that function (callgrind --toggle-collect).
# Compact output (NAVIGERA_OUTPUT unset). Outputs of every call go to <dir>/out.txt.
exe=$1; d=$2; arm=$3; n=$4; warm=${5:-2}; rm -rf $d; mkdir -p $d
fx=${FX:?set FX to the fixtures dir}; page=${PAGE:-page_a}
unset NAVIGERA_OUTPUT
export NAVIGERA_SESSION=cg-$(basename $d) NAVIGERA_SHARED_BROWSER=0
reset='(() => { document.getElementById("status").textContent=""; document.getElementById("cust").value=""; document.getElementById("qty").value=""; window.__placed=0; return 1 })()'
batch=$'fill --selector #cust --value ada\nfill --selector #qty --value 2\nclick --selector #place\n'
rep() {
  case $arm in
    flow) echo "## ax"; $exe ax > $d/ax.last; wc -c < $d/ax.last; echo "## batch"; printf '%s' "$batch" | $exe batch -;;
    control) echo "## batch"; printf '%s' "$batch" | $exe batch -;;
    ax) echo "## ax"; $exe ax > $d/ax.last; wc -c < $d/ax.last;;
    cold) echo "## goto"; $exe goto file://$fx/$page.html >/dev/null; echo "## ax"; $exe ax > $d/ax.last; wc -c < $d/ax.last;;
    nav) echo "## goto"; $exe goto file://$fx/$page.html >/dev/null;;
  esac
  echo "## reset"; $exe eval "$reset"
}
valgrind --tool=callgrind ${TOGGLE:+--toggle-collect=$TOGGLE} --trace-children=yes --trace-children-skip=*chrome*,*crashpad* \
  --callgrind-out-file=$d/cg.%p $exe start --chromium ${CHROME_BIN:-/opt/google/chrome/chrome} >/dev/null 2>&1
$exe goto file://$fx/$page.html >/dev/null
for i in $(seq $warm); do echo "# warm $i"; rep; done >> $d/out.txt 2>&1
for i in $(seq $n); do echo "# rep $i"; rep; done >> $d/out.txt 2>&1
$exe quit >/dev/null 2>&1
for i in $(seq 120); do pgrep -f "$d/cg" >/dev/null || break; sleep 1; done
f=$(grep -l ' serve' $d/cg.*); echo "$f" > $d/serve.file
grep -h '^summary' $f
