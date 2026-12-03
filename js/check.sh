#!/bin/sh
# The TypeScript and wasm platforms' checks, as .config/nplan/config.styx runs
# them:
#
#   js/check.sh typecheck        deno check of the package and its tests
#   js/check.sh read-only-core   the release build of both wasm modules, and
#                                the check that the main one links neither the
#                                textual parser nor a grammar writer
#
# A check's command is not run by a shell, so its steps live here.
set -eu
cd "$(dirname "$0")"
case "${1:-}" in
typecheck)
    deno check
    ;;
read-only-core)
    node build.mjs --read-only-core
    ;;
*)
    echo "usage: js/check.sh typecheck|read-only-core" >&2
    exit 2
    ;;
esac
