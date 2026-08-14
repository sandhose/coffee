#!/usr/bin/env bash
# ERC + DRC gate for the epaper-node board — the edit → check → fix loop.
# Exit 0 = clean; anything else = read the .rpt files.
set -u
KICAD_CLI="${KICAD_CLI:-/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli}"
cd "$(dirname "$0")/epaper-node"

rc=0
"$KICAD_CLI" sch erc --exit-code-violations --severity-all \
	-o epaper-node-erc.rpt epaper-node.kicad_sch || rc=$?
"$KICAD_CLI" pcb drc --exit-code-violations --severity-all \
	-o epaper-node-drc.rpt epaper-node.kicad_pcb || rc=$?

if [ "$rc" -ne 0 ]; then
	echo "--- violations ---"
	grep -A2 '^\[' epaper-node-erc.rpt epaper-node-drc.rpt
fi
exit "$rc"
