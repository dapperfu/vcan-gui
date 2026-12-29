#!/bin/sh
# Purpose: Give the installed broker permission to manage kernel CAN interfaces.
# Reference: plans/20261229_182104_linux-socketcan-gui.md
set -e
if command -v setcap >/dev/null 2>&1; then
    setcap cap_net_admin+ep /usr/bin/vcand
fi
