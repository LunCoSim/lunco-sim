#!/bin/sh
# Write the scenes:  LUNCOSIM=/path/to/luncosim sh build.sh
exec "${LUNCOSIM:-luncosim}" run "$(dirname "$0")/tools/build/scenes.rhai"
