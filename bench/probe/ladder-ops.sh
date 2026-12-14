#!/bin/bash
# The bench's ops stage, navigera + agent-browser only; form-batch cells and navigera's per-command trace as notices.
set -euo pipefail
export CHROME_BIN NAVIGERA NAVIGERA_OUTPUT=json
rm -f "$NV_T"; mkdir -p "$LADDER_OUT"
python3 bench/ladder/ladder.py --out-dir "$LADDER_OUT" --reps 1 --mem-reps 1 --ops-rounds 4 \
  --only nv-serve,navigera,agent-browser --scenarios ops > "$LADDER_OUT/ladder.log" 2>&1 || { tail -40 "$LADDER_OUT/ladder.log"; exit 1; }
python3 - "$LADDER_OUT" <<'PY'
import json, sys, glob, statistics as st
from collections import defaultdict
runs = defaultdict(list)
for f in sorted(glob.glob(sys.argv[1] + "/ops/r*/ops-*.json")):
    d = json.load(open(f))
    for op in ("form-batch", "fill", "click-submit", "read-text"):
        c = d.get("ops", {}).get(op)
        if c: runs[(f.split("ops-")[-1][:-5], op)].extend(c.get("runs_ms", []))
lines = [f"{k[0]} {k[1]}: median {st.median(v):.2f} ms, n {len(v)}; runs {' '.join(f'{x:.1f}' for x in v)}" for k, v in sorted(runs.items()) if v]
print("\n".join(lines))
print("::notice title=ladder cells " + sys.argv[1].rsplit("/", 1)[-1] + "::" + "%0A".join(lines), flush=True)
PY
python3 bench/probe/formbatch.py --summarize "$NV_T"
