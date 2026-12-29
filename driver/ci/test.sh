#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
# Every check that needs no hardware.  BUILD, CARGO, CC, PYTHON and WITH_USB=0 can be set.
set -eu
cd "$(dirname "$0")/.."
build=${BUILD:-build}
cargo=${CARGO:-cargo}
features=$([ "${WITH_USB:-1}" = 1 ] || echo --no-default-features)
"$cargo" fmt --all --check
"$cargo" clippy --locked --workspace --all-targets $features -- -D warnings
"$cargo" test --locked --workspace $features
"$cargo" run --locked --quiet -p xbctl $features -- --emulator info
make BUILD="$build" WITH_USB="${WITH_USB:-1}" CARGO="$cargo"
# A C program and the Python binding on the same library.
"${CC:-cc}" -std=c17 -Wall -Wextra -Werror -Iinclude ci/link.c -L"$build" -lxbridge -Wl,-rpath,"$(cd "$build" && pwd)" -o "$build/link"
"$build/link"
[ "$(uname)" = Darwin ] && end=dylib || end=so
XBRIDGE_LIBRARY="$build/libxbridge.$end" PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=python "${PYTHON:-python3}" -c 'import xbridge; xbridge.library()'
