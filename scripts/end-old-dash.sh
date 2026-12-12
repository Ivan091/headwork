#!/usr/bin/env bash
set -u

home="${HEADWORK_HOME:-$HOME/.headwork}"

if command -v powershell.exe >/dev/null 2>&1; then
  powershell.exe -NoProfile -Command \
    "Get-CimInstance Win32_Process -Filter \"Name like 'headwork%'\" \
     | Where-Object { \$_.CommandLine -match '\\sdash(\\s|\$)' } \
     | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force }" || true
else
  pkill -f 'headwork[^ ]* dash( |$)' || true
fi

rm -f "$home"/dash-tok*
exit 0
