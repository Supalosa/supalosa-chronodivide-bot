//! Narrow C ABI used by the optional Node rollout adapter.
use crate::bots::Controller;
use crate::{
    BotRandomMode, Calibration, Command, GameInstance, OfflineOptions, OrderTarget, OrderType,
    PlayerSpec, Point, QueueUpdate, Scenario, create_game,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::ffi::{CStr, CString, c_char};
use std::fs::File;
use std::io::BufReader;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Init {
    scenario: ScenarioInput,
    calibration: Option<String>,
    seed: u64,
    players: [PlayerSpec; 2],
    #[serde(default)]
    native_controllers: [Option<String>; 2],
    starting_credits: u32,
    tick_rate: u32,
    short_game: bool,
    mcv_repacks: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ScenarioInput {
    File(String),
    Inline(Box<Scenario>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Target {
    Unit(u32),
    Tile(Point),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Action {
    Order {
        order: OrderType,
        units: Vec<u32>,
        target: Option<Target>,
    },
    Production {
        queue: usize,
        update: QueueUpdate,
        item: Option<String>,
        quantity: u32,
    },
    Place {
        item: String,
        tile: Point,
    },
    Repair {
        unit: u32,
    },
    Resign,
}

impl From<Action> for Command {
    fn from(value: Action) -> Self {
        match value {
            Action::Order {
                order,
                units,
                target,
            } => Self::Order {
                order,
                units,
                queued: false,
                target: target.map(|target| match target {
                    Target::Unit(id) => OrderTarget::Unit(id),
                    Target::Tile(point) => OrderTarget::Tile(point),
                }),
            },
            Action::Production {
                queue,
                update,
                item,
                quantity,
            } => Self::Production {
                queue,
                update,
                item,
                quantity,
            },
            Action::Place { item, tile } => Self::Place { item, tile },
            Action::Repair { unit } => Self::Repair(unit),
            Action::Resign => Self::Resign,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Request {
    Snapshot,
    Advance {
        steps: u32,
        commands: [Vec<Action>; 2],
    },
    CanPlace {
        slot: u8,
        item: String,
        tile: Point,
    },
}

fn open(input: &CStr) -> Result<GameInstance, String> {
    let config: Init =
        serde_json::from_slice(input.to_bytes()).map_err(|error| error.to_string())?;
    let load = |path: &str| {
        File::open(path)
            .map(BufReader::new)
            .map_err(|e| format!("{path}: {e}"))
    };
    let scenario = match config.scenario {
        ScenarioInput::File(path) => {
            serde_json::from_reader(load(&path)?).map_err(|e| e.to_string())?
        }
        ScenarioInput::Inline(scenario) => *scenario,
    };
    let mut options = OfflineOptions::new(config.seed, config.players);
    options.bot_random_mode = BotRandomMode::TypeScript;
    options.starting_credits = config.starting_credits;
    options.tick_rate = config.tick_rate;
    options.short_game = config.short_game;
    options.mcv_repacks = config.mcv_repacks;
    if let Some(path) = &config.calibration {
        options.calibration =
            serde_json::from_reader::<_, Calibration>(load(path)?).map_err(|e| e.to_string())?;
    }
    let [first, second] = config.native_controllers;
    let controller = |name: Option<String>| -> Result<_, String> {
        Ok(name
            .as_deref()
            .map(str::parse::<Controller>)
            .transpose()?
            .unwrap_or_default()
            .create())
    };
    create_game(scenario, options, [controller(first)?, controller(second)?])
}

fn snapshot(game: &GameInstance) -> Value {
    let api = game.game_api();
    let map = api.map();
    let players = game.get_player_stats().into_iter().enumerate().map(|(slot, player)| {
        let prod = api.player(slot as u8).expect("two slots").production();
        let available = prod.get_available_objects(None).map(|rule| (&rule.name, rule.queue)).collect::<Vec<_>>();
        let queues = (0..crate::QUEUE_COUNT).map(|queue| {
            let data = prod.get_queue_data(queue).expect("queue");
            let items = data.items.iter().map(|item| json!([item.rules.name, item.quantity])).collect::<Vec<_>>();
            json!([data.status as u8, items])
        }).collect::<Vec<_>>();
        json!({"name": player.name, "country": player.country, "spawn": player.spawn,
            "start": player.start_location, "credits": player.credits, "defeated": player.defeated,
            "power": {"total": player.power.total, "drain": player.power.drain, "isLowPower": player.power.is_low_power},
            "available": available, "queues": queues})
    }).collect::<Vec<_>>();
    let vision: [Vec<u32>; 2] = map.explored.each_ref().map(|tiles| {
        tiles
            .chunks(32)
            .map(|chunk| {
                chunk
                    .iter()
                    .enumerate()
                    .fold(0, |bits, (i, visible)| bits | (u32::from(*visible) << i))
            })
            .collect()
    });
    let units = api
        .get_all_units()
        .map(|unit| {
            json!([
                unit.id,
                unit.owner,
                unit.rules.name,
                unit.tile.x,
                unit.tile.y,
                unit.hit_points,
                unit.max_hit_points,
                unit.deployed,
                unit.is_idle,
                unit.just_fired,
                unit.has_wrench_repair,
                unit.airborne
            ])
        })
        .collect::<Vec<_>>();
    json!({"tick": game.get_current_tick(), "finished": game.is_finished(), "players": players, "vision": vision,
        "units": units, "resources": map.get_all_tiles_resource_data()})
}

fn call(game: &mut GameInstance, input: &CStr) -> Result<Value, String> {
    match serde_json::from_slice(input.to_bytes()).map_err(|error| error.to_string())? {
        Request::Snapshot => Ok(snapshot(game)),
        Request::CanPlace { slot, item, tile } => {
            Ok(json!(game.game_api().can_place_building(slot, &item, tile)))
        }
        Request::Advance { steps, commands } => {
            if !(1..=120).contains(&steps) {
                return Err("Expected 1 to 120 ticks for an advance".into());
            }
            for (slot, actions) in commands.into_iter().enumerate() {
                for action in actions {
                    game.enqueue(slot as u8, action.into())
                        .map_err(|e| format!("{e:?}"))?;
                }
            }
            for _ in 0..steps {
                if game.is_finished() {
                    break;
                }
                game.step().map_err(|e| format!("{e:?}"))?;
            }
            Ok(snapshot(game))
        }
    }
}

struct Handle(Result<GameInstance, String>);

// The addon holds each handle until close and sends only NUL-terminated JSON.
#[unsafe(no_mangle)]
extern "C" fn chrono_rollout_open(input: *const c_char) -> *mut Handle {
    Box::into_raw(Box::new(Handle(open(unsafe { CStr::from_ptr(input) }))))
}

#[unsafe(no_mangle)]
extern "C" fn chrono_rollout_call(handle: *mut Handle, input: *const c_char) -> *mut c_char {
    let input = unsafe { CStr::from_ptr(input) };
    let result = match &mut unsafe { &mut *handle }.0 {
        Ok(game) => call(game, input),
        Err(error) => Err(error.clone()),
    };
    let wire = match result {
        Ok(value) => json!({"value": value}),
        Err(error) => json!({"error": error}),
    };
    CString::new(wire.to_string())
        .expect("JSON encodes embedded NULs")
        .into_raw()
}

#[unsafe(no_mangle)]
extern "C" fn chrono_rollout_close(handle: *mut Handle) {
    drop(unsafe { Box::from_raw(handle) });
}

#[unsafe(no_mangle)]
extern "C" fn chrono_rollout_free(value: *mut c_char) {
    drop(unsafe { CString::from_raw(value) });
}
