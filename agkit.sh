#!/usr/bin/env bash
set -euo pipefail

agkit_script_dir="$(dirname -- "${BASH_SOURCE[0]}")"
exec cargo run --quiet --locked --manifest-path "$agkit_script_dir/Cargo.toml" --bin agkit -- "$@"
