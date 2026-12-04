mod advanced;
mod ballistic;
mod combat;
mod crew;
mod debris;
mod drive;
mod economy;
mod homing;
mod jump;
mod random;

use crate::map::{MapApi, MapState};
use crate::model::*;
use std::array;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

type RuleId = usize;

const INFANTRY_SUBCELLS: [(f64, f64); 3] = [(0.25, -0.25), (0.25, 0.25), (-0.25, 0.25)];
const MAP_INFANTRY_SUBCELL: (f64, f64) = (-0.25, -0.25);

fn reference_sqrt(value: f64) -> f64 {
    // The reference uses Newton iteration to normalize movement vectors.
    let mut estimate = value / 3.0;
    if estimate <= 0.0 || !estimate.is_finite() {
        return value.sqrt();
    }
    let mut previous = f64::INFINITY;
    loop {
        let next = (value / estimate + estimate) / 2.0;
        if (next - estimate).abs() <= 5e-15 || next == previous {
            return next;
        }
        previous = estimate;
        estimate = next;
    }
}

/// Selects the bot decision stream independently of the simulation's RNG.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum BotRandomMode {
    #[default]
    SplitMix64,
    /// Matches the seeded random stream used by the TypeScript offline driver.
    TypeScript,
}

/// Advance the TypeScript offline driver's seeded bot random stream.
pub fn typescript_bot_random(seed: &mut u32) -> f64 {
    *seed = seed.wrapping_add(0x6d2b_79f5);
    let mut value = (*seed ^ (*seed >> 15)).wrapping_mul(*seed | 1);
    value ^= value.wrapping_add((value ^ (value >> 7)).wrapping_mul(value | 61));
    f64::from(value ^ (value >> 14)) * (1.0 / 4_294_967_296.0)
}

pub struct OfflineOptions {
    pub seed: u64,
    pub bot_random_mode: BotRandomMode,
    pub engine_rng_seed: u32,
    pub players: [PlayerSpec; 2],
    pub starting_credits: u32,
    pub tick_rate: u32,
    pub tick_limit: Tick,
    pub short_game: bool,
    pub mcv_repacks: bool,
    pub initial_units: Option<Vec<StartingUnit>>,
    pub calibration: Calibration,
}

impl OfflineOptions {
    pub fn new(seed: u64, players: [PlayerSpec; 2]) -> Self {
        Self {
            seed,
            bot_random_mode: BotRandomMode::default(),
            engine_rng_seed: seed as u32,
            players,
            starting_credits: 10_000,
            tick_rate: 60,
            tick_limit: TICK_LIMIT,
            short_game: true,
            mcv_repacks: true,
            initial_units: None,
            calibration: Calibration::default(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ProductionItem {
    rule: RuleId,
    quantity: u32,
    progress: u32,
    spent: u32,
    credits_leftover: f64,
    ready: bool,
    ready_at: Tick,
}

#[derive(Default)]
struct Queue {
    items: VecDeque<ProductionItem>,
    paused: bool,
}

impl Queue {
    fn status(&self) -> QueueStatus {
        match self.items.front() {
            None => QueueStatus::Idle,
            Some(item) if item.ready => QueueStatus::Ready,
            Some(_) if self.paused => QueueStatus::OnHold,
            Some(_) => QueueStatus::Active,
        }
    }
}

struct Player {
    spec: PlayerSpec,
    credits: u32,
    power: PowerData,
    allied: bool,
    defeated: bool,
    queues: [Queue; QUEUE_COUNT],
    owned: Vec<u32>,
    built: Vec<u32>,
    factories: [u32; 6],
}

impl Player {
    fn new(spec: PlayerSpec, credits: u32, rule_count: usize) -> Self {
        Self {
            spec,
            credits,
            power: PowerData::default(),
            allied: false,
            defeated: false,
            queues: array::from_fn(|_| Queue::default()),
            owned: vec![0; rule_count],
            built: vec![0; rule_count],
            factories: [0; 6],
        }
    }
}

#[derive(Clone, Copy)]
struct Order {
    kind: OrderType,
    target: Option<OrderTarget>,
    pursuit_at_issue: Option<LastPursuitTarget>,
}

impl Order {
    fn idle(rule: &ObjectRule) -> Self {
        Self {
            kind: if rule.default_to_guard_area && !rule.harvester {
                OrderType::GuardArea
            } else {
                OrderType::Guard
            },
            target: None,
            pursuit_at_issue: None,
        }
    }
}

#[derive(Clone, Copy, Default)]
enum PursuitStop {
    #[default]
    None,
    AtWaypoint,
    Relocate(Point),
}

#[derive(Clone, Copy)]
struct LastPursuitTarget {
    tile: Point,
    checked_at: Tick,
    range: f64,
    cell_rangefinding: bool,
}

struct FactoryEgress {
    path: VecDeque<Point>,
    rally_after_exit: Option<Point>,
    resume_at: Tick,
    moving: bool,
    cleared_factory: bool,
    cancel_rally: bool,
    order_received_at_waypoint: bool,
}

#[derive(Clone, Copy)]
struct InfantryStep {
    tick: Tick,
    heading: i16,
    speed: f64,
    velocity: [f64; 2],
}

struct RefineryDocking {
    refinery: UnitId,
    entrance: Point,
    dock: Point,
    started_at: Tick,
    unload_at: Option<Tick>,
    ground_phase: Option<GroundDockPhase>,
}

#[derive(Clone, Copy)]
enum GroundDockPhase {
    Queueing,
    Waiting(Tick),
    Approaching,
    Turning,
    Unloading(Tick),
}

struct Unit {
    key: EntityKey,
    update_order: u64,
    rule: RuleId,
    owner: PlayerId,
    x: f64,
    y: f64,
    subcell: (f64, f64),
    motion_origin: [f64; 3],
    hp: i32,
    altitude: f64,
    airborne: bool,
    jumpjet_motion: advanced::JumpjetMotion,
    crashing: Option<advanced::Crash>,
    aim: f64,
    desired_aim: f64,
    hull_aim: Option<f64>,
    rocket_ready_at: Tick,
    rocket_launching_until: Tick,
    rocket_flight: Option<advanced::RocketFlight>,
    veteran_level: u8,
    experience: f64,
    deployed: bool,
    repair: bool,
    idle_action_cooldown: Option<Tick>,
    passive_target_acquired: Tick,
    retaliation_pending: bool,
    attack_move_pending: bool,
    attack_move_interruption: AttackMoveInterruption,
    queued_order_released: Tick,
    repair_cooldown: f64,
    self_heal_cooldown: Option<f64>,
    repair_fraction: f64,
    order: Order,
    pending_movement_order: Option<(Order, Tick)>,
    pending_move_plan: Option<(Point, VecDeque<Point>)>,
    queued: VecDeque<Order>,
    path: VecDeque<Point>,
    destination: Option<Point>,
    waypoint: Option<Point>,
    tile_claim_since: Tick,
    waypoint_claim_since: Tick,
    waiting_for_waypoint: Option<(Point, Tick)>,
    repath_around_units: bool,
    retaining_infantry_move: bool,
    move_aside: Option<drive::MoveAside>,
    survivor_scatter: Option<crew::SurvivorScatter>,
    infantry_step: Option<InfantryStep>,
    desired_subcell: Option<(f64, f64)>,
    drive: drive::GroundDrive,
    next_repath: Tick,
    next_waypoint: Tick,
    next_fire: Tick,
    projectile_burst: Option<combat::ProjectileBurst>,
    fire_windup: Option<(UnitId, Tick)>,
    last_in_range_target: Option<UnitId>,
    last_range_move_from: Option<Point>,
    range_move_retry_at: Option<Tick>,
    pursuit_check_at: Tick,
    last_drive_range_check: Option<Tick>,
    pursuit_retarget: Option<Point>,
    suppressed_until: Tick,
    last_fire: Option<Tick>,
    auto_target: Option<UnitId>,
    opportunity_target: Option<(UnitId, Tick)>,
    retaliate_target: Option<UnitId>,
    pursuit_stop: PursuitStop,
    last_pursuit_target: Option<LastPursuitTarget>,
    pursuing_last_target: bool,
    attack_move_fired: bool,
    guard_anchor: Option<Point>,
    returning_to_guard: bool,
    passive_scan_cooldown: Tick,
    cargo: u32,
    bails: u32,
    returning_cargo: bool,
    docking: Option<RefineryDocking>,
    resource: Option<usize>,
    next_harvest: Tick,
    last_teleport_at: Option<Tick>,
    revealed_from: Option<Point>,
    pending_deploy: Option<Tick>,
    free_unit_at: Option<Tick>,
    weapons_ready_at: Tick,
    jump: Option<jump::Jump>,
    egress: Option<FactoryEgress>,
    factory_departure: Option<advanced::FactoryDeparture>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttackMoveInterruption {
    None,
    DormantOpportunity,
    DormantChild,
}

impl Unit {
    fn desired_subcell(&self) -> (f64, f64) {
        self.desired_subcell.unwrap_or(self.subcell)
    }

    fn reserved_waypoint(&self) -> Option<Point> {
        self.waypoint.or_else(|| {
            self.egress
                .as_ref()
                .filter(|egress| egress.moving)
                .and_then(|egress| egress.path.front().copied())
        })
    }

    fn tile(&self) -> Point {
        Point::new(self.x.round() as i32, self.y.round() as i32)
    }

    fn remember_tile_entry(&mut self, from: Point, waypoint: Point, tick: Tick) {
        let tile = self.tile();
        if tile != from {
            self.tile_claim_since = if tile == waypoint {
                self.waypoint_claim_since
            } else {
                tick
            };
        }
    }

    fn at_waypoint(&self, tick: Tick) -> bool {
        let tile = self.tile();
        tick >= self.next_waypoint
            && (self.x, self.y)
                == (
                    f64::from(tile.x) + self.subcell.0,
                    f64::from(tile.y) + self.subcell.1,
                )
    }

    fn finish_projectile_burst(&mut self, tick: Tick) {
        if let Some(burst) = self.projectile_burst.take() {
            // Ending an attack with rounds left starts the weapon's full
            // reload even if the next round was ready.
            self.next_fire = tick.saturating_add(burst.recovery);
        }
    }

    fn order(&mut self, order: Order, tick: Tick) {
        let selected_pursuit_waypoint = order.kind == OrderType::AttackMove
            && matches!(self.order.kind, OrderType::Attack | OrderType::ForceAttack)
            && self.path.front().is_some_and(|&waypoint| {
                self.drive.blocked_since(waypoint).is_some()
                    && !self.drive.turning_at_blocked_waypoint(self.tile())
            });
        if selected_pursuit_waypoint {
            // The replacement selects a new waypoint after the previous
            // pursuit's waypoint was already selected and waiting.
            self.drive.speed_penalty = false;
        }
        self.order = order;
        self.pending_movement_order = None;
        self.pending_move_plan = None;
        self.path.clear();
        self.destination = None;
        self.waypoint = None;
        self.waiting_for_waypoint = None;
        self.repath_around_units = false;
        self.retaining_infantry_move = false;
        self.move_aside = None;
        self.survivor_scatter = None;
        self.drive.stop();
        self.drive.has_momentum = selected_pursuit_waypoint;
        self.auto_target = None;
        // Replacement movement tasks leave the separate opportunity-fire slot in place.
        if self.attack_move_interruption != AttackMoveInterruption::DormantOpportunity
            || !matches!(
                order.kind,
                OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
            )
        {
            self.opportunity_target = None;
            self.attack_move_interruption = AttackMoveInterruption::None;
        }
        self.retaliate_target = None;
        self.retaliation_pending = false;
        self.pursuit_stop = PursuitStop::None;
        self.last_pursuit_target = None;
        self.pursuing_last_target = false;
        self.attack_move_fired = false;
        self.attack_move_pending = false;
        self.guard_anchor = None;
        self.returning_to_guard = false;
        self.fire_windup = None;
        self.finish_projectile_burst(tick);
        self.last_in_range_target = None;
        self.last_range_move_from = None;
        self.range_move_retry_at = None;
        self.pursuit_check_at = 0;
        self.last_drive_range_check = None;
        self.pursuit_retarget = None;
        self.hull_aim = None;
        self.jumpjet_motion.attack_stop = None;
        self.jumpjet_motion.attack_retry = None;
        self.next_repath = 0;
        self.docking = None;
        self.next_waypoint = 0;
    }
}

struct State {
    map: MapState,
    general: GeneralRules,
    rules: Vec<ObjectRule>,
    names: HashMap<String, RuleId>,
    build_ticks: Vec<Tick>,
    unit_ids: HashMap<EntityKey, UnitId>,
    ordinals: [Vec<u32>; 3],
    units: Vec<Option<Unit>>,
    unit_update_order: Vec<UnitId>,
    next_update_order: u64,
    occupied: Vec<Option<UnitId>>,
    explored: [Vec<bool>; 2],
    players: [Player; 2],
    production_recheck: [bool; 2],
    tick: Tick,
    game_time_ms: f64,
    last_defeat_check_ms: f64,
    tick_rate: u32,
    tick_limit: Tick,
    short_game: bool,
    mcv_repacks: bool,
    seed: u64,
    bot_random_mode: BotRandomMode,
    engine_random: random::MersenneTwister,
    falling_effects: Vec<advanced::FallingEffect>,
    ballistic_flights: Vec<ballistic::BallisticFlight>,
    homing_flights: Vec<homing::Flight>,
    debris_smudges: std::collections::HashSet<Point>,
    events: Vec<GameEvent>,
    messages: Vec<(PlayerId, DebugMessage)>,
    ended: bool,
}

#[derive(Debug)]
pub struct CommandResult {
    pub player: PlayerId,
    pub result: Result<(), Rejection>,
}

pub struct GameInstance {
    state: State,
    bots: [Option<Box<dyn Bot>>; 2],
    buffered: [Vec<Command>; 2],
    command_results: Vec<CommandResult>,
}

pub trait Bot: Send {
    /// Units currently assigned to this bot's missions.
    fn mission_unit_ids(&self) -> HashSet<UnitId> {
        HashSet::new()
    }
    fn on_game_init(&mut self, _context: &mut BotContext<'_>) {}
    fn on_game_start(&mut self, _context: &mut BotContext<'_>) {}
    fn on_game_tick(&mut self, _context: &mut BotContext<'_>) {}
    fn on_game_event(&mut self, _event: &GameEvent, _context: &mut BotContext<'_>) {}
}

pub fn create_game(
    scenario: Scenario,
    options: OfflineOptions,
    bots: [Option<Box<dyn Bot>>; 2],
) -> Result<GameInstance, String> {
    let mut game = GameInstance {
        state: State::new(scenario, options)?,
        bots,
        buffered: array::from_fn(|_| Vec::new()),
        command_results: Vec::new(),
    };
    for slot in 0..2 {
        game.call_bot(slot, |bot, context| bot.on_game_init(context));
    }
    for slot in 0..2 {
        game.call_bot(slot, |bot, context| bot.on_game_start(context));
    }
    Ok(game)
}

impl GameInstance {
    pub fn game_api(&self) -> GameApi<'_> {
        GameApi { state: &self.state }
    }
    pub fn get_current_tick(&self) -> Tick {
        self.state.tick
    }
    pub fn get_tick_rate(&self) -> u32 {
        self.state.tick_rate
    }
    pub fn is_finished(&self) -> bool {
        self.state.ended || self.state.tick_limit <= self.state.tick
    }

    pub fn get_player_stats(&self) -> [PlayerData<'_>; 2] {
        array::from_fn(|slot| self.state.player_data(slot))
    }

    pub fn outcome(&self, point_of_view: PlayerId) -> Option<Outcome> {
        if point_of_view >= 2 || !self.is_finished() {
            return None;
        }
        let flags = self.state.players.each_ref().map(|player| player.defeated);
        Some(match flags {
            [false, false] => Outcome::Timeout,
            [true, true] => Outcome::Draw,
            _ if flags[point_of_view as usize] => Outcome::Loss,
            _ => Outcome::Win,
        })
    }

    /// Admit a scheduled ground reinforcement to an empty tile in an offline scenario.
    pub fn spawn_reinforcement(
        &mut self,
        player: PlayerId,
        name: &str,
        tile: Point,
    ) -> Result<UnitId, Rejection> {
        if self.is_finished() {
            return Err(Rejection::Finished);
        }
        if player >= 2 || self.state.players[player as usize].defeated {
            return Err(Rejection::InvalidPlayer);
        }
        let index = *self.state.names.get(name).ok_or(Rejection::ItemUnavailable)?;
        let rule = &self.state.rules[index];
        if !matches!(rule.object_type, INFANTRY | VEHICLE)
            || !rule.owners.contains(&self.state.players[player as usize].spec.country)
        {
            return Err(Rejection::ItemUnavailable);
        }
        let game = self.game_api();
        if !game.map().is_passable_tile(tile, false) || game.get_all_units().any(|u| u.tile == tile) {
            return Err(Rejection::InvalidPlacement);
        }
        let id = self.state.spawn(player, index, tile);
        self.state.update_visibility();
        Ok(id)
    }

    pub fn enqueue(&mut self, player: PlayerId, command: Command) -> Result<(), Rejection> {
        if self.is_finished() {
            return Err(Rejection::Finished);
        }
        self.buffered
            .get_mut(player as usize)
            .ok_or(Rejection::InvalidPlayer)?
            .push(command);
        Ok(())
    }

    pub fn mission_unit_ids(&self, player: PlayerId) -> Result<HashSet<UnitId>, Rejection> {
        let bot = self
            .bots
            .get(player as usize)
            .ok_or(Rejection::InvalidPlayer)?;
        Ok(bot
            .as_ref()
            .map(|bot| bot.mission_unit_ids())
            .unwrap_or_default())
    }

    /// Give an external controller exclusive orders for the selected units for the next tick.
    pub fn reserve_unit_orders(
        &mut self,
        player: PlayerId,
        ids: &[UnitId],
    ) -> Result<(), Rejection> {
        let commands = self
            .buffered
            .get_mut(player as usize)
            .ok_or(Rejection::InvalidPlayer)?;
        commands.retain_mut(|command| {
            if let Command::Order { units, .. } = command {
                units.retain(|id| !ids.contains(id));
                return !units.is_empty();
            }
            true
        });
        Ok(())
    }

    pub fn command_results(&self) -> &[CommandResult] {
        &self.command_results
    }
    pub fn events(&self) -> &[GameEvent] {
        &self.state.events
    }
    pub fn messages(&self) -> &[(PlayerId, DebugMessage)] {
        &self.state.messages
    }

    pub fn step(&mut self) -> Result<(), Rejection> {
        if self.is_finished() {
            return Err(Rejection::Finished);
        }
        self.state.tick += 1;
        self.state.game_time_ms += 1_000.0 / f64::from(BASE_TICK_RATE);
        self.state.events.clear();
        self.state.messages.clear();
        self.command_results.clear();
        for slot in 0..2 {
            for command in self.buffered[slot].drain(..) {
                let result = self.state.apply(slot as PlayerId, command);
                self.state.revalidate_production();
                self.command_results.push(CommandResult {
                    player: slot as PlayerId,
                    result,
                });
            }
        }
        self.state.check_defeat();
        let released = self.state.release_ready_production();
        let legacy_production = self.state.general.production.is_none();
        if legacy_production {
            self.state.update_production(released);
        }
        self.state
            .map
            .regrow_ore(self.state.tick, &self.state.occupied);
        let weapon_hits = self.state.update_units();
        if !legacy_production {
            // Factories release units during the world update. Queues charge
            // afterward, including on ticks when a harvester earns credits.
            self.state.revalidate_production();
            self.state.update_production(released);
        }
        // Instant shots settle after the queues have charged for this tick.
        self.state.apply_weapon_hits(weapon_hits);
        self.state.revalidate_production();
        self.state.update_visibility();

        for slot in 0..2 {
            let Some(bot) = self.bots[slot].as_deref_mut() else {
                continue;
            };
            let mut context =
                BotContext::new(&self.state, slot as PlayerId, &mut self.buffered[slot]);
            for event in &self.state.events {
                bot.on_game_event(event, &mut context);
            }
            bot.on_game_tick(&mut context);
            self.state.seed = context.random;
        }
        Ok(())
    }

    fn call_bot(&mut self, slot: usize, call: impl FnOnce(&mut dyn Bot, &mut BotContext<'_>)) {
        if let Some(bot) = self.bots[slot].as_deref_mut() {
            let mut context =
                BotContext::new(&self.state, slot as PlayerId, &mut self.buffered[slot]);
            call(bot, &mut context);
            self.state.seed = context.random;
        }
    }
}

impl State {
    fn new(scenario: Scenario, options: OfflineOptions) -> Result<Self, String> {
        let Scenario {
            map,
            rules,
            general,
        } = scenario;
        let map = MapState::new(map)?;
        let tile_count = map.tiles.len();
        let count = rules.len();
        let mut names = HashMap::with_capacity(count);
        for (index, rule) in rules.iter().enumerate() {
            if rule.queue >= QUEUE_COUNT
                || rule.factory >= 6
                || rule.hp < 1
                || rule.width < 1
                || rule.height < 1
                || names.insert(rule.name.clone(), index).is_some()
            {
                return Err(format!("invalid or duplicate rule {}", rule.name));
            }
        }
        let [first, second] = options.players;
        if first.name == second.name
            || first.spawn == second.spawn
            || first.spawn >= map.spec.starts.len()
            || second.spawn >= map.spec.starts.len()
            || options.tick_limit == 0
            || options.tick_rate == 0
        {
            return Err("invalid offline match options".into());
        }
        let build_ticks = rules
            .iter()
            .map(|rule| {
                options
                    .calibration
                    .production_ticks
                    .get(&rule.name)
                    .copied()
                    .unwrap_or_else(|| {
                        (f64::from(rule.cost) * general.build_speed * (27.0 / 35.0)).round() as Tick
                    })
                    .max(1)
            })
            .collect();
        let mut state = Self {
            map,
            rules,
            general,
            names,
            build_ticks,
            unit_ids: HashMap::new(),
            ordinals: array::from_fn(|_| vec![0; count]),
            units: vec![None],
            unit_update_order: Vec::new(),
            next_update_order: 0,
            occupied: vec![None; tile_count],
            explored: array::from_fn(|_| vec![false; tile_count]),
            players: [
                Player::new(first, options.starting_credits, count),
                Player::new(second, options.starting_credits, count),
            ],
            production_recheck: [false; 2],
            tick: 0,
            game_time_ms: 0.0,
            last_defeat_check_ms: -1_000.0,
            tick_limit: options.tick_limit,
            tick_rate: options.tick_rate,
            short_game: options.short_game,
            mcv_repacks: options.mcv_repacks,
            seed: options.seed,
            bot_random_mode: options.bot_random_mode,
            engine_random: random::MersenneTwister::new(options.engine_rng_seed),
            falling_effects: Vec::new(),
            ballistic_flights: Vec::new(),
            homing_flights: Vec::new(),
            debris_smudges: std::collections::HashSet::new(),
            events: Vec::new(),
            messages: Vec::new(),
            ended: false,
        };
        for index in 0..state.map.spec.neutral_units.len() {
            let unit = &state.map.spec.neutral_units[index];
            let rule = state
                .names
                .get(&unit.name)
                .copied()
                .ok_or_else(|| format!("unknown neutral unit {}", unit.name))?;
            if state.map.index(unit.tile).is_none()
                || unit.hp <= 0
                || unit.hp > state.rules[rule].hp
                || unit
                    .offset
                    .iter()
                    .any(|offset| !(-0.5..0.5).contains(offset))
                || !unit.heading.is_finite()
            {
                return Err(format!("invalid neutral unit {unit:?}"));
            }
            let (tile, hp, [x, y], heading) = (unit.tile, unit.hp, unit.offset, unit.heading);
            let id = state.spawn(NEUTRAL_PLAYER, rule, tile);
            let unit = state.units[id as usize]
                .as_mut()
                .expect("spawned neutral unit");
            unit.hp = hp;
            unit.x += x;
            unit.y += y;
            unit.subcell = (x, y);
            unit.drive.heading = heading;
        }
        if let Some(starting) = options.initial_units {
            for unit in starting {
                let rule = state
                    .names
                    .get(&unit.key.name)
                    .copied()
                    .ok_or_else(|| format!("unknown starting unit {}", unit.key.name))?;
                if unit.key.player >= 2
                    || !state.map.walkable(unit.tile)
                    || unit.hp <= 0
                    || unit.hp > state.rules[rule].hp
                    || state.ordinals[unit.key.player as usize][rule] + 1 != unit.key.ordinal
                {
                    return Err(format!("invalid starting unit {:?}", unit.key));
                }
                let id = state.spawn(unit.key.player, rule, unit.tile);
                state.set_hit_points(id, unit.hp);
            }
        } else {
            for slot in 0..2 {
                let player = &state.players[slot];
                let base = state
                    .general
                    .base_units
                    .iter()
                    .filter_map(|name| state.names.get(name))
                    .copied()
                    .find(|&rule| state.rules[rule].owners.contains(&player.spec.country))
                    .ok_or_else(|| format!("no starting unit for {}", player.spec.country))?;
                state.spawn(
                    slot as PlayerId,
                    base,
                    state.map.spec.starts[player.spec.spawn],
                );
            }
        }
        state.update_visibility();
        Ok(state)
    }

    fn unit(&self, id: UnitId) -> Option<&Unit> {
        self.units.get(id as usize)?.as_ref()
    }

    fn unit_owned_by(&self, id: UnitId, player: PlayerId) -> Result<&Unit, Rejection> {
        let unit = self.unit(id).ok_or(Rejection::MissingUnit(id))?;
        if unit.owner == player {
            Ok(unit)
        } else {
            Err(Rejection::WrongOwner(id))
        }
    }

    fn reserve_update_order(&mut self) -> u64 {
        let order = self.next_update_order;
        self.next_update_order += 1;
        order
    }

    fn spawn(&mut self, owner: PlayerId, rule: RuleId, tile: Point) -> UnitId {
        let update_order = self.reserve_update_order();
        self.ordinals[owner as usize][rule] += 1;
        let kind = &self.rules[rule];
        let key = EntityKey {
            player: owner,
            name: kind.name.clone(),
            ordinal: self.ordinals[owner as usize][rule],
        };
        let id = self.units.len() as UnitId;
        let unit = Unit {
            key: key.clone(),
            update_order,
            rule,
            owner,
            x: f64::from(tile.x),
            y: f64::from(tile.y),
            subcell: (0.0, 0.0),
            motion_origin: [f64::from(tile.x), f64::from(tile.y), 0.0],
            hp: kind.hp,
            altitude: 0.0,
            airborne: false,
            jumpjet_motion: advanced::JumpjetMotion::default(),
            crashing: None,
            aim: 0.0,
            desired_aim: 0.0,
            hull_aim: None,
            rocket_ready_at: self.tick,
            rocket_launching_until: 0,
            rocket_flight: None,
            veteran_level: 0,
            experience: 0.0,
            deployed: false,
            repair: false,
            idle_action_cooldown: None,
            passive_target_acquired: 0,
            retaliation_pending: false,
            attack_move_pending: false,
            attack_move_interruption: AttackMoveInterruption::None,
            queued_order_released: 0,
            repair_cooldown: 0.0,
            self_heal_cooldown: kind.self_healing.then_some(0.0),
            repair_fraction: 0.0,
            order: Order::idle(kind),
            pending_movement_order: None,
            pending_move_plan: None,
            queued: VecDeque::new(),
            path: VecDeque::new(),
            destination: None,
            waypoint: None,
            tile_claim_since: self.tick,
            waypoint_claim_since: self.tick,
            waiting_for_waypoint: None,
            repath_around_units: false,
            retaining_infantry_move: false,
            move_aside: None,
            survivor_scatter: None,
            infantry_step: None,
            desired_subcell: None,
            drive: drive::GroundDrive::default(),
            next_repath: 0,
            next_waypoint: 0,
            next_fire: self.tick,
            projectile_burst: None,
            fire_windup: None,
            last_in_range_target: None,
            last_range_move_from: None,
            range_move_retry_at: None,
            pursuit_check_at: 0,
            last_drive_range_check: None,
            pursuit_retarget: None,
            suppressed_until: 0,
            last_fire: None,
            auto_target: None,
            opportunity_target: None,
            retaliate_target: None,
            pursuit_stop: PursuitStop::None,
            last_pursuit_target: None,
            pursuing_last_target: false,
            attack_move_fired: false,
            guard_anchor: None,
            returning_to_guard: false,
            passive_scan_cooldown: Tick::from(kind.harvester),
            cargo: 0,
            bails: 0,
            returning_cargo: false,
            docking: None,
            resource: None,
            next_harvest: self.tick,
            last_teleport_at: None,
            revealed_from: None,
            pending_deploy: None,
            free_unit_at: None,
            weapons_ready_at: 0,
            jump: None,
            egress: None,
            factory_departure: None,
        };
        self.units.push(Some(unit));
        self.unit_update_order.push(id);
        self.unit_ids.insert(key.clone(), id);
        self.events.push(GameEvent {
            tick: self.tick,
            unit: id,
            key,
            tile,
            kind: EventKind::Spawn,
        });
        self.change_inventory(owner, rule, self.rules[rule].hp, true);
        if self.rules[rule].object_type == BUILDING {
            self.set_occupied(rule, tile, Some(id));
        }
        id
    }

    fn remove(&mut self, id: UnitId, kind: EventKind) {
        let Some(unit) = self.units.get_mut(id as usize).and_then(Option::take) else {
            return;
        };
        self.unit_update_order.retain(|&unit| unit != id);
        let tile = unit.tile();
        if self.rules[unit.rule].object_type == BUILDING {
            if kind == EventKind::Destroy && self.rules[unit.rule].factory_deploy_ticks.is_some() {
                let inside: Vec<_> = self
                    .units
                    .iter()
                    .enumerate()
                    .filter_map(|(id_inside, unit)| {
                        let unit = unit.as_ref()?;
                        (unit
                            .factory_departure
                            .is_some_and(|departure| departure.factory == id)
                            && !self.is_airborne(unit)
                            && self
                                .map
                                .index(unit.tile())
                                .is_some_and(|index| self.occupied[index] == Some(id)))
                        .then_some(id_inside as UnitId)
                    })
                    .collect();
                for id in inside {
                    self.remove(id, EventKind::Destroy);
                }
            }
            self.set_occupied(unit.rule, tile, None);
        }
        if kind == EventKind::Destroy {
            self.remember_destroyed_ballistic_target(id, &unit);
            self.detonate_shot_down_rocket(&unit);
            self.spawn_crew(&unit);
            self.spawn_debris(&unit);
        }
        self.unit_ids.remove(&unit.key);
        self.change_inventory(unit.owner, unit.rule, unit.hp, false);
        self.events.push(GameEvent {
            tick: self.tick,
            unit: id,
            key: unit.key,
            tile,
            kind,
        });
    }

    fn set_occupied(&mut self, rule: RuleId, start: Point, id: Option<UnitId>) {
        for tile in footprint(&self.rules[rule], start) {
            if let Some(index) = self.map.index(tile) {
                self.occupied[index] = id;
            }
        }
        if id.is_none() {
            self.reconnect_infantry_foundation(rule, start, None);
        }
        let rule = &self.rules[rule];
        if id.is_none()
            || rule
                .vehicle_impassable_width
                .is_some_and(|width| width < rule.width)
        {
            self.reconnect_drive_foundation(start, rule.width, rule.height);
        }
    }

    fn reconnect_drive_foundation(&mut self, start: Point, width: i32, height: i32) {
        let tiles: Vec<_> = (0..width)
            .flat_map(|x| (0..height).map(move |y| Point::new(start.x + x, start.y + y)))
            .collect();
        self.reconnect_drive_tiles(&tiles, None, false);
        self.reconnect_drive_tiles(&tiles, None, true);
    }

    fn reconnect_drive_tiles(&mut self, tiles: &[Point], ignored: Option<UnitId>, wheeled: bool) {
        let map_width = self.map.spec.width;
        self.map.reconnect_drive_tiles(tiles, wheeled, |tile| {
            self.occupied[(tile.x + tile.y * map_width) as usize]
                .filter(|id| Some(*id) != ignored)
                .and_then(|id| self.units[id as usize].as_ref())
                .is_some_and(|building| {
                    let rule = &self.rules[building.rule];
                    tile.x - building.tile().x < rule.vehicle_impassable_width.unwrap_or(rule.width)
                })
        });
    }

    fn reconnect_infantry_foundation(
        &mut self,
        rule: RuleId,
        start: Point,
        ignored: Option<UnitId>,
    ) {
        let rule = &self.rules[rule];
        let tiles: Vec<_> = (0..rule.width)
            .flat_map(|x| (0..rule.height).map(move |y| Point::new(start.x + x, start.y + y)))
            .collect();
        self.reconnect_infantry_tiles(&tiles, ignored);
    }

    fn reconnect_infantry_tiles(&mut self, tiles: &[Point], ignored: Option<UnitId>) {
        let width = self.map.spec.width;
        let occupied = &self.occupied;
        self.map.reconnect_infantry_tiles(tiles, |point| {
            occupied[(point.x + point.y * width) as usize].is_some_and(|id| Some(id) != ignored)
        });
    }

    fn set_hit_points(&mut self, id: UnitId, hp: i32) {
        let unit = self.units[id as usize].as_mut().expect("existing unit");
        let before = std::mem::replace(&mut unit.hp, hp);
        let (owner, rule) = (unit.owner, unit.rule);
        self.refresh_power_from_health(owner, rule, before, hp);
    }

    fn refresh_power_from_health(
        &mut self,
        owner: PlayerId,
        index: RuleId,
        before: i32,
        after: i32,
    ) {
        let rule = &self.rules[index];
        if rule.power <= 0 || before == after {
            return;
        }
        let Some(player) = self.players.get_mut(owner as usize) else {
            return;
        };
        let power = &mut player.power;
        power.total += Self::power_output(rule, after) - Self::power_output(rule, before);
        power.is_low_power = power.drain > power.total;
    }

    fn power_output(rule: &ObjectRule, hp: i32) -> i32 {
        // The engine derives output from the health percentage before
        // rounding up. The intervening rounding can affect integral results.
        let health = (f64::from(hp.max(0)) / f64::from(rule.hp.max(1))) * 100.0;
        (f64::from(rule.power.max(0)) * health / 100.0).ceil() as i32
    }

    fn change_inventory(&mut self, owner: PlayerId, index: RuleId, hp: i32, added: bool) {
        let Some(player) = self.players.get_mut(owner as usize) else {
            return;
        };
        let rule = &self.rules[index];
        if added {
            player.owned[index] += 1;
            player.factories[rule.factory as usize] += 1;
        } else {
            player.owned[index] -= 1;
            player.factories[rule.factory as usize] -= 1;
            if player.owned[index] == 0 || player.factories[rule.factory as usize] == 0 {
                self.production_recheck[owner as usize] = true;
            }
        }
        let sign = if added { 1 } else { -1 };
        player.power.total += sign * Self::power_output(rule, hp);
        player.power.drain += sign * (-rule.power.min(0));
        player.power.is_low_power = player.power.drain > player.power.total;
    }

    fn hostile(&self, first: PlayerId, second: PlayerId) -> bool {
        first != second
            && !(self
                .players
                .get(first as usize)
                .is_some_and(|player| player.allied)
                && self
                    .players
                    .get(second as usize)
                    .is_some_and(|player| player.allied))
    }

    fn is_low_power(&self, player: PlayerId) -> bool {
        self.players
            .get(player as usize)
            .is_some_and(|player| player.power.is_low_power)
    }

    fn check_defeat(&mut self) {
        // Tick boundaries can fall on either side of the one-second threshold
        // when the game clock advances in fractional milliseconds.
        if self.game_time_ms - self.last_defeat_check_ms < 1_000.0 {
            return;
        }
        self.last_defeat_check_ms = self.game_time_ms;
        for slot in 0..2 {
            if self.players[slot].defeated {
                continue;
            }
            let owns = self.players[slot]
                .owned
                .iter()
                .enumerate()
                .any(|(index, &count)| {
                    let rule = &self.rules[index];
                    count > 0
                        && if self.short_game {
                            rule.object_type == BUILDING
                                || self.general.base_units.contains(&rule.name)
                        } else {
                            rule.combatant
                                || rule.object_type == BUILDING
                                || self.general.base_units.contains(&rule.name)
                        }
                });
            if !owns {
                self.clear_player_units(slot as PlayerId);
                self.players[slot].defeated = true;
            }
        }
        self.ended = self.players.iter().any(|player| player.defeated);
        self.revalidate_production();
    }

    fn clear_player_units(&mut self, player: PlayerId) {
        for id in 1..self.units.len() as UnitId {
            if self.unit(id).is_some_and(|unit| unit.owner == player) {
                self.remove(id, EventKind::Unspawn);
            }
        }
    }

    fn update_visibility(&mut self) {
        for unit in self.units.iter_mut().flatten() {
            let Some(bits) = self.explored.get_mut(unit.owner as usize) else {
                continue;
            };
            let tile = unit.tile();
            if unit.revealed_from == Some(tile) {
                continue;
            }
            unit.revealed_from = Some(tile);
            let range = self.rules[unit.rule].sight.clamp(0, 32);
            for y in -range..=range {
                for x in -range..=range {
                    if x * x + y * y <= range * range {
                        let point = Point::new(tile.x + x, tile.y + y);
                        if let Some(index) = self.map.index(point) {
                            bits[index] = true;
                        }
                    }
                }
            }
        }
    }

    fn player_data(&self, slot: usize) -> PlayerData<'_> {
        let player = &self.players[slot];
        PlayerData {
            name: &player.spec.name,
            country: &player.spec.country,
            spawn: player.spec.spawn,
            start_location: self.map.spec.starts[player.spec.spawn],
            credits: player.credits,
            power: player.power,
            defeated: player.defeated,
        }
    }

    fn apply(&mut self, player: PlayerId, command: Command) -> Result<(), Rejection> {
        if self.players[player as usize].defeated {
            return Err(Rejection::Finished);
        }
        match command {
            Command::Order {
                order,
                units,
                target,
                queued,
            } => self.apply_order(player, order, units, target, queued),
            Command::Production {
                queue,
                update,
                item,
                quantity,
            } => self.apply_production(player, queue, update, item, quantity),
            Command::Place { item, tile } => self.place_building(player, &item, tile),
            Command::Repair(id) => {
                let unit = self.unit_owned_by(id, player)?;
                let rule = &self.rules[unit.rule];
                if rule.object_type != BUILDING
                    || !rule.repairable
                    || rule.click_repairable == Some(false)
                {
                    return Err(Rejection::InvalidTarget);
                }
                if unit.hp < rule.hp {
                    let unit = self.units[id as usize].as_mut().expect("validated unit");
                    unit.repair = !unit.repair;
                }
                Ok(())
            }
            Command::Sell(id) => {
                let rule = &self.rules[self.unit_owned_by(id, player)?.rule];
                if rule.object_type != BUILDING {
                    return Err(Rejection::InvalidTarget);
                }
                self.players[player as usize].credits += rule.cost / 2;
                self.remove(id, EventKind::Unspawn);
                Ok(())
            }
            Command::Alliance { other, enabled } => {
                if other >= 2 || other == player {
                    return Err(Rejection::InvalidPlayer);
                }
                self.players[player as usize].allied = enabled;
                Ok(())
            }
            Command::Resign => {
                self.clear_player_units(player);
                Ok(())
            }
            Command::Debug(message) => {
                self.messages.push((player, message));
                Ok(())
            }
        }
    }
}

fn footprint(rule: &ObjectRule, tile: Point) -> impl Iterator<Item = Point> {
    (0..rule.height)
        .flat_map(move |y| (0..rule.width).map(move |x| Point::new(tile.x + x, tile.y + y)))
}

pub struct BotContext<'a> {
    pub game: GameApi<'a>,
    pub player: PlayerApi<'a>,
    pub actions: ActionsApi<'a>,
    random: u64,
    random_mode: BotRandomMode,
}

impl<'a> BotContext<'a> {
    fn new(state: &'a State, slot: PlayerId, commands: &'a mut Vec<Command>) -> Self {
        Self {
            game: GameApi { state },
            player: PlayerApi { state, slot },
            actions: ActionsApi { commands },
            random: state.seed,
            random_mode: state.bot_random_mode,
        }
    }

    pub fn generate_random(&mut self) -> f64 {
        if self.random_mode == BotRandomMode::TypeScript {
            let mut seed = self.random as u32;
            let value = typescript_bot_random(&mut seed);
            self.random = u64::from(seed);
            return value;
        }
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.random;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((value ^ (value >> 31)) >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }

    pub fn generate_random_int(&mut self, min: i32, max: i32) -> Option<i32> {
        (min <= max).then(|| {
            (i64::from(min)
                + (self.generate_random() * (i64::from(max) - i64::from(min) + 1) as f64) as i64)
                as i32
        })
    }
}

pub struct ActionsApi<'a> {
    commands: &'a mut Vec<Command>,
}

impl ActionsApi<'_> {
    pub fn submit(&mut self, command: Command) {
        self.commands.push(command);
    }

    pub fn order_units(
        &mut self,
        units: Vec<UnitId>,
        order: OrderType,
        target: Option<OrderTarget>,
    ) {
        self.submit(Command::Order {
            order,
            units,
            target,
            queued: false,
        });
    }

    pub fn queue_for_production(&mut self, queue: usize, item: &str, quantity: u32) {
        self.submit(Command::Production {
            queue,
            update: QueueUpdate::Add,
            item: Some(item.into()),
            quantity,
        });
    }

    pub fn unqueue_from_production(&mut self, queue: usize, item: &str, quantity: u32) {
        self.submit(Command::Production {
            queue,
            update: QueueUpdate::Cancel,
            item: Some(item.into()),
            quantity,
        });
    }

    pub fn pause_production(&mut self, queue: usize) {
        self.submit(Command::Production {
            queue,
            update: QueueUpdate::Pause,
            item: None,
            quantity: 0,
        });
    }

    pub fn resume_production(&mut self, queue: usize) {
        self.submit(Command::Production {
            queue,
            update: QueueUpdate::Resume,
            item: None,
            quantity: 0,
        });
    }

    pub fn place_building(&mut self, item: &str, tile: Point) {
        self.submit(Command::Place {
            item: item.into(),
            tile,
        });
    }
    pub fn toggle_repair_wrench(&mut self, unit: UnitId) {
        self.submit(Command::Repair(unit));
    }
    pub fn sell_object(&mut self, unit: UnitId) {
        self.submit(Command::Sell(unit));
    }
    pub fn toggle_alliance(&mut self, other: PlayerId, enabled: bool) {
        self.submit(Command::Alliance { other, enabled });
    }
    pub fn quit_game(&mut self) {
        self.submit(Command::Resign);
    }
    pub fn say_all(&mut self, text: impl Into<String>) {
        self.submit(Command::Debug(DebugMessage::Chat(text.into())));
    }
    pub fn set_global_debug_text(&mut self, text: Option<String>) {
        self.submit(Command::Debug(DebugMessage::Global(text)));
    }
    pub fn set_unit_debug_text(&mut self, unit: UnitId, text: Option<String>) {
        self.submit(Command::Debug(DebugMessage::Unit { unit, text }));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Relation {
    Own,
    Allied,
    Enemy,
    Hostile,
}

pub struct PlayerData<'a> {
    pub name: &'a str,
    pub country: &'a str,
    pub spawn: usize,
    pub start_location: Point,
    pub credits: u32,
    pub power: PowerData,
    pub defeated: bool,
}

pub struct UnitData<'a> {
    pub id: UnitId,
    pub key: &'a EntityKey,
    pub owner: PlayerId,
    pub rules: &'a ObjectRule,
    pub tile: Point,
    pub position: (f64, f64),
    pub altitude: f64,
    pub airborne: bool,
    pub is_crashing: bool,
    pub hit_points: i32,
    pub max_hit_points: i32,
    pub deployed: bool,
    pub leaving_factory: bool,
    pub weapons_ready_at: Tick,
    pub is_idle: bool,
    pub just_fired: bool,
    pub has_wrench_repair: bool,
    pub cargo: u32,
    pub harvest_bails: u32,
}

pub struct BuildingPlacementData {
    pub width: i32,
    pub height: i32,
    pub foundation_center: Point,
}

#[derive(Clone, Copy)]
pub struct GameApi<'a> {
    state: &'a State,
}

impl<'a> GameApi<'a> {
    pub fn map(&self) -> MapApi<'a> {
        MapApi {
            map: &self.state.map,
            explored: &self.state.explored,
            occupied: &self.state.occupied,
        }
    }

    pub fn rules(&self) -> RulesApi<'a> {
        RulesApi { state: self.state }
    }
    pub fn get_current_tick(&self) -> Tick {
        self.state.tick
    }
    pub fn get_base_tick_rate(&self) -> u32 {
        BASE_TICK_RATE
    }
    pub fn get_tick_rate(&self) -> u32 {
        self.state.tick_rate
    }
    pub fn get_current_time(&self) -> f64 {
        f64::from(self.state.tick) / f64::from(BASE_TICK_RATE)
    }

    pub fn get_players(&self) -> [&'a str; 2] {
        self.state
            .players
            .each_ref()
            .map(|player| player.spec.name.as_str())
    }

    pub fn get_player_data(&self, player: PlayerId) -> Option<PlayerData<'a>> {
        (player < 2).then(|| self.state.player_data(player as usize))
    }

    pub fn is_player_defeated(&self, player: PlayerId) -> Option<bool> {
        self.get_player_data(player).map(|data| data.defeated)
    }
    pub fn are_allied_players(&self, first: PlayerId, second: PlayerId) -> bool {
        first < 2 && second < 2 && !self.state.hostile(first, second)
    }
    pub fn get_general_rules(&self) -> &'a GeneralRules {
        &self.state.general
    }
    pub fn get_building_placement_data(&self, name: &str) -> Option<BuildingPlacementData> {
        self.rules()
            .get_building(name)
            .map(|rule| BuildingPlacementData {
                width: rule.width,
                height: rule.height,
                foundation_center: Point::new((rule.width - 1) / 2, (rule.height - 1) / 2),
            })
    }

    pub fn can_place_building(&self, player: PlayerId, name: &str, point: Point) -> bool {
        player < 2
            && self.state.names.get(name).is_some_and(|&rule| {
                self.state.rules[rule].object_type == BUILDING
                    && self
                        .state
                        .can_place(player, rule, point, self.state.rules[rule].yard)
            })
    }

    pub fn get_unit_data(&self, id: UnitId) -> Option<UnitData<'a>> {
        let unit = self.state.unit(id)?;
        if unit.jump.is_some() {
            return None;
        }
        let rules = &self.state.rules[unit.rule];
        Some(UnitData {
            id,
            key: &unit.key,
            owner: unit.owner,
            rules,
            tile: unit.tile(),
            position: (unit.x, unit.y),
            altitude: unit.altitude,
            airborne: self.state.is_airborne(unit),
            is_crashing: unit.crashing.is_some(),
            hit_points: unit.hp,
            max_hit_points: rules.hp,
            deployed: unit.deployed,
            leaving_factory: unit.egress.is_some() || unit.factory_departure.is_some(),
            weapons_ready_at: unit.weapons_ready_at,
            is_idle: matches!(
                unit.order.kind,
                OrderType::Stop | OrderType::Guard | OrderType::GuardArea
            ) && unit.auto_target.is_none()
                && !unit.returning_to_guard
                && unit.move_aside.is_none()
                && unit.survivor_scatter.is_none()
                && unit.egress.is_none()
                && unit.factory_departure.is_none()
                && unit.rocket_flight.is_none()
                && unit.crashing.is_none(),
            just_fired: unit.last_fire == Some(self.state.tick),
            has_wrench_repair: unit.repair,
            cargo: unit.cargo,
            harvest_bails: unit.bails,
        })
    }

    pub fn get_game_object_data(&self, id: UnitId) -> Option<UnitData<'a>> {
        self.get_unit_data(id)
    }

    pub fn resolve_key(&self, key: &EntityKey) -> Option<UnitId> {
        self.state.unit_ids.get(key).copied()
    }

    pub fn get_all_units(self) -> impl Iterator<Item = UnitData<'a>> + 'a {
        let view = self;
        (1..self.state.units.len() as UnitId).filter_map(move |id| view.get_unit_data(id))
    }

    pub fn get_neutral_units(self) -> impl Iterator<Item = UnitData<'a>> + 'a {
        self.get_all_units()
            .filter(|unit| unit.owner == NEUTRAL_PLAYER)
    }

    pub fn get_units_in_area(
        self,
        min: Point,
        max: Point,
    ) -> impl Iterator<Item = UnitData<'a>> + 'a {
        self.get_all_units().filter(move |unit| {
            (min.x..=max.x).contains(&unit.tile.x) && (min.y..=max.y).contains(&unit.tile.y)
        })
    }

    pub fn get_visible_units(
        self,
        player: PlayerId,
        relation: Relation,
    ) -> impl Iterator<Item = UnitData<'a>> + 'a {
        let view = self;
        self.get_all_units().filter(move |unit| {
            player < 2
                && match relation {
                    Relation::Own => unit.owner == player,
                    Relation::Allied => view.are_allied_players(unit.owner, player),
                    Relation::Enemy | Relation::Hostile => {
                        (relation == Relation::Hostile || unit.owner != NEUTRAL_PLAYER)
                            && !view.are_allied_players(unit.owner, player)
                            && view.map().is_visible_tile(player, unit.tile)
                    }
                }
        })
    }
}

pub struct PlayerApi<'a> {
    state: &'a State,
    slot: PlayerId,
}

impl<'a> PlayerApi<'a> {
    pub fn get_player_id(&self) -> PlayerId {
        self.slot
    }

    pub fn get_player_data(&self) -> PlayerData<'a> {
        self.state.player_data(self.slot as usize)
    }
    pub fn production(&self) -> ProductionApi<'a> {
        ProductionApi {
            state: self.state,
            slot: self.slot,
        }
    }
    pub fn can_place_building(&self, name: &str, point: Point) -> bool {
        (GameApi { state: self.state }).can_place_building(self.slot, name, point)
    }
    pub fn get_visible_units(&self, relation: Relation) -> impl Iterator<Item = UnitData<'a>> + 'a {
        (GameApi { state: self.state }).get_visible_units(self.slot, relation)
    }
}

impl<'a> GameApi<'a> {
    pub fn player(&self, slot: PlayerId) -> Option<PlayerApi<'a>> {
        (slot < 2).then_some(PlayerApi {
            state: self.state,
            slot,
        })
    }
}

pub struct QueueItemData<'a> {
    pub rules: &'a ObjectRule,
    pub quantity: u32,
    pub progress: u32,
}
pub struct QueueData<'a> {
    pub queue: usize,
    pub status: QueueStatus,
    pub items: Vec<QueueItemData<'a>>,
}

pub struct ProductionApi<'a> {
    state: &'a State,
    slot: PlayerId,
}

impl<'a> ProductionApi<'a> {
    pub fn is_available_for_production(&self, name: &str) -> bool {
        self.state
            .names
            .get(name)
            .is_some_and(|&index| self.state.available(self.slot, index))
    }
    pub fn get_queue_data(&self, queue: usize) -> Option<QueueData<'a>> {
        let lane = self.state.players[self.slot as usize].queues.get(queue)?;
        Some(QueueData {
            queue,
            status: lane.status(),
            items: lane
                .items
                .iter()
                .map(|item| QueueItemData {
                    rules: &self.state.rules[item.rule],
                    quantity: item.quantity,
                    progress: item.progress,
                })
                .collect(),
        })
    }

    pub fn get_available_objects(
        &self,
        queue: Option<usize>,
    ) -> impl Iterator<Item = &'a ObjectRule> + '_ {
        self.state
            .rules
            .iter()
            .enumerate()
            .filter_map(move |(index, rule)| {
                (queue.is_none_or(|lane| lane == rule.queue)
                    && self.state.available(self.slot, index))
                .then_some(rule)
            })
    }

    pub fn get_queue_type_for_object(&self, name: &str) -> Option<usize> {
        self.state
            .names
            .get(name)
            .map(|&index| self.state.rules[index].queue)
    }
}

#[derive(Clone, Copy)]
pub struct RulesApi<'a> {
    state: &'a State,
}

impl<'a> RulesApi<'a> {
    pub fn get_projectile(&self, name: &str) -> Option<ProjectileData<'a>> {
        self.state
            .rules
            .iter()
            .flat_map(|rule| [rule.primary.as_ref(), rule.secondary.as_ref()])
            .flatten()
            .find(|weapon| !name.is_empty() && weapon.projectile == name)
            .map(|weapon| ProjectileData {
                name: &weapon.projectile,
                is_anti_air: weapon.anti_air,
                is_anti_ground: weapon.anti_ground,
            })
    }
    pub fn get_object(&self, name: &str) -> Option<&'a ObjectRule> {
        self.state
            .names
            .get(name)
            .map(|&index| &self.state.rules[index])
    }
    pub fn get_building(&self, name: &str) -> Option<&'a ObjectRule> {
        self.get_object(name)
            .filter(|rule| rule.object_type == BUILDING)
    }
    pub fn get_weapon(&self, name: &str) -> Option<&'a WeaponRule> {
        self.state
            .rules
            .iter()
            .flat_map(|rule| [rule.primary.as_ref(), rule.secondary.as_ref()])
            .flatten()
            .find(|weapon| weapon.name == name)
    }
    pub fn general(&self) -> &'a GeneralRules {
        &self.state.general
    }
    pub fn all_object_rules(&self) -> &'a [ObjectRule] {
        &self.state.rules
    }
    pub fn prerequisite_groups(&self) -> &'a BTreeMap<String, Vec<String>> {
        &self.state.general.prerequisite_groups
    }
}

pub struct ProjectileData<'a> {
    pub name: &'a str,
    pub is_anti_air: bool,
    pub is_anti_ground: bool,
}
