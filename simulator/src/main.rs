use bot_simulator::checksum::ChecksumState;
use bot_simulator::trace::Trace;
use bot_simulator::{Calibration, Scenario, Tick};
use serde::{Serialize, de::DeserializeOwned};
use std::env;
use std::error::Error;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Barrier;
use std::time::Instant;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "Commands:\n  compare <scenario.json> <trace.json> [calibration.json]\n  state <scenario.json> <trace.json> <tick> [calibration.json]\n  checksums <scenario.json> <trace.json> [calibration.json]\n  checksum-state <scenario.json> <trace.json> <tick> [calibration.json]\n  benchmark <scenario.json> <trace.json> <ticks|full> <repeats> <workers> [calibration.json]";

fn read<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T> {
    let path = path.as_ref();
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .map_err(|error| format!("{}: {error}", path.display()).into())
}

fn output(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn load_calibration(path: Option<&String>) -> Result<Calibration> {
    path.map(read).transpose().map(Option::unwrap_or_default)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Benchmark {
    workers: usize,
    ticks: u64,
    ticks_per_second: f64,
    workloads_per_second: f64,
    complete_matches_per_second: Option<f64>,
    wall_seconds: f64,
}

fn benchmark(
    scenario: Scenario,
    trace: Trace,
    ticks: Tick,
    repeats: u32,
    workers: usize,
    calibration: Calibration,
) -> Result<()> {
    if ticks > trace.end_tick || repeats == 0 || !(1..=64).contains(&workers) {
        return Err("invalid benchmark workload".into());
    }
    let barrier = Barrier::new(workers);
    let results = std::thread::scope(|scope| {
        let mut lanes = Vec::new();
        for _ in 0..workers {
            let (barrier, scenario, calibration, trace) =
                (&barrier, &scenario, &calibration, &trace);
            lanes.push(scope.spawn(move || -> std::result::Result<_, String> {
                barrier.wait();
                let started = Instant::now();
                let mut simulation = 0.0;
                let mut simulated_ticks = 0u64;
                for _ in 0..repeats {
                    let game = trace.create_match(scenario.clone(), calibration.clone())?;
                    let start = Instant::now();
                    let reached = trace
                        .run_ticks(game, if ticks > 0 { ticks } else { trace.tick_limit() })?;
                    simulation += start.elapsed().as_secs_f64();
                    if ticks > 0 && reached != ticks {
                        return Err(format!(
                            "simulation finished at {reached} before the benchmark tick {ticks}"
                        ));
                    }
                    simulated_ticks += u64::from(reached);
                }
                Ok((started, Instant::now(), simulation, simulated_ticks))
            }));
        }
        lanes
            .into_iter()
            .map(|lane| {
                lane.join()
                    .map_err(|_| "benchmark worker panicked".to_owned())?
            })
            .collect::<std::result::Result<Vec<_>, _>>()
    })?;
    let start = results.iter().map(|r| r.0).min().expect("positive workers");
    let end = results.iter().map(|r| r.1).max().expect("positive workers");
    let wall = (end - start).as_secs_f64();
    let matches = workers as u64 * u64::from(repeats);
    let total = results.iter().map(|result| result.3).sum::<u64>();
    output(&Benchmark {
        workers,
        ticks: total,
        ticks_per_second: total as f64 / if workers == 1 { results[0].2 } else { wall },
        workloads_per_second: matches as f64 / wall,
        complete_matches_per_second: (ticks == 0).then_some(matches as f64 / wall),
        wall_seconds: wall,
    })
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        return Err(USAGE.into());
    };
    match command {
        "compare" if (3..=4).contains(&args.len()) => {
            let scenario = read(&args[1])?;
            let trace: Trace = read(&args[2])?;
            output(&trace.compare(scenario, load_calibration(args.get(3))?)?)
        }
        "checksums" if (3..=4).contains(&args.len()) => {
            let trace: Trace = read(&args[2])?;
            let game = trace.create_match(read(&args[1])?, load_calibration(args.get(3))?)?;
            let mut rows = Vec::new();
            trace.visit_ticks(game, |game| {
                rows.push(
                    ChecksumState::from_game(game.game_api()).at_tick(game.get_current_tick()),
                );
            })?;
            output(&rows)
        }
        "checksum-state" if (4..=5).contains(&args.len()) => {
            let trace: Trace = read(&args[2])?;
            let tick = args[3].parse()?;
            let game = trace.state_at(read(&args[1])?, load_calibration(args.get(4))?, tick)?;
            if game.get_current_tick() != tick {
                return Err(format!("simulation ended before tick {tick}").into());
            }
            output(&ChecksumState::from_game(game.game_api()))
        }
        "state" if (4..=5).contains(&args.len()) => {
            let trace: Trace = read(&args[2])?;
            let game = trace.state_at(
                read(&args[1])?,
                load_calibration(args.get(4))?,
                args[3].parse()?,
            )?;
            let view = game.game_api();
            let units: Vec<_> = view
                .get_all_units()
                .map(|unit| {
                    serde_json::json!({
                        "key": unit.key, "tile": unit.tile, "hp": unit.hit_points,
                        "cargo": unit.cargo, "deployed": unit.deployed,
                    })
                })
                .collect();
            let players = game.get_player_stats().map(|player| serde_json::json!({
                "name": player.name, "credits": player.credits, "power": player.power, "defeated": player.defeated,
            }));
            output(
                &serde_json::json!({ "tick": game.get_current_tick(), "players": players, "units": units }),
            )
        }
        "benchmark" if (6..=7).contains(&args.len()) => benchmark(
            read(&args[1])?,
            read(&args[2])?,
            if args[3] == "full" {
                0
            } else {
                args[3].parse()?
            },
            args[4].parse()?,
            args[5].parse()?,
            load_calibration(args.get(6))?,
        ),
        "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}
