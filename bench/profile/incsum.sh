#!/bin/bash
# usage: incsum.sh <div> +cg.out -cg.out ...: inclusive Ir per function (callgrind_annotate --inclusive=yes), signed sum / div
div=$1; shift
for a in "$@"; do s=${a:0:1}; f=${a:1}
  callgrind_annotate --inclusive=yes --tree=none --threshold=100 "$f" 2>/dev/null \
   | awk -v s=$s '/^ *[0-9,]+ +\(/{c=$1; gsub(",","",c); sub(/^ *[0-9,]+ +\( *[0-9.]+%\) +/,""); sub(/ \[[^]]*\]$/,""); print (s=="-"?-c:c) "\t" $0}'
done | awk -F'\t' -v d=$div '{t[$2]+=$1} END{for(k in t) printf "%12.0f\t%s\n", t[k]/d, k}' | sort -rn
