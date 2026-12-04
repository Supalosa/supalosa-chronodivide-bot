# Chrono Divide offline simulator

The Rust crate runs a deterministic, headless simulation of two-player France–Iraq land matches. A scenario supplies the map geometry and parsed INI rules. Native callers can implement the `Bot` trait or enqueue typed commands and advance the game directly.

The [Node adapter](node/src/rustMatch.ts) supports TypeScript `Bot` subclasses that use the offline API methods listed here. It loads the map and rules through Chrono Divide Game API 0.80.0 and exposes player, unit, map, production, and placement queries through the bot context. For TypeScript-controlled slots, it calls `onGameInit` and `onGameStart` once, then calls `onGameTick` once per update while the match is running. The Rust engine advances one tick per update by default. Set `ticksPerUpdate` to batch 1–120 ticks. The adapter currently covers offline commands and these lifecycle callbacks.

## Run the example

The example uses Linux, Node 20.19 or later in the 20.x series, Rust 1.88 or later, a C++ compiler, and the Node headers. Set `NODE_INCLUDE_DIR` when the headers are installed somewhere other than the Node installation's `include/node` directory. Run from the repository root.

```sh
npm ci --prefix simulator/node
npm run build --prefix simulator/node
unzip -nq packages/chronodivide-bot-driver/data/headless-mix.zip -d packages/chronodivide-bot-driver/data
sh simulator/node/build.sh
node simulator/node/dist/demo.js
```

The [example](node/src/demo.ts) deploys both MCVs, queues each faction's power plant, then finds legal placement tiles. It prints the tick and the two buildings placed. It uses the repository's small test map and can take a map filename as its first argument. Set `MIX_DIR` to point to a different local game-data directory.

## Run the native scripted bot

The Rust port of Supalosa's scripted bot handles construction, production, scouting, defence, and attacks. Pass `--native` to the demo to let it control both sides.

```sh
node simulator/node/dist/demo.js --native
```

To run a full match on an exported scenario, choose a controller for each side. The available controllers are `supalosa`, `idle`, `infantry-rush`, `turtle`, `air`, and `tank-mass`.

```sh
simulator/target/release/bot-simulator bot-match replays/parity/scenario.json 42 French supalosa Arabs supalosa
```

Rust callers can pass `Controller::Supalosa.create()` to `create_game` or instantiate `SupalosaBot::default()`. In the Node adapter, `nativeControllers` selects a native controller per slot. For example, `[null, "supalosa"]` runs the supplied TypeScript bot in the first slot and the Rust scripted bot in the second.

## Benchmark scripted matches

Build the example prerequisites above, then compile the repository's TypeScript bot into the adapter package. Both TypeScript configurations use the same bot code and the adapter's pinned Chrono Divide Game API 0.80.0.

```sh
npm ci
npm run build:benchmark-bot --prefix simulator/node
node simulator/node/dist/benchmarkBots.js 5
```

The benchmark runs one match at a time on `simple-1v1-no-preview.map`, with France at spawn 0 and Iraq at spawn 1. It warms up each configuration once, then measures five paired seeds by default. Each match runs until defeat or 18,000 ticks. The timing includes bot decisions and the Node adapter's state transfers where applicable. The adapter advances 12 ticks per update to match the stock bot's decision interval. Setup, rendering, and checksum generation are outside the timed loop.

Measured on a Ryzen 7 7800X3D with Node 20.20.0 and an optimized Rust build. Throughput is total ticks divided by total measured time. The match durations include early defeats, so use ticks per second for the speed ratios.

| Bots | Engine | Ticks/s | Mean match time | Speed vs. TypeScript engine |
| --- | --- | ---: | ---: | ---: |
| TypeScript | TypeScript | 1,807 | 2.694 s | 1.00× |
| TypeScript | Rust via Node adapter | 3,728 | 1.211 s | 2.06× |
| Rust | Rust | 61,230 | 0.074 s | 33.89× |

## Run the Rust tests

```sh
cargo test --manifest-path simulator/Cargo.toml --locked
```

## Compare a replay

The exporter accepts two-player offline engine 0.85 replays with the supported France–Iraq match settings. It writes the initial scenario, recorded commands, and JavaScript checksum rows. Point `MIX_DIR` at local game data containing the recording's map.

```sh
node simulator/node/dist/exportReplay.js match.rpl replays/parity
simulator/target/release/bot-simulator checksums replays/parity/scenario.json replays/parity/trace.json > replays/parity/rust-checksums.json
```

Both engines emit one row per tick, including tick zero. The checksums cover player credits and power, the player roster and unit state at tile resolution, production queues, and map resources. Use `compare`, `state`, or `checksum-state` to inspect mismatches, and `benchmark` to time the trace without generating checksums.

All 137,774 checksum rows and the end ticks matched across six Tour of Egypt replays used for local verification.
