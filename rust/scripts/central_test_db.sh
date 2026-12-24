#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: $0 <command> [args...]" >&2
  exit 64
fi

if [ "$1" = cargo ]; then
  shift
  set -- cargo-slot "$@"
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."
exec "$HOME/Documents/claude-config/tools/test-db/test-db-run" deadlock_test -- "$@"
