use super::attacks::CompositionSpec;
use super::production::Request;
use super::{Frame, attack_target, is_mcv};
use crate::{BotContext, OrderTarget, OrderType, Point, Tick, UnitData, UnitId};
use std::collections::{BTreeMap, HashMap};

type UnitNeeds = Vec<(&'static str, f64)>;

#[derive(Clone, Copy)]
pub(super) struct Composition {
    pub units: &'static [(String, u32)],
    minimum: u32,
    maximum: u32,
}

impl From<&'static CompositionSpec> for Composition {
    fn from(spec: &'static CompositionSpec) -> Self {
        Self {
            units: &spec.units,
            minimum: spec.minimum_units,
            maximum: spec.maximum_units,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ScoutTarget {
    pub point: Point,
    pub priority: f64,
    pub permanent: bool,
}

/// The reference queue leaves equally ranked nodes in place during heap repairs.
#[derive(Default)]
pub(super) struct ScoutTargets(Vec<ScoutTarget>);

impl ScoutTargets {
    pub fn peek(&self) -> Option<&ScoutTarget> {
        self.0.first()
    }

    pub fn push(&mut self, target: ScoutTarget) {
        self.0.push(target);
        let mut index = self.0.len() - 1;
        while index > 0 {
            let parent = (index - 1) / 2;
            if self.0[parent].priority >= target.priority {
                break;
            }
            self.0.swap(index, parent);
            index = parent;
        }
    }

    pub fn pop(&mut self) -> Option<ScoutTarget> {
        let target = *self.peek()?;
        self.0.swap_remove(0);
        let mut index = 0;
        while 2 * index + 1 < self.0.len() {
            let left = 2 * index + 1;
            let right = left + 1;
            let child = if right < self.0.len() && self.0[right].priority > self.0[left].priority {
                right
            } else {
                left
            };
            if self.0[index].priority >= self.0[child].priority {
                break;
            }
            self.0.swap(index, child);
            index = child;
        }
        Some(target)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Attack(Tick),
    Defend(Point),
    Scout,
    Expand(UnitId),
    Pack(UnitId),
    Capture(UnitId),
    Retreat(Tick),
}

enum Intent {
    Keep,
    Finish,
    Release,
    Units(UnitNeeds),
    Specific(Vec<UnitId>, f64),
    Combatants(Point, f64),
}

#[derive(Default)]
pub(super) struct Missions {
    active: Vec<Mission>,
    capture_failures: HashMap<UnitId, u8>,
}

impl Missions {
    pub fn unit_ids(&self) -> impl Iterator<Item = UnitId> + '_ {
        self.active
            .iter()
            .flat_map(|mission| mission.units.iter().copied())
    }

    pub fn add(&mut self, mission: Mission) -> bool {
        if self.active.iter().any(|entry| entry.key == mission.key) {
            return false;
        }
        self.active.push(mission);
        true
    }

    pub fn preparing_attack(&self) -> bool {
        self.active.iter().any(|mission| matches!(&mission.kind, Kind::Attack(attack) if attack.phase == AttackPhase::Preparing))
    }

    pub fn capture_failures(&self, target: UnitId) -> u8 {
        self.capture_failures.get(&target).copied().unwrap_or(0)
    }

    pub fn update(
        &mut self,
        frame: &Frame<'_>,
        rally: Point,
        scouting: &mut ScoutTargets,
        explored_fraction: f64,
        context: &mut BotContext<'_>,
    ) -> Vec<Request> {
        let mut assignments = HashMap::new();
        let mut intents = Vec::with_capacity(self.active.len());
        let mut orders = Orders::default();
        for (index, mission) in self.active.iter_mut().enumerate() {
            mission.units.retain(|&id| {
                frame
                    .game
                    .get_unit_data(id)
                    .is_some_and(|unit| unit.owner == frame.slot)
            });
            let intent = if matches!(mission.kind, Kind::Scout(_)) && explored_fraction > 0.9 {
                Intent::Finish
            } else {
                mission.update(frame, rally, scouting, context, &mut orders)
            };
            if !matches!(intent, Intent::Finish | Intent::Release) {
                assignments.extend(mission.units.iter().map(|&id| (id, index)));
            }
            intents.push(intent);
        }

        let mut retreats = Vec::new();
        for (index, intent) in intents.iter().enumerate() {
            if matches!(intent, Intent::Release | Intent::Finish) {
                let mission = &mut self.active[index];
                let units = std::mem::take(&mut mission.units);
                if let Key::Attack(created) = mission.key {
                    if !units.is_empty() {
                        retreats.push(Mission::retreat(created, frame.tick, units, rally));
                    }
                }
                if let Key::Capture(target) = mission.key {
                    if frame
                        .game
                        .get_unit_data(target)
                        .is_some_and(|unit| unit.owner != frame.slot)
                    {
                        *self.capture_failures.entry(target).or_default() += 1;
                    }
                }
            }
        }

        let mut by_id = BTreeMap::new();
        let mut by_type = BTreeMap::new();
        for (index, intent) in intents.iter().enumerate() {
            match intent {
                Intent::Specific(ids, priority) => {
                    for &id in ids {
                        request(&mut by_id, id, index, *priority);
                    }
                }
                Intent::Units(needs) => {
                    for &(name, priority) in needs {
                        request(&mut by_type, name, index, priority);
                    }
                }
                _ => {}
            }
        }
        for (id, (mission, _)) in by_id {
            if frame.own.iter().any(|unit| unit.id == id) && !assignments.contains_key(&id) {
                self.assign(&mut assignments, id, mission);
            }
        }

        let mut free: Vec<_> = frame
            .own
            .iter()
            .filter(|unit| {
                assignments
                    .get(&unit.id)
                    .is_none_or(|&index| !self.active[index].locked())
            })
            .collect();
        free.sort_by(|first, second| {
            let priority = |unit: &UnitData<'_>| {
                assignments
                    .get(&unit.id)
                    .map_or(0.0, |&index| self.active[index].priority)
            };
            priority(first).total_cmp(&priority(second))
        });
        for unit in free {
            let name = unit.rules.name.as_str();
            let donor = assignments.get(&unit.id).copied();
            if let Some(&(mission, priority)) = by_type.get(name) {
                if donor
                    .is_none_or(|index| index != mission && self.active[index].priority <= priority)
                {
                    self.assign(&mut assignments, unit.id, mission);
                    by_type.remove(name);
                }
            } else if unit.rules.combatant {
                let eligible =
                    intents
                        .iter()
                        .enumerate()
                        .find_map(|(index, intent)| match intent {
                            Intent::Combatants(point, radius)
                                if (unit.tile.distance_squared(*point) as f64)
                                    <= radius * radius =>
                            {
                                Some(index)
                            }
                            _ => None,
                        });
                if let Some(mission) = eligible.filter(|&mission| {
                    donor.is_none_or(|index| {
                        index != mission
                            && self.active[index].priority <= self.active[mission].priority
                    })
                }) {
                    self.assign(&mut assignments, unit.id, mission);
                }
            }
        }

        orders.flush(context);
        let mut intent_iter = intents.into_iter();
        self.active
            .retain(|_| !matches!(intent_iter.next(), Some(Intent::Finish)));
        self.active.extend(retreats);
        by_type
            .into_iter()
            .map(|(name, (_, priority))| Request::unit(name, priority))
            .collect()
    }

    fn assign(&mut self, assignments: &mut HashMap<UnitId, usize>, unit: UnitId, receiver: usize) {
        if let Some(previous) = assignments.insert(unit, receiver) {
            self.active[previous].units.retain(|&id| id != unit);
        }
        self.active[receiver].units.push(unit);
    }
}

fn request<K: Ord>(
    requests: &mut BTreeMap<K, (usize, f64)>,
    key: K,
    recipient: usize,
    priority: f64,
) {
    let current = requests.entry(key).or_insert((recipient, priority));
    if priority > current.1 {
        *current = (recipient, priority);
    }
}

pub(super) struct Mission {
    key: Key,
    priority: f64,
    units: Vec<UnitId>,
    kind: Kind,
}

enum Kind {
    Attack(Attack),
    Defence {
        area: Point,
        radius: f64,
        squad: Squad,
    },
    Scout(Scout),
    Expand {
        mcv: UnitId,
        destination: Point,
        last_order: Option<Tick>,
        tried_deploy: bool,
    },
    Pack(UnitId),
    Engineer {
        target: UnitId,
        escorts: u8,
        started: bool,
        last_order: Tick,
    },
    Retreat {
        created: Tick,
        reserve: Vec<UnitId>,
        target: Point,
    },
}

impl Mission {
    fn new(key: Key, priority: f64, kind: Kind) -> Self {
        Self {
            key,
            priority,
            units: Vec::new(),
            kind,
        }
    }

    pub fn attack(
        tick: Tick,
        area: Point,
        composition: Composition,
        initial_decay_delay: Tick,
        allow_travel_time: bool,
    ) -> Self {
        Self::new(
            Key::Attack(tick),
            1.0,
            Kind::Attack(Attack {
                phase: AttackPhase::Preparing,
                area,
                squad: Squad::new(area),
                composition,
                desired: composition.maximum,
                last_decay: None,
                initial_decay_delay,
                last_seen: 0,
                retargeted: false,
                allow_travel_time,
            }),
        )
    }

    pub fn defend(area: Point, radius: f64) -> Self {
        Self::new(
            Key::Defend(area),
            10.0,
            Kind::Defence {
                area,
                radius,
                squad: Squad::new(area),
            },
        )
    }

    pub fn scout() -> Self {
        Self::new(Key::Scout, 10.0, Kind::Scout(Scout::default()))
    }

    pub fn expand(mcv: UnitId, destination: Point) -> Self {
        Self::new(
            Key::Expand(mcv),
            100.0,
            Kind::Expand {
                mcv,
                destination,
                last_order: None,
                tried_deploy: false,
            },
        )
    }

    pub fn pack(yard: UnitId) -> Self {
        Self::new(Key::Pack(yard), 10_000.0, Kind::Pack(yard))
    }

    pub fn capture(target: UnitId, escorts: u8) -> Self {
        Self::new(
            Key::Capture(target),
            100.0,
            Kind::Engineer {
                target,
                escorts,
                started: false,
                last_order: 0,
            },
        )
    }

    fn retreat(attack: Tick, created: Tick, reserve: Vec<UnitId>, target: Point) -> Self {
        Self::new(
            Key::Retreat(attack),
            100.0,
            Kind::Retreat {
                created,
                reserve,
                target,
            },
        )
    }

    fn locked(&self) -> bool {
        !matches!(&self.kind, Kind::Attack(attack) if attack.phase == AttackPhase::Preparing)
    }

    fn update(
        &mut self,
        frame: &Frame<'_>,
        rally: Point,
        scouting: &mut ScoutTargets,
        ctx: &mut BotContext<'_>,
        orders: &mut Orders,
    ) -> Intent {
        match &mut self.kind {
            Kind::Attack(attack) => {
                attack.update(&self.units, &mut self.priority, frame, rally, ctx, orders)
            }
            Kind::Defence {
                area,
                radius,
                squad,
            } => {
                squad.update(&self.units, frame, orders);
                if let Some(target) = frame
                    .enemy
                    .iter()
                    .find(|unit| (unit.tile.distance_squared(*area) as f64) <= *radius * *radius)
                {
                    squad.target = target.tile;
                    self.priority = 100.0;
                    Intent::Combatants(*area, self.priority)
                } else {
                    self.priority = 0.0;
                    Intent::Release
                }
            }
            Kind::Scout(scout) => scout.update(&self.units, frame, scouting, ctx),
            Kind::Expand {
                mcv,
                destination,
                last_order,
                tried_deploy,
            } => {
                if frame.own.iter().any(|unit| {
                    unit.rules.yard
                        && (unit.tile.x - destination.x).abs() <= 15
                        && (unit.tile.y - destination.y).abs() <= 15
                }) {
                    return Intent::Finish;
                }
                let Some(unit) = self
                    .units
                    .iter()
                    .filter_map(|&id| frame.game.get_unit_data(id))
                    .filter(|unit| is_mcv(frame, unit))
                    .max_by_key(|unit| unit.hit_points)
                else {
                    return if last_order.is_some() {
                        Intent::Finish
                    } else {
                        Intent::Specific(vec![*mcv], self.priority)
                    };
                };
                if last_order.is_some_and(|last| frame.tick <= last + 60) {
                    return Intent::Keep;
                }
                let (order, target) = if unit.tile.distance_squared(*destination) > 25 {
                    (OrderType::Move, Some(OrderTarget::Tile(*destination)))
                } else if !*tried_deploy {
                    *tried_deploy = true;
                    (OrderType::DeploySelected, None)
                } else {
                    *tried_deploy = false;
                    let map = frame.game.map();
                    let from = Point::new(unit.tile.x - 10, unit.tile.y - 10);
                    let name = &unit.rules.deploys_into;
                    let location = map
                        .get_tiles_in_rect(from, 20, 20)
                        .map(|tile| tile.point)
                        .filter(|&point| frame.game.can_place_building(frame.slot, name, point))
                        .min_by_key(|point| point.distance_squared(unit.tile));
                    match location {
                        Some(tile) => {
                            let center = frame
                                .game
                                .get_building_placement_data(name)
                                .map_or(Point::default(), |data| data.foundation_center);
                            (
                                OrderType::Move,
                                Some(OrderTarget::Tile(Point::new(
                                    tile.x + center.x,
                                    tile.y + center.y,
                                ))),
                            )
                        }
                        None => (OrderType::Scatter, None),
                    }
                };
                ctx.actions.order_units(vec![unit.id], order, target);
                *last_order = Some(frame.tick);
                Intent::Keep
            }
            Kind::Pack(id) => {
                if let Some(yard) = frame.game.get_unit_data(*id).filter(|unit| unit.rules.yard) {
                    ctx.actions.order_units(
                        vec![*id],
                        OrderType::Move,
                        Some(OrderTarget::Tile(yard.tile)),
                    );
                    Intent::Keep
                } else {
                    Intent::Finish
                }
            }
            Kind::Engineer {
                target,
                escorts,
                started,
                last_order,
            } => {
                let Some(building) = frame
                    .game
                    .get_unit_data(*target)
                    .filter(|unit| unit.owner != frame.slot)
                else {
                    return Intent::Finish;
                };
                let Some(engineer) = self
                    .units
                    .iter()
                    .filter_map(|&id| frame.game.get_unit_data(id))
                    .find(|unit| unit.rules.capturer)
                else {
                    if *started {
                        return Intent::Finish;
                    }
                    let allied = ctx
                        .player
                        .production()
                        .is_available_for_production("ENGINEER");
                    let (engineer, dog, tank) = if allied {
                        ("ENGINEER", "ADOG", "MTNK")
                    } else {
                        ("SENGINEER", "DOG", "HTNK")
                    };
                    let mut needs = vec![(engineer, 100.0)];
                    for (name, count) in [
                        (dog, escorts.saturating_sub(1)),
                        (tank, escorts.saturating_sub(2)),
                    ] {
                        if self
                            .units
                            .iter()
                            .filter_map(|&id| frame.game.get_unit_data(id))
                            .filter(|unit| unit.rules.name == name)
                            .count()
                            < count as usize
                        {
                            needs.push((name, 100.0));
                        }
                    }
                    return Intent::Units(needs);
                };
                *started = true;
                if frame.tick > *last_order + 30 {
                    let map = frame.game.map();
                    let from = Point::new(building.tile.x - 1, building.tile.y - 1);
                    if !map
                        .get_tiles_in_rect(
                            from,
                            (building.rules.width + 2) as u32,
                            (building.rules.height + 2) as u32,
                        )
                        .any(|tile| {
                            map.get_reachability_map()
                                .is_reachable(engineer.tile, tile.point)
                        })
                    {
                        return Intent::Finish;
                    }
                    ctx.actions.order_units(
                        vec![engineer.id],
                        OrderType::Capture,
                        Some(OrderTarget::Unit(*target)),
                    );
                    let escorts: Vec<_> = self
                        .units
                        .iter()
                        .copied()
                        .filter(|&id| id != engineer.id)
                        .collect();
                    if !escorts.is_empty() {
                        ctx.actions.order_units(
                            escorts,
                            OrderType::Guard,
                            Some(OrderTarget::Unit(engineer.id)),
                        );
                    }
                    *last_order = frame.tick;
                }
                Intent::Keep
            }
            Kind::Retreat {
                created,
                reserve,
                target,
            } => {
                if !self.units.is_empty() {
                    ctx.actions.order_units(
                        self.units.clone(),
                        OrderType::AttackMove,
                        Some(OrderTarget::Tile(*target)),
                    );
                    Intent::Finish
                } else if frame.tick > *created + 240 {
                    Intent::Finish
                } else {
                    Intent::Specific(reserve.clone(), 1000.0)
                }
            }
        }
    }
}

#[derive(Default)]
struct Scout {
    target: Option<ScoutTarget>,
    attempts: u8,
    last_progress: Tick,
    last_command: Tick,
    best_distance: i64,
    had_unit: bool,
}

impl Scout {
    fn update(
        &mut self,
        ids: &[UnitId],
        frame: &Frame<'_>,
        targets: &mut ScoutTargets,
        ctx: &mut BotContext<'_>,
    ) -> Intent {
        const SCOUT_TYPES: &[&str] = &["ADOG", "DOG", "E1", "E2", "FV", "HTK"];
        let units: Vec<_> = ids
            .iter()
            .filter_map(|&id| frame.game.get_unit_data(id))
            .filter(|unit| SCOUT_TYPES.contains(&unit.rules.name.as_str()))
            .collect();
        if units.is_empty() {
            if self.target.is_some() && self.had_unit {
                self.attempts += 1;
            }
            self.had_unit = false;
            return Intent::Units(SCOUT_TYPES.iter().map(|&name| (name, 10.0)).collect());
        }
        let Some(target) = self.target else {
            let Some(target) = targets.pop() else {
                return Intent::Finish;
            };
            self.target = Some(target);
            self.attempts = 0;
            self.last_progress = frame.tick;
            self.best_distance = i64::MAX;
            return Intent::Keep;
        };
        self.had_unit = true;
        if !target.permanent && (self.attempts > 5 || frame.tick > self.last_progress + 600) {
            self.target = None;
            return Intent::Keep;
        }
        if frame.tick > self.last_command + 30 {
            self.last_command = frame.tick;
            for unit in &units {
                ctx.actions.order_units(
                    vec![unit.id],
                    OrderType::AttackMove,
                    Some(OrderTarget::Tile(target.point)),
                );
            }
            let distance = units
                .iter()
                .map(|unit| unit.tile.distance_squared(target.point))
                .min()
                .unwrap_or(i64::MAX);
            if distance < self.best_distance {
                self.best_distance = distance;
                self.last_progress = frame.tick;
            }
        }
        if frame.is_visible(target.point) {
            self.target = None;
        }
        Intent::Keep
    }
}

#[derive(PartialEq)]
enum AttackPhase {
    Preparing,
    Attacking,
    Retreating,
}

struct Attack {
    phase: AttackPhase,
    area: Point,
    squad: Squad,
    composition: Composition,
    desired: u32,
    last_decay: Option<Tick>,
    initial_decay_delay: Tick,
    last_seen: Tick,
    retargeted: bool,
    allow_travel_time: bool,
}

impl Attack {
    fn update(
        &mut self,
        ids: &[UnitId],
        priority: &mut f64,
        frame: &Frame<'_>,
        rally: Point,
        ctx: &mut BotContext<'_>,
        orders: &mut Orders,
    ) -> Intent {
        match self.phase {
            AttackPhase::Preparing => {
                if self.last_decay.is_some_and(|last| frame.tick > last + 240) {
                    self.desired = self.desired.saturating_sub(1);
                    self.last_decay = Some(frame.tick);
                }
                self.last_decay
                    .get_or_insert(frame.tick + self.initial_decay_delay);
                if self.desired < self.composition.minimum {
                    return Intent::Finish;
                }
                let total: u32 = self
                    .composition
                    .units
                    .iter()
                    .map(|(_, weight)| weight)
                    .sum();
                let mut missing = Vec::new();
                for (name, weight) in self.composition.units {
                    let name = name.as_str();
                    let have = ids
                        .iter()
                        .filter_map(|&id| frame.game.get_unit_data(id))
                        .filter(|unit| unit.rules.name == name)
                        .count();
                    let want = (weight * self.desired + total / 2) / total;
                    if (want as usize) > have {
                        missing.push((name, want as usize - have));
                    }
                }
                if missing.is_empty() {
                    *priority = 1.0;
                    self.phase = AttackPhase::Attacking;
                    if self.allow_travel_time {
                        self.last_seen = frame.tick;
                    }
                    Intent::Keep
                } else {
                    *priority = (*priority * 1.01).min(50.0);
                    let missing_total: usize = missing.iter().map(|(_, count)| count).sum();
                    Intent::Units(
                        missing
                            .into_iter()
                            .map(|(name, count)| {
                                (name, *priority * count as f64 / missing_total as f64)
                            })
                            .collect(),
                    )
                }
            }
            AttackPhase::Attacking => {
                if ids.is_empty() {
                    self.phase = AttackPhase::Retreating;
                    return Intent::Keep;
                }
                self.squad.update(ids, frame, orders);
                if frame
                    .enemy
                    .iter()
                    .any(|unit| unit.tile.distance_squared(self.area) <= 100)
                {
                    self.last_seen = frame.tick;
                    self.retargeted = false;
                } else if frame.tick > self.last_seen + 900 {
                    return Intent::Finish;
                } else if !self.retargeted && frame.tick > self.last_seen + 450 {
                    if let Some(point) = attack_target(frame, false, ctx) {
                        self.squad.target = point;
                        self.retargeted = true;
                    }
                }
                Intent::Keep
            }
            AttackPhase::Retreating => {
                for id in ids {
                    if let Some(unit) = frame.game.get_unit_data(*id) {
                        orders.push(*id, Order::move_to(&unit, rally));
                    }
                }
                Intent::Finish
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Order {
    kind: OrderType,
    target: Option<OrderTarget>,
    deploying: bool,
}

impl Order {
    fn toggle(deploying: bool) -> Self {
        Self {
            kind: OrderType::DeploySelected,
            target: None,
            deploying,
        }
    }

    fn move_to(unit: &UnitData<'_>, point: Point) -> Self {
        if unit.rules.name == "E1" && unit.deployed {
            Self::toggle(false)
        } else {
            Self {
                kind: OrderType::AttackMove,
                target: Some(OrderTarget::Tile(point)),
                deploying: false,
            }
        }
    }

    fn attack(unit: &UnitData<'_>, target: &UnitData<'_>) -> Self {
        if unit.rules.name == "E1" {
            let range = unit
                .rules
                .secondary
                .as_ref()
                .map_or(5.0, |weapon| weapon.range);
            let in_range = (unit.tile.distance_squared(target.tile) as f64) <= range * range;
            if !unit.deployed && (in_range || unit.just_fired) {
                return Self::toggle(true);
            }
            if unit.deployed && !in_range {
                return Self::toggle(false);
            }
        }
        Self {
            kind: OrderType::Attack,
            target: Some(OrderTarget::Unit(target.id)),
            deploying: false,
        }
    }
}

#[derive(Default)]
struct Orders(Vec<(Order, Vec<UnitId>)>);

impl Orders {
    fn push(&mut self, unit: UnitId, order: Order) {
        if let Some((_, units)) = self.0.iter_mut().find(|(previous, _)| *previous == order) {
            units.push(unit);
        } else {
            self.0.push((order, vec![unit]));
        }
    }

    fn flush(self, context: &mut BotContext<'_>) {
        for (order, units) in self.0 {
            context.actions.order_units(units, order.kind, order.target);
        }
    }
}

struct Squad {
    target: Point,
    gathering: bool,
    last_command: Option<Tick>,
    last_orders: HashMap<UnitId, Order>,
}

impl Squad {
    fn new(target: Point) -> Self {
        Self {
            target,
            gathering: true,
            last_command: None,
            last_orders: HashMap::new(),
        }
    }

    fn update(&mut self, ids: &[UnitId], frame: &Frame<'_>, orders: &mut Orders) {
        if ids.is_empty()
            || self
                .last_command
                .is_some_and(|last| frame.tick <= last + 10)
        {
            return;
        }
        self.last_command = Some(frame.tick);
        let units: Vec<_> = ids
            .iter()
            .filter_map(|&id| frame.game.get_unit_data(id))
            .filter(|unit| unit.rules.combatant)
            .collect();
        if units.is_empty() {
            return;
        }
        let count = units.len() as f64;
        let center = Point::new(
            (units.iter().map(|unit| f64::from(unit.tile.x)).sum::<f64>() / count).round() as i32,
            (units.iter().map(|unit| f64::from(unit.tile.y)).sum::<f64>() / count).round() as i32,
        );
        let ground = units.iter().filter(|unit| !unit.airborne).count() as f64;
        let radius = ground.sqrt() * 10.0 + if self.gathering { 5.0 } else { 15.0 };
        let scattered = frame.game.map().get_tile(center).is_some()
            && units
                .iter()
                .any(|unit| (unit.tile.distance_squared(center) as f64) > radius * radius);
        if self.gathering {
            if scattered {
                for unit in &units {
                    self.submit(unit.id, Order::move_to(unit, center), orders);
                }
            } else {
                self.gathering = false;
            }
            return;
        }
        if scattered {
            self.gathering = true;
            return;
        }
        let range = |unit: &UnitData<'_>| {
            unit.rules
                .primary
                .as_ref()
                .or(unit.rules.secondary.as_ref())
                .map_or(5.0, |weapon| weapon.range)
        };
        let leader = units
            .iter()
            .min_by(|a, b| range(a).total_cmp(&range(b)))
            .expect("nonempty squad");
        for unit in &units {
            let nearby = frame.enemy.iter().filter(|enemy| {
                !enemy.is_crashing && leader.tile.distance_squared(enemy.tile) <= 225
            });
            let target = nearby
                .filter(|enemy| {
                    unit.rules.primary.as_ref().is_some_and(|weapon| {
                        if enemy.airborne {
                            weapon.anti_air
                        } else {
                            weapon.anti_ground
                        }
                    })
                })
                .min_by_key(|enemy| unit.tile.distance_squared(enemy.tile));
            let action = target.map_or_else(
                || Order::move_to(unit, self.target),
                |target| Order::attack(unit, target),
            );
            self.submit(unit.id, action, orders);
        }
    }

    fn submit(&mut self, unit: UnitId, order: Order, orders: &mut Orders) {
        if self.last_orders.insert(unit, order) != Some(order) {
            orders.push(unit, order);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Point, ScoutTarget, ScoutTargets};

    #[test]
    fn equally_ranked_scout_targets_keep_the_reference_heap_order() {
        let mut queue = ScoutTargets::default();
        for (x, priority) in [10.0, 9.0, 9.0, 9.0, 8.0].into_iter().enumerate() {
            queue.push(ScoutTarget {
                point: Point::new(x as i32, 0),
                priority,
                permanent: false,
            });
        }

        let order: Vec<_> =
            std::iter::from_fn(|| queue.pop().map(|target| target.point.x)).collect();
        assert_eq!(order, [0, 1, 3, 2, 4]);
    }
}
