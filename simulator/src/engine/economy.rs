use super::*;
use crate::map::tile_ring;

const FACTORY_FOR_QUEUE: [usize; QUEUE_COUNT] = [1, 1, 2, 3, 5, 4];
const MAX_QUEUED: u32 = 30;

struct FactoryExit {
    spawn: Point,
    path: VecDeque<Point>,
    departure: Option<advanced::FactoryDeparture>,
}

impl State {
    pub(super) fn available(&self, owner: PlayerId, index: RuleId) -> bool {
        let player = &self.players[owner as usize];
        let rule = &self.rules[index];
        if player.defeated || rule.tech_level < 0 || !rule.owners.contains(&player.spec.country) {
            return false;
        }
        match rule.build_limit {
            Some(0) => return false,
            Some(limit) if limit > 0 && player.owned[index] >= limit as u32 => return false,
            Some(limit) if limit < 0 && player.built[index] >= limit.unsigned_abs() => {
                return false;
            }
            _ => {}
        }
        self.production_requirements_met(owner, index)
    }

    fn production_requirements_met(&self, owner: PlayerId, index: RuleId) -> bool {
        let player = &self.players[owner as usize];
        let rule = &self.rules[index];
        if player.factories[FACTORY_FOR_QUEUE[rule.queue]] == 0 {
            return false;
        }
        let exists = |name: &str| {
            self.names
                .get(name)
                .is_some_and(|&required| player.owned[required] > 0)
                || self
                    .general
                    .prerequisite_groups
                    .iter()
                    .find(|(group, _)| group.eq_ignore_ascii_case(name))
                    .is_some_and(|(_, group)| {
                        group.iter().any(|name| {
                            self.names
                                .get(name)
                                .is_some_and(|&required| player.owned[required] > 0)
                        })
                    })
        };
        rule.prerequisite_override.iter().any(|name| exists(name))
            || rule.prerequisites.iter().all(|name| exists(name))
    }

    pub(super) fn revalidate_production(&mut self) {
        for (slot, recheck) in std::mem::take(&mut self.production_recheck)
            .into_iter()
            .enumerate()
        {
            if !recheck {
                continue;
            }
            let mut queues = std::mem::take(&mut self.players[slot].queues);
            let mut refund = 0u32;
            for lane in &mut queues {
                lane.items.retain(|item| {
                    let keep = self.production_requirements_met(slot as PlayerId, item.rule);
                    if !keep {
                        refund = refund.saturating_add(item.spent);
                    }
                    keep
                });
                if lane.items.is_empty() {
                    lane.paused = false;
                }
            }
            let player = &mut self.players[slot];
            player.queues = queues;
            player.credits = player.credits.saturating_add(refund);
        }
    }

    pub(super) fn apply_production(
        &mut self,
        owner: PlayerId,
        queue: usize,
        update: QueueUpdate,
        item: Option<String>,
        quantity: u32,
    ) -> Result<(), Rejection> {
        if queue >= QUEUE_COUNT {
            return Err(Rejection::InvalidQueue);
        }
        let slot = owner as usize;
        if matches!(update, QueueUpdate::Pause | QueueUpdate::Resume) {
            let lane = &mut self.players[slot].queues[queue];
            if lane.items.is_empty() {
                return Err(Rejection::ItemUnavailable);
            }
            lane.paused = update == QueueUpdate::Pause;
            return Ok(());
        }
        let index = item
            .and_then(|name| self.names.get(&name).copied())
            .ok_or(Rejection::ItemUnavailable)?;
        if self.rules[index].queue != queue {
            return Err(Rejection::InvalidQueue);
        }
        if quantity == 0 || quantity > MAX_QUEUED {
            return Err(Rejection::InvalidQuantity);
        }
        if update == QueueUpdate::Cancel {
            let lane = &mut self.players[slot].queues[queue];
            let mut remaining = quantity;
            let mut refund = 0;
            let total: u32 = lane
                .items
                .iter()
                .filter(|item| item.rule == index)
                .map(|item| item.quantity)
                .sum();
            if total < remaining {
                return Err(Rejection::ItemUnavailable);
            }
            for position in (0..lane.items.len()).rev() {
                let item = &mut lane.items[position];
                if item.rule != index || remaining == 0 {
                    continue;
                }
                let cancelled = remaining.min(item.quantity);
                item.quantity -= cancelled;
                remaining -= cancelled;
                if item.quantity == 0 {
                    refund += item.spent;
                    lane.items.remove(position);
                }
            }
            if lane.items.is_empty() {
                lane.paused = false;
            }
            self.players[slot].credits = self.players[slot].credits.saturating_add(refund);
            return Ok(());
        }
        if !self.available(owner, index) {
            return Err(Rejection::ItemUnavailable);
        }
        let lane = &mut self.players[slot].queues[queue];
        if lane.items.iter().map(|item| item.quantity).sum::<u32>() + quantity > MAX_QUEUED {
            return Err(Rejection::InvalidQuantity);
        }
        let item = ProductionItem {
            rule: index,
            quantity,
            progress: 0,
            spent: 0,
            credits_leftover: 0.0,
            ready: false,
            ready_at: 0,
        };
        if update == QueueUpdate::AddNext && !lane.items.is_empty() {
            lane.items.insert(1, item);
        } else if let Some(last) = lane.items.back_mut().filter(|last| last.rule == index) {
            last.quantity += quantity;
        } else {
            lane.items.push_back(item);
        }
        Ok(())
    }

    pub(super) fn can_place(
        &self,
        owner: PlayerId,
        index: RuleId,
        tile: Point,
        ignore_adjacency: bool,
    ) -> bool {
        let rule = &self.rules[index];
        if !self.map.walkable(tile)
            || !footprint(rule, tile).all(|point| {
                self.map.walkable(point)
                    && self
                        .map
                        .index(point)
                        .is_some_and(|i| self.occupied[i].is_none())
            })
        {
            return false;
        }
        if ignore_adjacency {
            return true;
        }
        // A footprint touching the boundary of the expanded base still qualifies.
        let distance = rule.adjacent.max(0).saturating_add(1);
        (-distance..rule.height + distance).any(|dy| {
            (-distance..rule.width + distance).any(|dx| {
                self.map
                    .index(Point::new(tile.x + dx, tile.y + dy))
                    .and_then(|i| self.occupied[i])
                    .and_then(|id| self.unit(id))
                    .is_some_and(|unit| unit.owner == owner && self.rules[unit.rule].base_normal)
            })
        })
    }

    pub(super) fn place_building(
        &mut self,
        owner: PlayerId,
        name: &str,
        tile: Point,
    ) -> Result<(), Rejection> {
        let index = self
            .names
            .get(name)
            .copied()
            .ok_or(Rejection::ItemUnavailable)?;
        let rule = &self.rules[index];
        if rule.object_type != BUILDING || rule.queue > 1 {
            return Err(Rejection::ItemUnavailable);
        }
        let queue = rule.queue;
        let item = self.players[owner as usize].queues[queue]
            .items
            .front()
            .ok_or(Rejection::QueueNotReady)?;
        if item.rule != index || !item.ready {
            return Err(Rejection::QueueNotReady);
        }
        if !self.can_place(owner, index, tile, rule.yard) {
            return Err(Rejection::InvalidPlacement);
        }
        let has_free_unit = self.names.contains_key(&rule.free_unit);
        self.finish_item(owner, queue, index);
        let building = self.spawn(owner, index, tile);
        let build_up = (self.general.build_up * 60.0 * f64::from(BASE_TICK_RATE)).ceil() as Tick;
        let unit = self.units[building as usize]
            .as_mut()
            .expect("spawned building");
        unit.weapons_ready_at = self.tick.saturating_add(build_up);
        if has_free_unit {
            // The placement tick counts toward the building's build-up duration.
            unit.free_unit_at = Some(self.tick.saturating_add(build_up.saturating_sub(1)));
        }
        Ok(())
    }

    pub(super) fn release_free_unit(&mut self, building: UnitId) {
        let unit = self.units[building as usize]
            .as_mut()
            .expect("existing building");
        unit.free_unit_at = None;
        let free_rule = self.names[&self.rules[unit.rule].free_unit];
        let owner = unit.owner;
        let tile = unit.tile();
        let rule = &self.rules[unit.rule];
        let west = tile.x - 1;
        let east = tile.x + rule.width;
        let north = tile.y - 1;
        let south = tile.y + rule.height;
        let perimeter = (tile.y..south)
            .map(|y| Point::new(west, y))
            .chain((west..east).map(|x| Point::new(x, north)))
            .chain((north..south).rev().map(|y| Point::new(east, y)))
            .chain((west..=east).rev().map(|x| Point::new(x, south)));
        let elevation = self.map.tile(tile).map_or(0, |tile| tile.elevation);
        let mut fallback = None;
        let exit = perimeter
            .filter(|&point| {
                self.map
                    .tile(point)
                    .is_some_and(|tile| tile.passable && tile.elevation.abs_diff(elevation) <= 1)
                    && !self.drive_obstructed(building, point)
            })
            .find(|&point| {
                fallback.get_or_insert(point);
                !self.map.resources.iter().any(|resource| {
                    resource.point == point && (resource.ore > 0 || resource.gems > 0)
                })
            });
        if let Some(destination) = exit.or(fallback) {
            self.spawn(owner, free_rule, destination);
        } else {
            let rule = &self.rules[free_rule];
            let refund = if rule.soylent == 0 {
                rule.cost
            } else {
                rule.soylent
            };
            self.players[owner as usize].credits += refund;
        }
    }

    pub(super) fn open_near(&self, center: Point, radius: i32) -> Option<Point> {
        let mut candidate = None;
        let mut best_distance = i64::MAX;
        for y in -radius..=radius {
            for x in -radius..=radius {
                let point = Point::new(center.x + x, center.y + y);
                let distance = center.distance_squared(point);
                if distance < best_distance && self.map.walkable(point) && !self.blocked(point) {
                    best_distance = distance;
                    candidate = Some(point);
                }
            }
        }
        candidate
    }

    pub(super) fn blocked(&self, tile: Point) -> bool {
        self.map
            .index(tile)
            .is_some_and(|index| self.occupied[index].is_some())
    }

    pub(super) fn ground_vehicle_at(&self, tile: Point) -> bool {
        self.units.iter().flatten().any(|unit| {
            let rule = &self.rules[unit.rule];
            rule.object_type == VEHICLE && !self.is_airborne(unit) && unit.tile() == tile
        })
    }

    fn finish_item(&mut self, owner: PlayerId, queue: usize, index: RuleId) {
        let player = &mut self.players[owner as usize];
        player.built[index] += 1;
        let lane = &mut player.queues[queue];
        let item = lane.items.front_mut().expect("production in progress");
        item.quantity -= 1;
        if item.quantity == 0 {
            lane.items.pop_front();
        } else {
            *item = ProductionItem {
                rule: item.rule,
                quantity: item.quantity,
                progress: 0,
                spent: 0,
                credits_leftover: 0.0,
                ready: false,
                ready_at: 0,
            };
        }
        if lane.items.is_empty() {
            lane.paused = false;
        }
    }

    fn factory_exit(&mut self, owner: PlayerId, queue: usize, item: RuleId) -> Option<FactoryExit> {
        let factory = FACTORY_FOR_QUEUE[queue] as u8;
        let (factory_id, unit) = self.units.iter().enumerate().find_map(|(id, unit)| {
            let unit = unit.as_ref()?;
            (unit.owner == owner && self.rules[unit.rule].factory == factory)
                .then_some((id as UnitId, unit))
        })?;
        let factory_rule = unit.rule;
        let rule = &self.rules[factory_rule];
        let tile = unit.tile();
        let front = Point::new(tile.x + rule.width / 2, tile.y + rule.height);
        if let Some(wait) = rule.factory_deploy_ticks
            && (self.rules[item].drive.is_some() || self.rules[item].jumpjet.is_some())
        {
            let flies = self.rules[item].jumpjet.is_some();
            let spawn = Point::new(tile.x + rule.width / 2, tile.y + rule.height / 2);
            let ramp = Point::new(tile.x + rule.width - 1, spawn.y);
            let rally = Point::new(ramp.x + 1, ramp.y);
            if self.units.iter().flatten().any(|other| {
                other.factory_departure.is_some_and(|job| {
                    job.factory == factory_id
                        && other.altitude < self.factory_roof_height(unit)
                        && self
                            .map
                            .index(other.tile())
                            .is_some_and(|index| self.occupied[index] == Some(factory_id))
                })
            }) {
                return None;
            }
            let rally = if flies {
                self.open_near(rally, 5)?
            } else {
                (0..=5)
                    .flat_map(|distance| tile_ring(rally, distance))
                    .find(|&point| {
                        self.map.walkable(point)
                            && !self.blocked(point)
                            && !self.units.iter().flatten().any(|other| {
                                self.rules[other.rule].object_type != BUILDING
                                    && !self.is_airborne(other)
                                    && other.jump.is_none()
                                    && (other.tile() == point
                                        || other.reserved_waypoint() == Some(point)
                                        || other.drive.waypoint() == Some(point))
                            })
                    })
                    .unwrap_or(rally)
            };
            return Some(FactoryExit {
                spawn,
                path: VecDeque::new(),
                departure: Some(advanced::FactoryDeparture {
                    factory: factory_id,
                    ready_at: self.tick + wait + Tick::from(!flies),
                    ramp: (!flies).then_some(ramp),
                    rally,
                    rally_replaced: false,
                    cancel_rally: false,
                }),
            });
        }
        if self.rules[item].object_type == INFANTRY && self.rules[item].jumpjet.is_some() {
            let compact = rule.width <= 2 || rule.height <= 2;
            let dx = match (compact, rule.gdi_barracks && rule.width > 2) {
                (true, true) => rule.width / 2,
                (true, false) => rule.width - 1,
                (false, _) => 0,
            };
            let spawn = Point::new(tile.x + dx, tile.y + rule.height - 1);
            let rally_hint = if !compact || rule.gdi_barracks {
                Point::new(spawn.x, spawn.y + 1)
            } else {
                Point::new(
                    spawn.x + i32::from(rule.nod_barracks && rule.width <= 2),
                    spawn.y + i32::from(rule.nod_barracks && rule.height <= 2),
                )
            };
            let rally = (0..=5)
                .flat_map(|distance| tile_ring(rally_hint, distance))
                .find(|&point| self.map.tile(point).is_some() && !self.blocked(point))
                .unwrap_or(spawn);
            return self.map.tile(spawn).is_some().then_some(FactoryExit {
                spawn,
                path: VecDeque::new(),
                departure: Some(advanced::FactoryDeparture {
                    factory: factory_id,
                    ready_at: self.tick + 1,
                    ramp: None,
                    rally,
                    rally_replaced: false,
                    cancel_rally: false,
                }),
            });
        }
        if self.rules[item].object_type == INFANTRY && self.rules[item].speed >= 1.0 {
            let spawn = Point::new(front.x, front.y - 1);
            let preferred_dx = i32::from(rule.width % 2 == 0);
            let clear = |tile| self.map.walkable(tile) && !self.blocked(tile);
            let destination = [preferred_dx, 0, -1].into_iter().find_map(|dx| {
                let exit = Point::new(front.x + dx, front.y);
                // A southeast step leaves the spawn tile across its east edge first.
                (clear(exit) && (dx <= 0 || clear(Point::new(spawn.x + 1, spawn.y))))
                    .then_some(exit)
            });
            if let Some(destination) = destination.filter(|_| self.map.walkable(spawn)) {
                let mut path = VecDeque::from([destination]);
                let occupied = self.occupied_infantry_subcells(destination, None);
                if occupied[0] {
                    for rally in (1..=5).flat_map(|distance| tile_ring(destination, distance)) {
                        if self.map.walkable(rally)
                            && !self.blocked(rally)
                            && !self.ground_vehicle_at(rally)
                            && !self.occupied_infantry_subcells(rally, None)[0]
                        {
                            // Infantry can use the rest of their factory's
                            // footprint while taking an alternate exit.
                            self.reconnect_infantry_foundation(
                                factory_rule,
                                tile,
                                Some(factory_id),
                            );
                            let alternate = self.map.find_path(spawn, rally, true, |point| {
                                self.map
                                    .index(point)
                                    .and_then(|index| self.occupied[index])
                                    .is_some_and(|blocker| blocker != factory_id)
                            });
                            self.reconnect_infantry_foundation(factory_rule, tile, None);
                            if !alternate.is_empty() {
                                path = alternate;
                                break;
                            }
                        }
                    }
                }
                return Some(FactoryExit {
                    spawn,
                    path,
                    departure: None,
                });
            }
        }
        self.open_near(front, 5).map(|spawn| FactoryExit {
            spawn,
            path: VecDeque::new(),
            departure: None,
        })
    }

    pub(super) fn release_ready_production(&mut self) -> [[bool; QUEUE_COUNT]; 2] {
        let mut released = [[false; QUEUE_COUNT]; 2];
        for (slot, released) in released.iter_mut().enumerate() {
            if self.players[slot].defeated {
                continue;
            }
            for (queue, &factory) in FACTORY_FOR_QUEUE.iter().enumerate() {
                let lane = &self.players[slot].queues[queue];
                let Some(item) = lane.items.front().copied().filter(|item| item.ready) else {
                    continue;
                };
                if lane.paused
                    || self.players[slot].factories[factory] == 0
                    || item.ready_at >= self.tick
                    || self.rules[item.rule].object_type == BUILDING
                {
                    continue;
                }
                if let Some(exit) = self.factory_exit(slot as PlayerId, queue, item.rule) {
                    self.finish_item(slot as PlayerId, queue, item.rule);
                    let id = self.spawn(slot as PlayerId, item.rule, exit.spawn);
                    if let Some(departure) = exit.departure {
                        self.start_factory_departure(id, departure);
                    } else if !exit.path.is_empty() {
                        self.start_factory_egress(id, exit.path);
                    }
                    released[queue] = true;
                }
            }
        }
        released
    }

    pub(super) fn update_production(&mut self, released: [[bool; QUEUE_COUNT]; 2]) {
        for (slot, released) in released.iter().enumerate() {
            if self.players[slot].defeated {
                continue;
            }
            for (queue, &factory) in FACTORY_FOR_QUEUE.iter().enumerate() {
                let lane = &self.players[slot].queues[queue];
                let Some(item) = lane.items.front().copied().filter(|item| !item.ready) else {
                    continue;
                };
                let factory_count = self.players[slot].factories[factory];
                if factory_count == 0
                    || lane.paused
                    || (released[queue] && self.general.production.is_none())
                {
                    continue;
                }
                let rule = &self.rules[item.rule];
                let player = &mut self.players[slot];
                let duration = self.build_ticks[item.rule] * 100;
                let next = if let Some(production) = self.general.production {
                    advance_production(
                        item,
                        rule,
                        player,
                        factory_count,
                        duration,
                        self.general.build_speed,
                        production,
                    )
                } else {
                    let speed = 100u32 + 30 * (factory_count.min(4) - 1);
                    let step = if player.power.is_low_power {
                        speed / 2
                    } else {
                        speed
                    };
                    let progress = (item.progress + step).min(duration);
                    let spent =
                        (u64::from(progress) * u64::from(rule.cost) / u64::from(duration)) as u32;
                    ProductionItem {
                        progress,
                        spent,
                        ready: progress == duration,
                        ..item
                    }
                };
                let needed = next.spent - item.spent;
                if needed > player.credits {
                    continue;
                }
                player.credits -= needed;
                *player.queues[queue].items.front_mut().expect("item exists") = ProductionItem {
                    ready_at: self.tick,
                    ..next
                };
            }
        }
    }

    pub(super) fn repair(&mut self, id: UnitId) {
        let unit = self.units[id as usize].as_mut().expect("existing unit");
        let rule = &self.rules[unit.rule];
        if unit.hp >= rule.hp {
            unit.repair = false;
        }
        if unit.repair_cooldown > 0.0 {
            unit.repair_cooldown -= 1.0;
            return;
        }
        let rules = self.general.building_repair;
        unit.repair_cooldown += rules.rate_minutes * 60.0 * f64::from(BASE_TICK_RATE);
        let player = &mut self.players[unit.owner as usize];
        let cost_per_hp = rules.repaired_fraction_cost * f64::from(rule.cost) / f64::from(rule.hp);
        let step = f64::from(rules.hit_points_per_pulse);
        let heal = if cost_per_hp > 0.0 {
            let charge = player
                .credits
                .min((cost_per_hp * step).floor().max(1.0) as u32);
            if charge == 0 {
                unit.repair = false;
                return;
            }
            player.credits -= charge;
            f64::from(charge) / cost_per_hp
        } else {
            step
        };
        let healed = (heal + unit.repair_fraction).min(f64::from(rule.hp - unit.hp));
        let hp = unit.hp + healed.floor() as i32;
        unit.repair_fraction = healed.fract();
        self.set_hit_points(id, hp);
    }

    pub(super) fn advance_self_healing(&mut self, id: UnitId) {
        let unit = self.units[id as usize].as_mut().expect("existing unit");
        if unit.hp == self.rules[unit.rule].hp {
            return;
        }
        let cooldown = unit.self_heal_cooldown.as_mut().expect("self-healing unit");
        if *cooldown <= 0.0 {
            let hp = unit.hp + 1;
            *cooldown +=
                f64::from(BASE_TICK_RATE) * self.general.building_repair.rate_minutes * 60.0;
            self.set_hit_points(id, hp);
        } else {
            *cooldown -= 1.0;
        }
    }
}

fn advance_production(
    item: ProductionItem,
    rule: &ObjectRule,
    player: &Player,
    factories: u32,
    duration: u32,
    build_speed: f64,
    production: ProductionRules,
) -> ProductionItem {
    const CLOCK_STEPS: f64 = 54.0;
    let power = player.power;
    let power_speed = if power.is_low_power {
        let shortfall = 1.0 - (f64::from(power.total) / f64::from(power.drain)).min(1.0);
        (1.0 - 0.3 * production.low_power_penalty_modifier * shortfall / 0.15).clamp(
            production.min_low_power_speed,
            production.max_low_power_speed,
        )
    } else {
        1.0
    };
    let exponent = factories.saturating_sub(1) as i32;
    let extra_factories = (production.multiple_factory * 1_000_000.0)
        .floor()
        .powi(exponent)
        / 1_000_000f64.powi(exponent);
    let wall_speed = if rule.wall {
        1.0 / production.wall_build_speed_coefficient
    } else {
        1.0
    };
    let base_speed = 1.0 / (60.0 * build_speed * f64::from(BASE_TICK_RATE) / 1000.0);
    let speed = base_speed * power_speed * (1.0 / extra_factories) * wall_speed;
    let cost = f64::from(rule.cost);
    let ticks = (cost / speed * rule.build_time_multiplier.unwrap_or(1.0) / CLOCK_STEPS)
        .floor()
        .max(1.0)
        * CLOCK_STEPS;
    if rule.cost == 0 {
        let progress = (item.progress + 100).min(CLOCK_STEPS as u32 * 100);
        return ProductionItem {
            progress,
            ready: progress == CLOCK_STEPS as u32 * 100,
            ..item
        };
    }
    let charge = (cost / ticks + item.credits_leftover)
        .min(f64::from(player.credits))
        .min(f64::from(rule.cost - item.spent));
    if charge <= 0.0 {
        return item;
    }
    let spent = item.spent + charge.floor() as u32;
    ProductionItem {
        progress: (u64::from(spent) * u64::from(duration) / u64::from(rule.cost)) as u32,
        spent,
        credits_leftover: charge.fract(),
        ready: spent == rule.cost,
        ..item
    }
}
