//! Native port of the TypeScript default strategy for headless land matches.
use crate::{
    BUILDING, Bot, BotContext, GameApi, INFANTRY, PlayerData, PlayerId, Point, Relation, Tick,
    UnitData, VEHICLE, WeaponRule,
};

mod attacks;
mod missions;
mod personas;
mod production;

use attacks::attack_plan;
use missions::{Mission, Missions, ScoutTarget, ScoutTargets};
pub use personas::ScriptedPersona;
use production::Production;

/// Each game slot gets its own instance and mission state.
#[derive(Default)]
pub struct SupalosaBot {
    slot: PlayerId,
    interval: Tick,
    rally: Point,
    scouting: ScoutTargets,
    scout_radius: i32,
    threat: Option<Threat>,
    expansion: Option<Point>,
    last_pack: Tick,
    last_attack: Option<Tick>,
    last_scout_contention: Option<Tick>,
    last_defence: Tick,
    last_engineer: Tick,
    explored_fraction: f64,
    missions: Missions,
    production: Production,
    persona: Option<ScriptedPersona>,
}

struct Frame<'a> {
    game: GameApi<'a>,
    player: PlayerData<'a>,
    slot: PlayerId,
    tick: Tick,
    own: Vec<UnitData<'a>>,
    enemy: Vec<UnitData<'a>>,
    enemy_start: Option<Point>,
}

impl<'a> Frame<'a> {
    fn new(game: GameApi<'a>, slot: PlayerId) -> Self {
        let other = 1 - slot;
        let enemy_start = (!game.are_allied_players(slot, other))
            .then(|| {
                game.get_player_data(other)
                    .map(|player| player.start_location)
            })
            .flatten();
        Self {
            game,
            slot,
            player: game.get_player_data(slot).expect("valid bot slot"),
            tick: game.get_current_tick(),
            own: game.get_visible_units(slot, Relation::Own).collect(),
            enemy: game.get_visible_units(slot, Relation::Enemy).collect(),
            enemy_start,
        }
    }

    fn is_visible(&self, point: Point) -> bool {
        self.game.map().is_visible_tile(self.slot, point)
    }
}

#[derive(Clone, Copy, Default)]
struct Threat {
    land: f64,
    air: f64,
    friendly_land: f64,
    friendly_defence: f64,
    friendly_anti_air: f64,
}

fn weapons<'a>(unit: &UnitData<'a>) -> impl Iterator<Item = &'a WeaponRule> {
    [&unit.rules.primary, &unit.rules.secondary]
        .into_iter()
        .flatten()
}

impl Threat {
    fn read(frame: &Frame<'_>) -> Self {
        let firepower = |unit: &UnitData<'_>| {
            let ratio = f64::from(unit.hit_points) / f64::from(unit.max_hit_points.max(1));
            weapons(unit)
                .map(|w| {
                    ratio * f64::from(w.damage + 1) * (w.range + 1.0).sqrt()
                        / f64::from(w.cooldown.max(1))
                })
                .sum::<f64>()
                .min(800.0)
        };
        let mut threat = Self::default();
        for unit in &frame.enemy {
            if matches!(unit.rules.object_type, INFANTRY | VEHICLE) {
                threat.land += firepower(unit);
            }
            if unit.rules.air {
                threat.air += firepower(unit);
            }
        }
        for unit in &frame.own {
            let building = unit.rules.object_type == BUILDING;
            if weapons(unit).any(|weapon| weapon.anti_ground) {
                if building {
                    threat.friendly_defence += firepower(unit);
                } else if unit.rules.combatant {
                    threat.friendly_land += firepower(unit);
                }
            }
            if (unit.rules.combatant || building) && weapons(unit).any(|weapon| weapon.anti_air) {
                threat.friendly_anti_air += firepower(unit);
            }
        }
        threat
    }
}

impl Bot for SupalosaBot {
    fn mission_unit_ids(&self) -> std::collections::HashSet<crate::UnitId> {
        self.missions.unit_ids().collect()
    }

    fn on_game_start(&mut self, context: &mut BotContext<'_>) {
        self.slot = context.player.get_player_id();
        self.interval = context.game.get_tick_rate().div_ceil(5).max(1);
        let frame = Frame::new(context.game, self.slot);
        self.rally = frame.player.start_location;
        self.scout_radius = 16;
        if let Some(target) = frame.enemy_start.filter(|&p| !frame.is_visible(p)) {
            self.scouting.push(ScoutTarget {
                point: target,
                priority: 900.0,
                permanent: true,
            });
        }
        self.add_scout_sectors(&frame, true);
    }

    fn on_game_tick(&mut self, context: &mut BotContext<'_>) {
        let tick = context.game.get_current_tick();
        if tick % self.interval != 0 {
            return;
        }

        let frame = Frame::new(context.game, self.slot);
        self.refresh_awareness(&frame, context);
        if !frame.own.iter().any(|unit| {
            unit.rules.combatant
                || is_mcv(&frame, unit)
                || (unit.rules.object_type == BUILDING && unit.rules.factory != 0)
        }) {
            context.actions.quit_game();
            return;
        }
        if tick % 3 == 0 {
            let requests =
                self.production
                    .plan_structures(&frame, self.threat, context, self.persona);
            let unit_requests = self.missions.update(
                &frame,
                self.rally,
                &mut self.scouting,
                self.explored_fraction,
                context,
            );
            self.production.refresh(
                requests.into_iter().chain(unit_requests),
                self.persona.is_some(),
            );
            self.add_missions(&frame, context);
        }
        self.production.update(&frame, context);
    }
}

fn is_mcv(frame: &Frame<'_>, unit: &UnitData<'_>) -> bool {
    !unit.rules.deploys_into.is_empty()
        && frame
            .game
            .get_general_rules()
            .base_units
            .contains(&unit.rules.name)
}

impl SupalosaBot {
    pub fn with_persona(mut self, persona: ScriptedPersona) -> Self {
        self.persona = Some(persona);
        self
    }

    fn refresh_awareness(&mut self, frame: &Frame<'_>, context: &mut BotContext<'_>) {
        let tick = frame.tick;
        if let Some(target) = self.scouting.peek() {
            if frame.is_visible(target.point) {
                self.scouting.pop();
            }
            let radius = (tick / 120) as i32;
            if radius > self.scout_radius + 16 {
                self.scout_radius = radius;
                self.add_scout_sectors(frame, false);
            }
        }
        if tick % 30 == 0 {
            self.explored_fraction = frame.game.map().explored_fraction(frame.slot);
            if self.explored_fraction > 0.0 {
                self.threat = Some(Threat::read(frame));
            }
        }
        if let Some(enemy) = frame.enemy_start.filter(|_| tick % 90 == 0) {
            self.rally = towards(frame.player.start_location, enemy, 10, 10, 0.0, context);
        }
        if tick >= 5400 && tick % 240 == 0 {
            self.expansion = expansion_site(frame);
        }
    }

    fn add_scout_sectors(&mut self, frame: &Frame<'_>, initial: bool) {
        const SIZE: i32 = 8;
        let map = frame.game.map();
        let (width, height) = map.get_real_map_size();
        let home = frame.player.start_location;
        let center = Point::new(home.x / SIZE, home.y / SIZE);
        let radius = (self.scout_radius + SIZE - 1) / SIZE;
        let last_x = (center.x + radius).min((width - 1) / SIZE);
        let last_y = (center.y + radius).min((height - 1) / SIZE);
        for y in (center.y - radius).max(0)..=last_y {
            for x in (center.x - radius).max(0)..=last_x {
                let sector = Point::new(x, y);
                let start = Point::new(x * SIZE, y * SIZE);
                let point = Point::new(start.x + SIZE / 2, start.y + SIZE / 2);
                if map.get_tile(point).is_none() {
                    continue;
                }
                let mut ratio = 0.0;
                if !initial {
                    let (visible, count) = map
                        .get_tiles_in_rect(start, SIZE as u32, SIZE as u32)
                        .fold((0, 0), |(visible, count), tile| {
                            (visible + u32::from(frame.is_visible(tile.point)), count + 1)
                        });
                    ratio = f64::from(visible) / f64::from(count);
                }
                let priority =
                    (900.0 - (sector.distance_squared(center) as f64).sqrt()) * (1.0 - ratio);
                if ratio < 0.8 && priority > 0.0 {
                    self.scouting.push(ScoutTarget {
                        point,
                        priority,
                        permanent: false,
                    });
                }
            }
        }
    }

    fn add_missions(&mut self, frame: &Frame<'_>, context: &mut BotContext<'_>) {
        let tick = frame.tick;
        let destination = if tick < 5400 {
            Some(frame.player.start_location)
        } else {
            self.expansion
        };
        if let Some(destination) = destination {
            for mcv in frame.own.iter().filter(|unit| is_mcv(frame, unit)) {
                self.missions.add(Mission::expand(mcv.id, destination));
            }
        }
        if let Some(site) = self.expansion.filter(|_| tick >= self.last_pack + 5400) {
            let safe = self
                .threat
                .is_some_and(|threat| threat.friendly_land > threat.land);
            let refinery = |yard: &UnitData<'_>| {
                frame
                    .own
                    .iter()
                    .any(|unit| unit.rules.refinery && unit.tile.distance_squared(yard.tile) <= 196)
            };
            if safe
                && frame
                    .own
                    .iter()
                    .any(|unit| unit.rules.object_type == BUILDING && unit.rules.factory == 3)
            {
                if let Some(yard) = frame.own.iter().find(|unit| {
                    unit.rules.yard && refinery(unit) && unit.tile.distance_squared(site) >= 400
                }) {
                    self.missions.add(Mission::pack(yard.id));
                    self.last_pack = tick;
                }
            }
        }

        if self.scouting.peek().is_some()
            && self.explored_fraction <= 0.9
            && self
                .last_scout_contention
                .is_none_or(|last| tick >= last + 300)
            && !self.missions.add(Mission::scout())
        {
            self.last_scout_contention = Some(tick);
        }

        self.plan_scripted_attack(frame, context);

        if tick >= self.last_defence + 30 {
            self.last_defence = tick;
            let radius = 6.0 + f64::from(tick) * 0.0001;
            for base in frame
                .own
                .iter()
                .filter(|unit| unit.rules.yard || is_mcv(frame, unit))
            {
                if frame
                    .enemy
                    .iter()
                    .any(|unit| (unit.tile.distance_squared(base.tile) as f64) <= radius * radius)
                {
                    self.missions.add(Mission::defend(base.tile, radius));
                }
            }
        }
        if tick > self.last_engineer + 300 {
            self.last_engineer = tick;
            for target in frame
                .enemy
                .iter()
                .filter(|unit| unit.rules.capturable_income)
            {
                let failures = self.missions.capture_failures(target.id);
                if failures < 3 {
                    self.missions.add(Mission::capture(target.id, failures));
                }
            }
        }
    }
    fn plan_scripted_attack(&mut self, frame: &Frame<'_>, context: &mut BotContext<'_>) {
        let tick = frame.tick;
        let production = context.player.production();
        if let Some(persona) = self.persona {
            let plan = persona.plan();
            if self.missions.preparing_attack()
                || self
                    .last_attack
                    .is_some_and(|last| tick < last + plan.attack_cooldown)
            {
                return;
            }
            let wave = plan.waves.iter().find(|wave| {
                wave.units
                    .iter()
                    .all(|(name, _)| production.is_available_for_production(name))
            });
            if let Some(wave) = wave {
                if let Some(target) = attack_target(frame, false, context).or(frame.enemy_start) {
                    self.missions.add(Mission::attack(
                        tick,
                        target,
                        wave.into(),
                        plan.initial_decay_delay,
                        true,
                    ));
                    self.last_attack = Some(tick);
                }
            }
            return;
        }
        // As in the scripted strategy, choose a buildable composition at each poll before checking the cooldown.
        let choices: Vec<_> = attack_plan()
            .compositions
            .iter()
            .filter(|c| {
                c.units
                    .iter()
                    .all(|(name, _)| production.is_available_for_production(name))
            })
            .collect();
        let selection = context
            .generate_random_int(0, choices.len() as i32 - 1)
            .map(|index| choices[index as usize]);
        if let Some(composition) =
            selection.filter(|_| can_attack(tick, self.last_attack, &self.missions))
        {
            let can_target_spawn = can_target_spawn(tick, self.last_attack);
            if let Some(target) = attack_target(frame, can_target_spawn, context) {
                self.missions
                    .add(Mission::attack(tick, target, composition.into(), 0, false));
                self.last_attack = Some(tick);
            }
        }
    }
}

fn can_attack(tick: Tick, last_attack: Option<Tick>, missions: &Missions) -> bool {
    let cooldown = attack_plan().attack_cooldown;
    last_attack.is_none_or(|last| tick >= last + cooldown) && !missions.preparing_attack()
}

fn can_target_spawn(tick: Tick, last_attack: Option<Tick>) -> bool {
    let plan = attack_plan();
    last_attack.map_or(
        tick > plan.unexplored_base_cooldown - plan.attack_cooldown,
        |last| tick > last + plan.unexplored_base_cooldown,
    )
}

fn attack_target(frame: &Frame<'_>, blind: bool, context: &mut BotContext<'_>) -> Option<Point> {
    let harvesters = context.generate_random_int(0, 1) == Some(0);
    frame
        .enemy
        .iter()
        .min_by_key(|unit| {
            let score = if harvesters && unit.rules.harvester {
                100_000
            } else if unit.rules.object_type == BUILDING {
                i64::from(unit.max_hit_points) * 10
            } else {
                i64::from(unit.max_hit_points)
            };
            (-score, unit.id)
        })
        .map(|unit| unit.tile)
        .or_else(|| {
            let point = frame
                .enemy_start
                .filter(|&p| blind && !frame.is_visible(p))?;
            context.generate_random_int(0, 0);
            Some(point)
        })
}

fn expansion_site(frame: &Frame<'_>) -> Option<Point> {
    let map = frame.game.map();
    let start = frame.player.start_location;
    let reachability = map.get_reachability_map();
    map.get_all_tiles_resource_data()
        .iter()
        .filter(|resource| resource.ore + resource.gems > 0)
        .flat_map(|resource| {
            [(6, 0), (0, 6), (-6, 0), (0, -6)]
                .map(|(x, y)| Point::new(resource.point.x + x, resource.point.y + y))
        })
        .filter(|&point| {
            frame
                .own
                .iter()
                .filter(|unit| unit.rules.base_normal)
                .all(|unit| unit.tile.distance_squared(point) >= 400)
        })
        .filter(|&point| reachability.is_reachable(start, point))
        .filter(|&point| {
            frame
                .own
                .iter()
                .filter(|unit| unit.rules.yard || is_mcv(frame, unit))
                .any(|unit| {
                    let name = if unit.rules.yard {
                        &unit.rules.name
                    } else {
                        &unit.rules.deploys_into
                    };
                    frame.game.can_place_building(frame.slot, name, point)
                })
        })
        .min_by_key(|point| (point.distance_squared(start), point.y, point.x))
}

fn towards(
    start: Point,
    end: Point,
    min: i32,
    max: i32,
    angle: f64,
    context: &mut BotContext<'_>,
) -> Point {
    let radius = f64::from(min) + (context.generate_random() * f64::from(max - min)).round();
    let heading = f64::from(end.y - start.y).atan2(f64::from(end.x - start.x));
    let direction =
        heading - (1.0 + 2.0 * context.generate_random()) * angle * std::f64::consts::PI / 12.0;
    Point::new(
        start.x + (direction.cos() * radius).round() as i32,
        start.y + (direction.sin() * radius).round() as i32,
    )
}
