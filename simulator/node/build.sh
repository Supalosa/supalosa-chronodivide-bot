#!/bin/sh
set -eu

simulator_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
node_headers=${NODE_INCLUDE_DIR:-$(node -p 'require("node:path").resolve(process.execPath, "../../include/node")')}
if [ ! -f "$node_headers/node_api.h" ]; then
    echo "Set NODE_INCLUDE_DIR to the directory containing node_api.h" >&2
    exit 1
fi

target_dir="$simulator_dir/target"
cargo build --manifest-path "$simulator_dir/Cargo.toml" --target-dir "$target_dir" --release --locked
"${CXX:-c++}" -std=c++17 -O3 -Wall -Wextra -shared -fPIC -I "$node_headers" \
    "$simulator_dir/node/rollout.cc" -L "$target_dir/release" '-Wl,-rpath,$ORIGIN' -lbot_simulator \
    -o "$target_dir/release/chrono_rollout.node"
