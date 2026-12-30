#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
# Build version 0.1.0, which is C and Python, and compare this one with it.  Arguments go to compare.py.
# OLD=DIR names a driver/ directory of version 0.1.0; without it the files come from the history of this repository.
set -eu
revision=4086a78
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
python=${PYTHON:-python3}
export PYTHONDONTWRITEBYTECODE=1
if [ -z "${OLD:-}" ]; then
    git -C "$root" archive "$revision" driver | tar -x -C "$work"
    OLD=$work/driver
fi
OLD=$(cd "$OLD" && pwd)
make -C "$OLD" BUILD="$work/c" WITH_USB=0 >/dev/null
cd "$root"
cargo build --release --workspace --lib --bins --examples
target=$(cargo metadata --format-version 1 --no-deps | "$python" -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')/release
[ "$(uname)" = Darwin ] && end=dylib || end=so
# The tests of version 0.1.0 on the new library, without the one that reads through the second half of the buffer.
XBRIDGE_LIBRARY="$target/libxbridge_c.$end" "$python" -c '
import sys, unittest
def tests(suite):
    for test in suite:
        yield from tests(test) if isinstance(test, unittest.TestSuite) else (test,)
found = tests(unittest.defaultTestLoader.discover(sys.argv[1]))
suite = unittest.TestSuite(test for test in found if "bulk_read_in_two_halves" not in test.id())
sys.exit(not unittest.TextTestRunner().run(suite).wasSuccessful())
' "$OLD/tests"
"$python" driver/compare/compare.py --old "$OLD" --old-library "$work/c/libxbridge.$end" --new-library "$target/libxbridge_c.$end" \
    --model-library "$target/libxbridge_compare.$end" --bin "$target" "$@"
