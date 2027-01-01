#!/bin/sh
# Run the cases of twin.toml:  LUNCOSIM=/path/to/luncosim sh test.sh [--case TEXT] [--jobs N]
exec "${LUNCOSIM:-luncosim}" test-twin --twin "$(dirname "$0")" "$@"
