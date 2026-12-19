#!/bin/bash
# usage: walltime.sh <exe> <page.html> [reps]: median wall ms of `ax` (CLI call), first 5 dropped
exe=$1; page=$2; n=${3:-40}; export NAVIGERA_SESSION=wt$$ NAVIGERA_SHARED_BROWSER=0
$exe start --chromium ${CHROME_BIN:-/opt/google/chrome/chrome} >/dev/null 2>&1; $exe goto file://$page >/dev/null; $exe ax >/dev/null
python3 - $exe $n <<'PY'
import subprocess,time,sys,statistics
t=[]
for i in range(int(sys.argv[2])):
    a=time.perf_counter(); subprocess.run([sys.argv[1],'ax'],stdout=subprocess.DEVNULL); t.append((time.perf_counter()-a)*1000)
t=sorted(t[5:]); print(f"median {statistics.median(t):.2f} ms p25 {t[len(t)//4]:.2f} p75 {t[3*len(t)//4]:.2f}")
PY
$exe quit >/dev/null 2>&1
