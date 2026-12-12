#!/bin/bash
# Runs one case of probe4.py under a memory limit and prints its report.
#
#   run.sh <machopo|chromium> <case> [N] [MIB_EACH] [seconds]
#
# The cases are the keys of PAGES in probe4.py; N and MIB_EACH are what a
# case's page reads as its count and size. Other knobs come from the
# environment: BINARY (which machopo; default target/debug/machopo), MODE,
# PORTS, EXTRA_TAB, KILL_AT, NOFILE, FLAGS. The log and the browser's profile
# go to a new directory under ${TMPDIR:-/tmp}, never into the repository.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(git -C "$here" rev-parse --show-toplevel)
out=$(mktemp -d "${TMPDIR:-/tmp}/boundary-probe.XXXXXX")
export TMPDIR=$out BINARY=${BINARY:-} N=${3:-1} MIB_EACH=${4:-16} PORTS=${PORTS:-1} MODE=${MODE:-read} EXTRA_TAB=${EXTRA_TAB:-} KILL_AT=${KILL_AT:-0} NOFILE=${NOFILE:-} FLAGS=${FLAGS:-}
log=$out/$1-$2.log
# The limit keeps a case that grows without bound from taking the machine down.
systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 \
  -E TMPDIR -E BINARY -E N -E MIB_EACH -E PORTS -E MODE -E EXTRA_TAB -E KILL_AT -E NOFILE -E FLAGS \
  timeout -s KILL 180 python3 -u "$here/probe4.py" "$repo" "$1" "$2" "${5:-40}" > "$log" 2>&1 || true
grep -v "^ *[0-9]* browser" "$log" | cut -c1-240
grep "^ *[0-9]* browser" "$log" | awk '{split($2,a,"=");split($3,b,"="); if(a[2]>m)m=a[2]; if(b[2]>r)r=b[2]} END{print "# peak: browser " m " MiB, renderers " r " MiB"}'
echo "# full log: $log"
