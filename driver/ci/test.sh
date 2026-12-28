#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
# Build the library and run every test that needs no hardware.  PYTHON, BUILD and WITH_USB=0 can be set.
set -eu
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1
build=${BUILD:-build}
python=${PYTHON:-python3}
make BUILD="$build" PYTHON="$python" WITH_USB="${WITH_USB:-1}" test
export XBRIDGE_LIBRARY="$build/libxbridge.$([ "$(uname)" = Darwin ] && echo dylib || echo so)"
"$python" tools/xbctl --emulator info
