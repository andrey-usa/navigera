#!/bin/bash
# usage: recheck.sh <navigera exe (musl release, line tables)> <fixtures dir with page_a.html> <out dir>
# Runs every arm at n=0 and n=20 (2 warm reps each) under callgrind on the serve process, then prints
# instructions per rep and the change report's breakdown. ~1 min on a 2-core sandbox.
here=$(cd $(dirname $0) && pwd); exe=$1; export FX=$2; o=$3; mkdir -p $o
s() { cat $o/$1/serve.file; }
sum() { grep -h '^summary' $(s $1) | awk '{print $2}'; }
for arm in flow control ax; do for n in 0 20; do $here/chgprof.sh $exe $o/$arm-$n $arm $n 2 >/dev/null; done; done
for n in 0 20; do TOGGLE='*Driver*page_change' $here/chgprof.sh $exe $o/pc-$n flow $n 2 >/dev/null; done
per() { echo "($(sum $1-20) - $(sum $1-0)) / 20" | bc; }
f=$(per flow); c=$(per control); a=$(per ax); p=$(per pc)
echo "Ir per rep: flow $f  control $c  ax-only $a  change report (flow-control-ax) $((f-c-a))  inside page_change $p  outside $((f-c-a-p))"
echo "outputs (each line x reps):"; for arm in flow control; do echo " $arm:"; grep -v '^#' $o/$arm-20/out.txt | sort | uniq -c; done
echo "== inclusive Ir per rep inside Driver::page_change (toggle-collect run, main thread)"
$here/incsum.sh 20 +$(s pc-20) -$(s pc-0) | grep -v '=>' | grep 'navigera/src' | sed 's|^.*navigera/src/|&|' | head -40
echo "== inclusive Ir per rep, flow - control - ax (all threads)"
$here/incsum.sh 20 +$(s flow-20) -$(s flow-0) -$(s control-20) +$(s control-0) -$(s ax-20) +$(s ax-0) | grep -v '=>' | grep -E 'navigera/src|PROGRAM|thread_start' | head -60
echo "== self Ir per rep inside page_change: functions and lines"
python3 $here/cgdiff.py --div 20 --top 30 --lines +$(s pc-20) -$(s pc-0)
