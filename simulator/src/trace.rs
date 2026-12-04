use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trace {
    pub version: u32,
    pub game_api_version: String,
    pub engine_version: String,
    pub map_digest: String,
    pub seed: u64,
    pub engine_seed: u64,
    #[serde(default)]
    pub engine_rng_seed: Option<u32>,
    pub learner: PlayerId,
    pub players: [PlayerSpec; 2],
    pub initial_units: Vec<StartingUnit>,
    pub commands: Vec<Attempt>,
    pub births: Vec<Milestone>,
    pub removals: Vec<Milestone>,
    pub queues: Vec<QueueSnapshot>,
    pub snapshots: Vec<Snapshot>,
    #[serde(default)]
    pub income: Vec<Income>,
    pub end_tick: Tick,
    pub outcome: Outcome,
}

#[derive(Deserialize)]
pub struct Income {
    tick: Tick,
    player: PlayerId,
}

#[derive(Deserialize)]
pub struct Attempt {
    tick: Tick,
    player: PlayerId,
    command: RecordedCommand,
}

#[derive(Deserialize)]
pub struct Reference {
    id: UnitId,
    key: Option<EntityKey>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RecordedOrder {
    Supported(OrderType),
    Unsupported(String),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum RecordedCommand {
    Order {
        order: RecordedOrder,
        units: Vec<Reference>,
        tile: Option<Point>,
        target: Option<Reference>,
        queued: bool,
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
        unit: Reference,
    },
    Sell {
        unit: Reference,
    },
    Alliance {
        other: PlayerId,
        enabled: bool,
    },
    Resign,
    Unsupported {
        name: String,
    },
}

#[derive(Deserialize)]
pub struct Milestone {
    tick: Tick,
    key: EntityKey,
}

#[derive(Deserialize)]
pub struct QueueSnapshot {
    tick: Tick,
    production: [Vec<QueueObservation>; 2],
}

#[derive(Deserialize)]
struct QueueObservation {
    queue: usize,
    status: u8,
    items: Vec<ItemObservation>,
}

#[derive(Deserialize)]
struct ItemObservation {
    name: String,
}

#[derive(Deserialize)]
pub struct Snapshot {
    tick: Tick,
    players: [PlayerSnapshot; 2],
    units: Vec<StartingUnit>,
}

#[derive(Deserialize)]
struct PlayerSnapshot {
    credits: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub seed: u64,
    pub game_api_version: String,
    pub engine_version: String,
    pub expected: Outcome,
    pub actual: Outcome,
    pub expected_end_tick: Tick,
    pub actual_end_tick: Tick,
    pub commands_applied: u32,
    pub unresolved_references: u32,
    pub attack_tile_fallbacks: u32,
    pub rejected_commands: u32,
    pub unsupported_commands: u32,
    pub first_command_issue: Option<CommandIssue>,
    pub first_milestone_difference: Option<MilestoneDifference>,
    pub first_state_difference: Option<StateDifference>,
    pub first_unit_difference: Option<UnitDifference>,
    pub opening_milestones: u32,
    pub opening_milestones_within_240_ticks: u32,
    pub mean_absolute_credit_error: f64,
    pub first_income: [IncomeComparison; 2],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomeComparison {
    expected_tick: Option<Tick>,
    actual_tick: Option<Tick>,
    pub within_240_ticks: Option<bool>,
}

#[derive(Serialize)]
pub struct CommandIssue {
    tick: Tick,
    player: PlayerId,
    reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneDifference {
    kind: &'static str,
    key: EntityKey,
    expected_tick: Option<Tick>,
    actual_tick: Option<Tick>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateDifference {
    tick: Tick,
    expected_credits: [u32; 2],
    actual_credits: [u32; 2],
    expected_units: usize,
    actual_units: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitDifference {
    tick: Tick,
    key: EntityKey,
    expected: Option<UnitSnapshot>,
    actual: Option<UnitSnapshot>,
}

#[derive(Eq, PartialEq, Serialize)]
struct UnitSnapshot {
    tile: Point,
    hp: i32,
}

#[derive(Default)]
struct Diagnostics {
    unresolved: u32,
    fallbacks: u32,
    rejected: u32,
    unsupported: u32,
    applied: u32,
    first: Option<CommandIssue>,
}

impl Diagnostics {
    fn issue(&mut self, tick: Tick, player: PlayerId, reason: impl FnOnce() -> String) {
        if self.first.is_none() {
            self.first = Some(CommandIssue {
                tick,
                player,
                reason: reason(),
            });
        }
    }
}

impl Reference {
    fn resolve(
        &self,
        view: GameApi<'_>,
        attempt: &Attempt,
        diagnostics: &mut Diagnostics,
    ) -> Option<UnitId> {
        let id = self.key.as_ref().and_then(|key| view.resolve_key(key));
        if id.is_none() {
            diagnostics.unresolved += 1;
            diagnostics.issue(attempt.tick, attempt.player, || {
                format!("unresolved reference {} ({:?})", self.id, self.key)
            });
        }
        id
    }
}

impl Attempt {
    fn resolve(&self, view: GameApi<'_>, diagnostics: &mut Diagnostics) -> Option<Command> {
        Some(match &self.command {
            RecordedCommand::Order {
                order,
                units,
                tile,
                target,
                queued,
            } => {
                let order = match order {
                    RecordedOrder::Supported(order) => order,
                    RecordedOrder::Unsupported(name) => {
                        diagnostics.unsupported += 1;
                        diagnostics.issue(self.tick, self.player, || format!("unsupported order {name}"));
                        return None;
                    }
                };
                let units: Vec<_> = units
                    .iter()
                    .filter_map(|unit| unit.resolve(view, self, diagnostics))
                    .collect();
                let mut resolved_order = *order;
                let target = if let Some(reference) = target {
                    if let Some(id) = reference.resolve(view, self, diagnostics) {
                        Some(OrderTarget::Unit(id))
                    } else {
                        let point = tile.filter(|_| {
                            matches!(order, OrderType::Attack | OrderType::ForceAttack)
                        })?;
                        // The recording carries a last-known tile alongside the target identity.
                        diagnostics.fallbacks += 1;
                        resolved_order = OrderType::AttackMove;
                        Some(OrderTarget::Tile(point))
                    }
                } else {
                    tile.map(OrderTarget::Tile)
                };
                if units.is_empty() {
                    return None;
                }
                Command::Order {
                    order: resolved_order,
                    units,
                    target,
                    queued: *queued,
                }
            }
            RecordedCommand::Production {
                queue,
                update,
                item,
                quantity,
            } => Command::Production {
                queue: *queue,
                update: *update,
                item: item.clone(),
                quantity: *quantity,
            },
            RecordedCommand::Place { item, tile } => Command::Place {
                item: item.clone(),
                tile: *tile,
            },
            RecordedCommand::Repair { unit } => {
                Command::Repair(unit.resolve(view, self, diagnostics)?)
            }
            RecordedCommand::Sell { unit } => {
                Command::Sell(unit.resolve(view, self, diagnostics)?)
            }
            RecordedCommand::Alliance { other, enabled } => Command::Alliance {
                other: *other,
                enabled: *enabled,
            },
            RecordedCommand::Resign => Command::Resign,
            RecordedCommand::Unsupported { name } => {
                diagnostics.unsupported += 1;
                diagnostics.issue(self.tick, self.player, || {
                    format!("unsupported action {name}")
                });
                return None;
            }
        })
    }
}

impl Trace {
    pub fn tick_limit(&self) -> Tick {
        TICK_LIMIT.max(self.end_tick)
    }

    pub fn create_match(
        &self,
        scenario: Scenario,
        calibration: Calibration,
    ) -> Result<GameInstance, String> {
        if self.version != 1
            || self.game_api_version != "0.80.0"
            || self.engine_version != "0.85"
            || self.learner >= 2
            || self.map_digest != scenario.map.digest
            || self
                .commands
                .windows(2)
                .any(|pair| pair[0].tick > pair[1].tick)
        {
            return Err(format!(
                "incompatible or invalid trace for seed {}",
                self.seed
            ));
        }
        let mut options = OfflineOptions::new(self.engine_seed, self.players.clone());
        options.tick_limit = self.tick_limit();
        if let Some(seed) = self.engine_rng_seed {
            options.engine_rng_seed = seed;
        }
        options.initial_units = Some(self.initial_units.clone());
        options.calibration = calibration;
        create_game(scenario, options, [None, None])
    }

    pub fn compare(
        &self,
        scenario: Scenario,
        calibration: Calibration,
    ) -> Result<Comparison, String> {
        let game = self.create_match(scenario, calibration)?;
        let run = self.drive(game, self.tick_limit(), true, |_| {})?;
        let actual = run
            .game
            .outcome(self.learner)
            .ok_or("simulation did not finish")?;
        let first_birth = first_difference("birth", &self.births, &run.births);
        let first_removal = first_difference("removal", &self.removals, &run.removals);
        let first_milestone_difference = [first_birth, first_removal]
            .into_iter()
            .flatten()
            .min_by_key(|item| {
                item.expected_tick
                    .unwrap_or(TICK_LIMIT)
                    .min(item.actual_tick.unwrap_or(TICK_LIMIT))
            });
        let opening: Vec<_> = self
            .births
            .iter()
            .filter(|milestone| milestone.tick <= 1800 && milestone.tick > 0)
            .collect();
        let within_tolerance = opening
            .iter()
            .filter(|milestone| {
                run.births
                    .get(&milestone.key)
                    .is_some_and(|&tick| tick.abs_diff(milestone.tick) <= 240)
            })
            .count();
        Ok(Comparison {
            seed: self.seed,
            game_api_version: self.game_api_version.clone(),
            engine_version: self.engine_version.clone(),
            expected: self.outcome,
            actual,
            expected_end_tick: self.end_tick,
            actual_end_tick: run.game.get_current_tick(),
            commands_applied: run.diagnostics.applied,
            unresolved_references: run.diagnostics.unresolved,
            attack_tile_fallbacks: run.diagnostics.fallbacks,
            rejected_commands: run.diagnostics.rejected,
            unsupported_commands: run.diagnostics.unsupported,
            first_command_issue: run.diagnostics.first,
            first_milestone_difference,
            first_state_difference: run.first_state_difference,
            first_unit_difference: run.first_unit_difference,
            opening_milestones: opening.len() as u32,
            opening_milestones_within_240_ticks: within_tolerance as u32,
            mean_absolute_credit_error: if run.credit_samples > 0 {
                run.credit_error as f64 / f64::from(run.credit_samples)
            } else {
                0.0
            },
            first_income: std::array::from_fn(|slot| {
                let expected_tick = self
                    .income
                    .iter()
                    .find(|income| income.player as usize == slot)
                    .map(|income| income.tick);
                let actual_tick = run.first_income[slot];
                IncomeComparison {
                    expected_tick,
                    actual_tick,
                    within_240_ticks: expected_tick.map(|expected| {
                        actual_tick.is_some_and(|actual| actual.abs_diff(expected) <= 240)
                    }),
                }
            }),
        })
    }

    pub fn run_ticks(&self, game: GameInstance, ticks: Tick) -> Result<Tick, String> {
        Ok(self
            .drive(game, ticks, false, |_| {})?
            .game
            .get_current_tick())
    }

    pub fn state_at(
        &self,
        scenario: Scenario,
        calibration: Calibration,
        tick: Tick,
    ) -> Result<GameInstance, String> {
        let game = self.create_match(scenario, calibration)?;
        Ok(self.drive(game, tick, false, |_| {})?.game)
    }

    pub fn visit_ticks(
        &self,
        game: GameInstance,
        observe: impl FnMut(&GameInstance),
    ) -> Result<(), String> {
        self.drive(game, self.tick_limit(), false, observe)?;
        Ok(())
    }

    fn drive(
        &self,
        mut game: GameInstance,
        ticks: Tick,
        trace: bool,
        mut observe: impl FnMut(&GameInstance),
    ) -> Result<Run, String> {
        let mut diagnostics = Diagnostics::default();
        let mut cursor = 0;
        let mut next_snapshot = 0;
        let mut births = BTreeMap::new();
        let mut removals = BTreeMap::new();
        let mut first_state_difference = None;
        let mut first_unit_difference = None;
        let mut credit_error = 0u64;
        let mut credit_samples = 0;
        let mut first_income = [None; 2];
        if trace {
            for unit in game
                .game_api()
                .get_all_units()
                .filter(|unit| unit.owner != NEUTRAL_PLAYER)
            {
                births.insert(unit.key.clone(), 0);
            }
        }
        loop {
            observe(&game);
            let tick = game.get_current_tick();
            if trace
                && self
                    .snapshots
                    .get(next_snapshot)
                    .is_some_and(|snapshot| snapshot.tick == tick)
            {
                let reference = &self.snapshots[next_snapshot];
                let expected = reference.players.each_ref().map(|player| player.credits);
                let actual = game.get_player_stats().map(|player| player.credits);
                credit_error += (0..2)
                    .map(|i| u64::from(actual[i].abs_diff(expected[i])))
                    .sum::<u64>();
                credit_samples += 2;
                if first_state_difference.is_none() {
                    let expected_units = reference.units.len();
                    let actual_units = game
                        .game_api()
                        .get_all_units()
                        .filter(|unit| unit.owner != NEUTRAL_PLAYER)
                        .count();
                    if expected != actual || expected_units != actual_units {
                        first_state_difference = Some(StateDifference {
                            tick,
                            expected_credits: expected,
                            actual_credits: actual,
                            expected_units,
                            actual_units,
                        });
                    }
                }
                if first_unit_difference.is_none() {
                    first_unit_difference = reference.unit_difference(game.game_api());
                }
                next_snapshot += 1;
            }
            if game.is_finished() || tick >= ticks {
                break;
            }
            let mut active = Vec::new();
            for attempt in self.commands[cursor..]
                .iter()
                .take_while(|attempt| attempt.tick <= tick)
            {
                cursor += 1;
                if let Some(command) = attempt.resolve(game.game_api(), &mut diagnostics) {
                    game.enqueue(attempt.player, command)
                        .map_err(|error| format!("seed {}: {error:?}", self.seed))?;
                    if trace {
                        active.push(attempt);
                    }
                }
            }
            game.step()
                .map_err(|error| format!("seed {}: {error:?}", self.seed))?;
            if trace {
                active.sort_by_key(|attempt| attempt.player);
                for (attempt, result) in active.into_iter().zip(game.command_results()) {
                    if let Err(error) = &result.result {
                        diagnostics.rejected += 1;
                        diagnostics.issue(attempt.tick, attempt.player, || format!("{error:?}"));
                    } else {
                        diagnostics.applied += 1;
                    }
                }
                for event in game.events() {
                    if event.key.player == NEUTRAL_PLAYER {
                        continue;
                    }
                    match event.kind {
                        EventKind::Spawn => {
                            births.insert(event.key.clone(), event.tick);
                        }
                        EventKind::Destroy | EventKind::Unspawn => {
                            removals.insert(event.key.clone(), event.tick);
                        }
                        EventKind::Income { player, .. } => {
                            first_income[player as usize].get_or_insert(event.tick);
                        }
                        EventKind::OwnerChange {
                            old: NEUTRAL_PLAYER,
                            ..
                        } => {
                            births.insert(event.key.clone(), event.tick);
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(Run {
            game,
            diagnostics,
            births,
            removals,
            first_state_difference,
            first_unit_difference,
            credit_error,
            credit_samples,
            first_income,
        })
    }
}

struct Run {
    game: GameInstance,
    diagnostics: Diagnostics,
    births: BTreeMap<EntityKey, Tick>,
    removals: BTreeMap<EntityKey, Tick>,
    first_state_difference: Option<StateDifference>,
    first_unit_difference: Option<UnitDifference>,
    credit_error: u64,
    credit_samples: u32,
    first_income: [Option<Tick>; 2],
}

impl Snapshot {
    fn unit_difference(&self, view: GameApi<'_>) -> Option<UnitDifference> {
        let mut actual: BTreeMap<_, _> = view
            .get_all_units()
            .filter(|unit| unit.owner != NEUTRAL_PLAYER)
            .map(|unit| {
                (
                    unit.key,
                    UnitSnapshot {
                        tile: unit.tile,
                        hp: unit.hit_points,
                    },
                )
            })
            .collect();
        for unit in &self.units {
            let expected = UnitSnapshot {
                tile: unit.tile,
                hp: unit.hp,
            };
            let observed = actual.remove(&unit.key);
            if observed.as_ref() != Some(&expected) {
                return Some(UnitDifference {
                    tick: self.tick,
                    key: unit.key.clone(),
                    expected: Some(expected),
                    actual: observed,
                });
            }
        }
        actual
            .into_iter()
            .next()
            .map(|(key, actual)| UnitDifference {
                tick: self.tick,
                key: key.clone(),
                expected: None,
                actual: Some(actual),
            })
    }
}

fn first_difference(
    kind: &'static str,
    expected: &[Milestone],
    actual: &BTreeMap<EntityKey, Tick>,
) -> Option<MilestoneDifference> {
    let expected: BTreeMap<_, _> = expected.iter().map(|mark| (&mark.key, mark.tick)).collect();
    expected
        .keys()
        .copied()
        .chain(actual.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|key| {
            let expected_tick = expected.get(key).copied();
            let actual_tick = actual.get(key).copied();
            (expected_tick != actual_tick).then(|| MilestoneDifference {
                kind,
                key: key.clone(),
                expected_tick,
                actual_tick,
            })
        })
        .min_by_key(|diff| {
            diff.expected_tick
                .unwrap_or(TICK_LIMIT)
                .min(diff.actual_tick.unwrap_or(TICK_LIMIT))
        })
}

pub fn fit_production_times(traces: &[Trace]) -> Calibration {
    let mut samples: BTreeMap<String, Vec<Tick>> = BTreeMap::new();
    for trace in traces {
        let mut active: [[Option<(&str, Tick)>; QUEUE_COUNT]; 2] = [[None; QUEUE_COUNT]; 2];
        for snapshot in &trace.queues {
            for (slot, queues) in snapshot.production.iter().enumerate() {
                for queue in queues {
                    let Some(last) = active[slot].get_mut(queue.queue) else {
                        continue;
                    };
                    let name = queue.items.first().map(|item| item.name.as_str());
                    match (queue.status, name, *last) {
                        (1, Some(name), Some((last, _))) if name == last => {}
                        (1, Some(name), _) => *last = Some((name, snapshot.tick)),
                        (3, Some(name), Some((previous, started)))
                            if name == previous && snapshot.tick > started =>
                        {
                            samples
                                .entry(name.to_owned())
                                .or_default()
                                .push(snapshot.tick - started + 1);
                            *last = None;
                        }
                        _ => *last = None,
                    }
                }
            }
        }
    }
    Calibration {
        production_ticks: samples
            .into_iter()
            .map(|(name, mut values)| {
                // A lower quartile avoids stretching a nominal build because one sampled queue ran out of money.
                values.sort_unstable();
                let duration = values[(values.len() - 1) / 4];
                (name, duration)
            })
            .collect(),
    }
}
