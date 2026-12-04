use super::*;

const CELL: f64 = 256.0;
pub(super) const TILE_HEIGHT: f64 = 104.51156235874893;
pub(super) const FLIGHT_SINE_SAMPLES: u32 = 1296;
const TAKEOFF_CLEARANCE: f64 = 4.0 * TILE_HEIGHT;
pub(super) const AIR_IMPACT_HEIGHT: f64 = 1.5 * TILE_HEIGHT;
const JUMPJET_ACCELERATION: f64 = 2.0;
const CURVE_STEPS: usize = 200;

#[derive(Default)]
pub(super) struct JumpjetMotion {
    heading: f64,
    speed: f64,
    pub(super) goal: Option<Point>,
    pub(super) cancel_goal: Option<Point>,
    pub(super) attack_stop: Option<Point>,
    pub(super) attack_retry: Option<(Point, Tick)>,
    next_range_check: Tick,
    last_clearance: Option<f64>,
    moved_at: Tick,
    hover_from: Option<Tick>,
}

impl JumpjetMotion {
    pub(super) fn stop(&mut self) {
        self.speed = 0.0;
        self.goal = None;
    }

    pub(super) fn redirect_attack(&mut self, tick: Tick) {
        self.goal = None;
        self.next_range_check = 0;
        self.moved_at = tick;
    }
}

#[derive(Clone, Copy)]
pub(super) struct FactoryDeparture {
    pub factory: UnitId,
    pub ready_at: Tick,
    pub ramp: Option<Point>,
    pub rally: Point,
    pub rally_replaced: bool,
    pub cancel_rally: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Crash {
    attacker: Option<UnitId>,
}

struct Arc {
    controls: [[f64; 3]; 4],
    lengths: Vec<f64>,
    travelled: f64,
}

impl Arc {
    fn new(controls: [[f64; 3]; 4]) -> Self {
        let mut lengths = Vec::with_capacity(CURVE_STEPS + 1);
        lengths.push(0.0);
        let mut previous = controls[0];
        for i in 1..=CURVE_STEPS {
            let point = bezier(&controls, i as f64 / CURVE_STEPS as f64);
            lengths
                .push(lengths[i - 1] + magnitude(std::array::from_fn(|j| point[j] - previous[j])));
            previous = point;
        }
        Self {
            controls,
            lengths,
            travelled: 0.0,
        }
    }

    fn step(&mut self, speed: f64, body_length: f64) -> ([f64; 3], bool) {
        let end = (self.lengths[CURVE_STEPS] - body_length).max(0.0);
        self.travelled = (self.travelled + speed).min(end);
        let i = self
            .lengths
            .partition_point(|&length| length <= self.travelled)
            .clamp(1, CURVE_STEPS);
        let segment = self.lengths[i] - self.lengths[i - 1];
        let fraction = if segment > 0.0 {
            (self.travelled - self.lengths[i - 1]) / segment
        } else {
            0.0
        };
        let t = (i as f64 - 1.0 + fraction) / CURVE_STEPS as f64;
        (bezier(&self.controls, t), self.travelled >= end)
    }
}

fn bezier(points: &[[f64; 3]; 4], t: f64) -> [f64; 3] {
    let m = 1.0 - t;
    let weights = [m * m * m, 3.0 * m * m * t, 3.0 * m * t * t, t * t * t];
    std::array::from_fn(|i| {
        points
            .iter()
            .zip(weights)
            .map(|(point, weight)| point[i] * weight)
            .sum()
    })
}

fn magnitude([x, y, z]: [f64; 3]) -> f64 {
    x.hypot(y).hypot(z)
}

pub(super) struct RocketFlight {
    launcher: UnitId,
    launcher_rule: RuleId,
    takeoff: Tick,
    destination: [f64; 3],
    impact: [f64; 3],
    impact_tile: Point,
    blast: BlastRule,
    velocity: [f64; 3],
    arc: Option<Arc>,
}

pub(super) struct FallingBomb {
    update_order: u64,
    owner: PlayerId,
    attacker: UnitId,
    position: [f64; 3],
    fired: Tick,
    speed: f64,
    fall: FallingBombRule,
    blast: BlastRule,
}

pub(super) enum FallingEffect {
    Bomb(FallingBomb),
    Debris(debris::Fragment),
}

impl FallingEffect {
    pub(super) fn update_order(&self) -> u64 {
        match self {
            Self::Bomb(bomb) => bomb.update_order,
            Self::Debris(fragment) => fragment.update_order,
        }
    }
}

pub(super) fn offset_muzzle([x, y, altitude]: [f64; 3], heading: f64, muzzle: Muzzle) -> [f64; 3] {
    let angle = heading.floor().to_radians();
    let sin = flight_sine(angle);
    let cos = flight_sine(angle + std::f64::consts::FRAC_PI_2);
    [
        x + (muzzle.lateral * cos - muzzle.forward * sin) / CELL,
        y + (-muzzle.lateral * sin - muzzle.forward * cos) / CELL,
        altitude + muzzle.height,
    ]
}

pub(super) fn flight_sine(radians: f64) -> f64 {
    let turns = radians / std::f64::consts::TAU;
    let table_size = f64::from(FLIGHT_SINE_SAMPLES);
    let index = ((turns - turns.floor()) * table_size).floor();
    (std::f64::consts::TAU * index / table_size).sin()
}

pub(super) fn flight_direction(heading: f64) -> (f64, f64) {
    let angle = (-(heading + 90.0)).floor().to_radians();
    let x = (flight_sine(angle + std::f64::consts::FRAC_PI_2) * 1000.0 + 0.5).floor();
    let y = (flight_sine(angle) * 1000.0 + 0.5).floor();
    let length = x.hypot(y);
    (x / length, y / length)
}

fn flight_heading(dx: f64, dy: f64) -> f64 {
    let x = dx.abs();
    let y = dy.abs();
    let mut angle = if x == 0.0 && y == 0.0 {
        0.0
    } else {
        let ratio = x.min(y) / x.max(y);
        let squared = ratio * ratio;
        ((-0.0464964749 * squared + 0.15931422) * squared - 0.327622764) * squared * ratio + ratio
    };
    if x < y {
        angle = std::f64::consts::FRAC_PI_2 - angle;
    }
    if dx < 0.0 {
        angle = std::f64::consts::PI - angle;
    }
    if dy < 0.0 {
        angle = std::f64::consts::TAU - angle;
    }
    (-angle.to_degrees().round() - 90.0).rem_euclid(360.0)
}

fn take_random_offset(pool: &mut Vec<i32>, rng: &mut random::MersenneTwister) -> Option<i32> {
    while !pool.is_empty() {
        let index = if pool.len() > 1 {
            (rng.random() * (pool.len() + 1) as f64) as usize
        } else {
            0
        };
        if index < pool.len() {
            return Some(pool.remove(index));
        }
    }
    None
}

fn angle_delta(from: f64, to: f64) -> f64 {
    (to - from + 180.0).rem_euclid(360.0) - 180.0
}

impl State {
    pub(super) fn start_factory_departure(&mut self, id: UnitId, departure: FactoryDeparture) {
        let unit = self.units[id as usize].as_mut().expect("factory unit");
        unit.drive.heading = 270.0;
        unit.aim = 270.0;
        unit.desired_aim = 270.0;
        unit.jumpjet_motion.heading = 270.0;
        if self.rules[unit.rule].object_type == INFANTRY {
            unit.subcell = INFANTRY_SUBCELLS[0];
            unit.x += unit.subcell.0;
            unit.y += unit.subcell.1;
        }
        unit.factory_departure = Some(departure);
    }

    pub(super) fn advance_factory_departure(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing unit");
        let Some(departure) = unit.factory_departure else {
            return false;
        };
        if departure.rally_replaced {
            let still_inside = self.unit(departure.factory).is_some_and(|factory| {
                unit.altitude < self.factory_roof_height(factory)
                    && self
                        .map
                        .index(unit.tile())
                        .and_then(|index| self.occupied[index])
                        == Some(departure.factory)
            });
            if !still_inside {
                self.units[id as usize]
                    .as_mut()
                    .expect("factory unit")
                    .factory_departure = None;
            }
            return false;
        }
        let destination = unit.destination;
        let turning = unit.drive.turning_to_waypoint();
        if departure.ramp.is_some()
            && destination.is_none()
            && self.tick.saturating_add(1) >= departure.ready_at
            && self.factory_ramp_occupied(id, departure)
        {
            return true;
        }
        if self.tick < departure.ready_at {
            return true;
        }
        if departure.cancel_rally {
            if turning {
                // The exit task finishes its turn before cancelling the leg
                // and looking for a tile where the vehicle can stop.
                self.units[id as usize]
                    .as_mut()
                    .expect("factory unit")
                    .drive
                    .stop_in_range = true;
                if !self.drive_unit(id, departure.rally) {
                    return true;
                }
                self.units[id as usize]
                    .as_mut()
                    .expect("factory unit")
                    .drive
                    .stop_in_range = false;
            }
            self.cancel_factory_rally(id, departure, turning);
            return true;
        }
        let target = departure.ramp.unwrap_or(departure.rally);
        if departure.ramp.is_some() && destination != Some(target) {
            let unit = self.units[id as usize].as_mut().expect("factory unit");
            unit.path = (unit.tile().x + 1..=target.x)
                .map(|x| Point::new(x, target.y))
                .collect();
            unit.destination = Some(target);
        }
        if self.move_unit(id, target) {
            if departure.ramp.is_some() && departure.rally != target {
                let path = self.map.find_drive_route(
                    target,
                    departure.rally,
                    self.driver_is_wheeled(id),
                    |point| self.drive_blocked_by_building(point),
                );
                let unit = self.units[id as usize].as_mut().expect("factory unit");
                unit.factory_departure = Some(FactoryDeparture {
                    ramp: None,
                    ..departure
                });
                unit.destination = Some(departure.rally);
                unit.path = path;
                // Use the rest of this tick's travel budget on the exit leg.
                if unit.drive.carry == 0.0 || !self.move_unit(id, departure.rally) {
                    return true;
                }
            }
            let idle_scan_delay = self.passive_scan_delay(OrderType::Guard);
            let unit = self.units[id as usize].as_mut().expect("factory unit");
            unit.factory_departure = None;
            if !unit.queued.is_empty() {
                let rule = &self.rules[unit.rule];
                if rule.primary.is_some() && rule.can_passively_attack != Some(false) {
                    // The exit leaves an idle update before the replacement order starts.
                    unit.passive_scan_cooldown = unit
                        .passive_scan_cooldown
                        .checked_sub(1)
                        .unwrap_or(idle_scan_delay);
                }
                self.finish_factory_departure(id);
            } else if self.rules[unit.rule].harvester {
                // The gather task is already waiting behind the factory exit.
                // Its route starts on the next tick with the same locomotor.
                unit.destination = None;
            } else {
                // The attack trait runs after an unqueued exit task finishes.
                return false;
            }
        }
        true
    }

    fn factory_ramp_occupied(&mut self, id: UnitId, departure: FactoryDeparture) -> bool {
        let Some(factory) = self.unit(departure.factory) else {
            return false;
        };
        let rule = &self.rules[factory.rule];
        let Some(solid_width) = rule.vehicle_impassable_width else {
            return false;
        };
        let origin = factory.tile();
        let ramp_tiles: Vec<_> = (solid_width..rule.width)
            .flat_map(|x| (0..rule.height).map(move |y| Point::new(origin.x + x, origin.y + y)))
            .filter(|&point| self.map.walkable(point))
            .collect();
        let blockers: Vec<_> = self
            .unit_update_order
            .iter()
            .copied()
            .filter(|&other_id| {
                other_id != id
                    && self.unit(other_id).is_some_and(|unit| {
                        self.rules[unit.rule].object_type != BUILDING
                            && unit.jump.is_none()
                            && !self.is_airborne(unit)
                            && ramp_tiles.iter().any(|&point| {
                                unit.tile() == point
                                    || unit.reserved_waypoint() == Some(point)
                                    || unit.drive.reserves_while_moving(point)
                            })
                    })
            })
            .collect();
        if self.tick < departure.ready_at {
            for &blocker in &blockers {
                if self.unit(blocker).is_some_and(drive::can_step_aside)
                    && let Some(tile) = self.scatter_destination(blocker, &[], &ramp_tiles, false)
                {
                    self.units[blocker as usize]
                        .as_mut()
                        .expect("ramp blocker")
                        .order(
                            Order {
                                kind: OrderType::Move,
                                target: Some(OrderTarget::Tile(tile)),
                                pursuit_at_issue: None,
                            },
                            self.tick,
                        );
                }
            }
        }
        !blockers.is_empty()
    }

    fn cancel_factory_rally(
        &mut self,
        id: UnitId,
        departure: FactoryDeparture,
        finished_turn: bool,
    ) {
        let from = self.unit(id).expect("factory unit").tile();
        let can_stop = |tile| {
            self.map.walkable(tile)
                && !self.drive_obstructed(id, tile)
                && self.map.index(tile).and_then(|index| self.occupied[index])
                    != Some(departure.factory)
        };
        let relocation = if can_stop(from) {
            None
        } else {
            (1..=5)
                .flat_map(|distance| crate::map::tile_ring(from, distance))
                .filter(|&tile| can_stop(tile))
                .find_map(|tile| {
                    let route = self.map.find_drive_route(
                        from,
                        tile,
                        self.driver_is_wheeled(id),
                        |point| self.drive_blocked_by_building(point),
                    );
                    (route.back() == Some(&tile)).then_some((tile, route))
                })
        };
        let unit = self.units[id as usize].as_mut().expect("factory unit");
        if let Some((tile, route)) = relocation {
            // The old rally is cancelled now. Start the route off the
            // factory footprint next tick with the ramp's remaining step.
            unit.drive.clear_curve_wait();
            if finished_turn
                && route.len() == 1
                && unit.queued.front().is_some_and(|order| {
                    order.kind == OrderType::AttackMove
                        && matches!(order.target, Some(OrderTarget::Tile(_)))
                })
            {
                // The waiting order can spend the relocation's unused step
                // when that final waypoint is reached.
                unit.pending_movement_order =
                    unit.queued.pop_front().map(|order| (order, self.tick));
            }
            unit.destination = Some(tile);
            unit.path = route;
            unit.factory_departure = Some(FactoryDeparture {
                rally: tile,
                cancel_rally: false,
                ..departure
            });
        } else {
            unit.factory_departure = None;
            self.finish_factory_departure(id);
        }
    }

    pub(super) fn is_airborne(&self, unit: &Unit) -> bool {
        let rule = &self.rules[unit.rule];
        if rule.jumpjet.is_some() || unit.rocket_flight.is_some() {
            unit.airborne
        } else {
            rule.air
        }
    }

    pub(super) fn fly_jumpjet(&mut self, id: UnitId, goal: Point, rules: JumpjetRule) -> bool {
        let unit = self.unit(id).expect("existing jumpjet");
        if self.tick < unit.next_repath || unit.jumpjet_motion.moved_at == self.tick {
            return false;
        }
        let x = f64::from(goal.x) + unit.subcell.0;
        let y = f64::from(goal.y) + unit.subcell.1;
        let dx = (x - unit.x) * CELL;
        let dy = (y - unit.y) * CELL;
        let distance = dx.hypot(dy);
        let step = (distance / CELL).min(1.0);
        let (forward_x, forward_y) = flight_direction(unit.jumpjet_motion.heading);
        let current = unit.tile();
        let forward = Point::new(
            (unit.x + step * forward_x).round() as i32,
            (unit.y + step * forward_y).round() as i32,
        );
        let clearance = self.jumpjet_clearance(
            &[
                current,
                Point::new(forward.x, current.y),
                Point::new(current.x, forward.y),
                forward,
            ],
            id,
        );
        let unit = self.units[id as usize].as_mut().expect("existing jumpjet");
        let motion = &mut unit.jumpjet_motion;
        motion.moved_at = self.tick;
        motion.goal = Some(goal);
        unit.airborne = true;
        let desired = flight_heading(dx, dy);
        let close = distance < rules.speed;
        let mut turn = 0.0;
        if unit.altitude >= clearance && !close {
            let delta = angle_delta(motion.heading, desired);
            if delta.abs() < rules.turn_rate {
                motion.heading = desired;
            } else {
                turn = delta.signum() * rules.turn_rate;
                motion.heading = (motion.heading + turn).rem_euclid(360.0);
            }
        }
        let (dir_x, dir_y) = flight_direction(motion.heading);
        let required = if motion
            .last_clearance
            .is_none_or(|last| clearance - last > 2.0 * TILE_HEIGHT + 1e-9)
        {
            clearance + TAKEOFF_CLEARANCE
        } else {
            clearance
        };
        let mut travel = 0.0;
        let mut reached_height = false;
        let mut reached_goal = close;
        if unit.altitude < required {
            unit.altitude = (unit.altitude + rules.climb).min(required);
            motion.speed = 0.0;
        } else {
            motion.last_clearance = Some(clearance);
            let height = clearance + rules.height;
            reached_height = (height - unit.altitude).abs() <= rules.climb;
            unit.altitude += (height - unit.altitude).clamp(-rules.climb, rules.climb);
            travel = motion.speed;
            motion.speed = (motion.speed + JUMPJET_ACCELERATION).min(rules.speed);
            if desired == motion.heading {
                reached_goal |= travel >= distance;
                travel = travel.min(distance);
            } else if travel > 0.0 || turn != 0.0 {
                let radius = travel / rules.turn_rate.to_radians();
                let distance_x = dx - turn.signum() * dir_y * radius;
                let distance_y = dy + turn.signum() * dir_x * radius;
                if turn == 0.0
                    || distance_x * distance_x + distance_y * distance_y <= radius * radius
                {
                    travel = 0.0;
                    motion.speed = 0.0;
                }
            }
        }
        if close {
            unit.x = x;
            unit.y = y;
        } else {
            unit.x += dir_x * travel / CELL;
            unit.y += dir_y * travel / CELL;
        }
        if reached_goal && reached_height {
            motion.goal = None;
            return true;
        }
        false
    }

    pub(super) fn jumpjet_stop_tile(&mut self, id: UnitId) -> Option<Point> {
        let unit = self.unit(id).expect("existing jumpjet");
        let origin = unit.tile();
        let blocked = self.blocked(origin)
            || !self.map.walkable(origin)
            || self.units.iter().enumerate().any(|(other_id, other)| {
                (other_id as UnitId) != id
                    && other.as_ref().is_some_and(|other| {
                        self.rules[other.rule].object_type != BUILDING
                            && !self.is_airborne(other)
                            && !other.drive.continuing_waypoint()
                            && other.waypoint.is_none()
                            && other.tile() == origin
                    })
            });
        if !blocked {
            return None;
        }

        let mut pool: Vec<_> = (0..9).collect();
        while let Some(slot) = take_random_offset(&mut pool, &mut self.engine_random) {
            let tile = Point::new(origin.x + slot % 3 - 1, origin.y + slot / 3 - 1);
            if tile != origin && self.map.walkable(tile) && !self.blocked(tile) {
                return Some(tile);
            }
        }
        (2..=15)
            .flat_map(|distance| crate::map::tile_ring(origin, distance))
            .find(|&tile| self.map.walkable(tile) && !self.blocked(tile))
    }

    pub(super) fn fly_bombing_run(
        &mut self,
        id: UnitId,
        target_id: UnitId,
        target: Point,
        range: f64,
        rules: JumpjetRule,
    ) {
        let unit = self.unit(id).expect("existing bomber");
        let victim = self.unit(target_id).expect("existing target");
        let victim_rule = &self.rules[victim.rule];
        let over_target = unit.tile() == target
            || (victim_rule.object_type == BUILDING
                && footprint(victim_rule, victim.tile()).any(|tile| tile == unit.tile()));
        let Some(goal) = unit
            .jumpjet_motion
            .goal
            .or_else(|| (!over_target).then_some(target))
        else {
            return;
        };
        if self.fly_jumpjet(id, goal, rules) {
            let victim = self.unit(target_id).expect("existing target");
            if self.rules[victim.rule].object_type != BUILDING
                && (victim.x, victim.y) != (f64::from(goal.x), f64::from(goal.y))
            {
                let target_position = (victim.x, victim.y);
                // A bombing run ends over the target's exact position in
                // tile range. An occupied subcell can leave no eligible tile.
                let mut pool: Vec<_> = (0..9).collect();
                while let Some(slot) = take_random_offset(&mut pool, &mut self.engine_random) {
                    let tile = Point::new(goal.x + slot % 3 - 1, goal.y + slot / 3 - 1);
                    if tile != goal
                        && (f64::from(tile.x), f64::from(tile.y)) == target_position
                        && self.map.tile(tile).is_some()
                    {
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing bomber")
                            .jumpjet_motion
                            .goal = Some(tile);
                        break;
                    }
                }
            }
        }

        let unit = self.unit(id).expect("existing bomber");
        if self.tick < unit.jumpjet_motion.next_range_check {
            return;
        }
        let victim = self.unit(target_id).expect("existing target");
        let moving_target = self.rules[victim.rule].object_type != BUILDING;
        if moving_target
            && self
                .weapon(unit, victim)
                .is_some_and(|weapon| self.in_weapon_range(unit, victim, weapon))
        {
            return;
        }
        let unit_rule = &self.rules[unit.rule];
        let victim_rule = &self.rules[victim.rule];
        let speed = (unit_rule.speed * unit_rule.bonuses(unit.veteran_level).speed
            + victim_rule.speed * victim_rule.bonuses(victim.veteran_level).speed)
            / CELL;
        let remaining = (unit.tile().distance_squared(target) as f64).sqrt() - (range + 1.0);
        let delay = (remaining / speed).ceil().clamp(0.0, 15.0) as Tick;
        let motion = &mut self.units[id as usize]
            .as_mut()
            .expect("existing bomber")
            .jumpjet_motion;
        if moving_target && goal.distance_squared(target) as f64 > range.powi(2) {
            motion.goal = Some(target);
        } else {
            motion.next_range_check = self.tick + delay + 1;
        }
    }

    pub(super) fn prepare_jumpjet_attack(&mut self, id: UnitId, rules: JumpjetRule) -> bool {
        let unit = self.units[id as usize].as_mut().expect("existing jumpjet");
        unit.jumpjet_motion
            .hover_from
            .get_or_insert(self.tick + Tick::from(!rules.hover_attack));
        !rules.hover_attack || unit.altitude >= rules.height
    }

    pub(super) fn missile_retreat_point(&self, unit: &Unit, target: &Unit, range: f64) -> Point {
        let origin = unit.tile();
        let target = target.tile();
        let dx = f64::from(origin.x - target.x);
        let dy = f64::from(origin.y - target.y);
        let length = dx.hypot(dy);
        let preferred = if length > 0.0 {
            Point::new(
                target.x + (dx / length * (range + 1.0)).round() as i32,
                target.y + (dy / length * (range + 1.0)).round() as i32,
            )
        } else {
            Point::new(target.x + range.ceil() as i32, target.y)
        };
        (0..=3)
            .flat_map(|ring| crate::map::tile_ring(preferred, ring))
            .find(|&tile| {
                self.map.walkable(tile)
                    && !self.drive_obstructed(self.unit_ids[&unit.key], tile)
                    && target.distance_squared(tile) as f64 >= range * range
            })
            .unwrap_or(origin)
    }

    pub(super) fn factory_roof_height(&self, unit: &Unit) -> f64 {
        self.ground_height(unit.tile())
            + self.rules[unit.rule].obstacle_height.max(1.0) * TILE_HEIGHT
    }

    pub(super) fn ground_height(&self, tile: Point) -> f64 {
        self.map
            .tile(tile)
            .map_or(0.0, |tile| f64::from(tile.elevation) * TILE_HEIGHT)
    }

    fn jumpjet_clearance(&self, tiles: &[Point], flying: UnitId) -> f64 {
        let mut clearance: f64 = 0.0;
        for tile in tiles.iter().copied() {
            let Some(index) = self.map.index(tile) else {
                continue;
            };
            let base = self.ground_height(tile);
            let height = self.occupied[index]
                .and_then(|id| self.unit(id))
                .map_or(0.0, |unit| self.rules[unit.rule].obstacle_height);
            clearance = clearance.max(base + height * TILE_HEIGHT);
        }
        for (id, unit) in self.units.iter().enumerate() {
            let Some(unit) = unit else { continue };
            let rule = &self.rules[unit.rule];
            if id as UnitId == flying
                || rule.object_type == BUILDING
                || rule.obstacle_height <= 0.0
                || self.is_airborne(unit)
                || unit.jump.is_some()
            {
                continue;
            }
            for tile in tiles.iter().copied() {
                if unit.tile() == tile
                    || unit.reserved_waypoint() == Some(tile)
                    || unit.drive.continuing_waypoint() && unit.path.front() == Some(&tile)
                {
                    clearance = clearance
                        .max(self.ground_height(tile) + rule.obstacle_height * TILE_HEIGHT);
                }
            }
        }
        clearance
    }

    fn hover_jumpjet(&mut self, id: UnitId, rules: JumpjetRule) {
        let unit = self.unit(id).expect("existing jumpjet");
        if unit.jumpjet_motion.moved_at == self.tick {
            return;
        }
        let tile = unit.tile();
        let base = self.ground_height(tile);
        let hover_height = self.jumpjet_clearance(&[tile], id) + rules.height;
        let unit = self.units[id as usize].as_mut().expect("existing jumpjet");
        unit.jumpjet_motion.goal = None;
        unit.jumpjet_motion.speed = 0.0;
        if rules.balloon_hover
            && (unit.airborne
                || unit
                    .jumpjet_motion
                    .hover_from
                    .is_some_and(|tick| self.tick >= tick))
        {
            unit.airborne = true;
            unit.altitude += (hover_height - unit.altitude).clamp(-rules.climb, rules.climb);
        } else if !rules.balloon_hover && unit.airborne {
            unit.altitude = (unit.altitude - rules.climb).max(base);
            unit.airborne = unit.altitude > base;
        }
    }

    pub(super) fn aim_advanced_weapon(
        &mut self,
        id: UnitId,
        target: UnitId,
        rate: f64,
        hull: bool,
        tolerance: f64,
    ) -> bool {
        let source = self.unit(id).expect("existing shooter");
        let victim = self.unit(target).expect("existing target");
        let victim_rules = &self.rules[victim.rule];
        let dx = victim.x + f64::from(victim_rules.width - 1) / 2.0 - source.x;
        let dy = victim.y + f64::from(victim_rules.height - 1) / 2.0 - source.y;
        let desired = flight_heading(dx, dy);
        let unit = self.units[id as usize].as_mut().expect("existing shooter");
        if hull {
            if let Some(goal) = unit.hull_aim {
                if !unit.drive.turn_toward(goal, rate) {
                    return false;
                }
                unit.hull_aim = None;
            }
            if (unit.drive.heading - desired).abs() >= tolerance {
                unit.hull_aim = Some(desired);
                return false;
            }
            return true;
        }
        unit.desired_aim = desired;
        (unit.aim - desired).abs() < tolerance
    }

    pub(super) fn aim_rocketeer(&mut self, id: UnitId, target: UnitId) {
        let source = self.unit(id).expect("existing rocketeer");
        let victim = self.unit(target).expect("existing target");
        let rules = &self.rules[victim.rule];
        let dx = victim.x + f64::from(rules.width - 1) / 2.0 - source.x;
        let dy = victim.y + f64::from(rules.height - 1) / 2.0 - source.y;
        let desired = flight_heading(dx, dy);
        let motion = &mut self.units[id as usize]
            .as_mut()
            .expect("existing rocketeer")
            .jumpjet_motion;
        if (motion.heading - desired).abs() >= 11.25 {
            motion.heading = desired;
        }
    }

    pub(super) fn track_moving_turret(&mut self, id: UnitId, goal: Point) {
        let unit = self.unit(id).expect("existing driver");
        if self.rules[unit.rule].turret_turn_rate.is_none()
            || self.moving_opportunity_aim(unit).is_some()
        {
            return;
        }
        let target = match unit.order.target {
            Some(OrderTarget::Unit(id)) => self.unit(id),
            _ if self.rules[unit.rule].opportunity_fire => {
                unit.auto_target.and_then(|id| self.unit(id))
            }
            _ => None,
        };
        let (x, y) = target.map_or_else(
            || {
                let point = unit.path.back().copied().unwrap_or(goal);
                (f64::from(point.x), f64::from(point.y))
            },
            |target| {
                let rule = &self.rules[target.rule];
                (
                    target.x + f64::from(rule.width - 1) / 2.0,
                    target.y + f64::from(rule.height - 1) / 2.0,
                )
            },
        );
        if (x, y) != (unit.x, unit.y) {
            let desired = flight_heading(x - unit.x, y - unit.y);
            self.units[id as usize]
                .as_mut()
                .expect("existing driver")
                .desired_aim = desired;
        }
    }

    pub(super) fn launch_rocket(
        &mut self,
        id: UnitId,
        target: UnitId,
        rules: RocketLauncherRule,
    ) -> bool {
        let Some(&aircraft) = self.names.get(&rules.aircraft) else {
            return false;
        };
        let source = self.unit(id).expect("existing launcher");
        if source.rocket_ready_at > self.tick {
            return false;
        }
        let victim = self.unit(target).expect("existing target");
        let target_rule = &self.rules[victim.rule];
        let impact_tile = Point::new(
            victim.tile().x + (target_rule.width - 1) / 2,
            victim.tile().y + (target_rule.height - 1) / 2,
        );
        let impact_height = self.ground_height(impact_tile);
        let destination = [
            f64::from(impact_tile.x),
            f64::from(impact_tile.y),
            impact_height,
        ];
        let heading = source.drive.heading;
        let muzzle_direction = flight_direction(heading);
        let impact = [
            victim.x + f64::from(target_rule.width - 1) / 2.0 + muzzle_direction.0 / CELL,
            victim.y + f64::from(target_rule.height - 1) / 2.0 + muzzle_direction.1 / CELL,
            impact_height,
        ];
        let [x, y, altitude] =
            offset_muzzle([source.x, source.y, source.altitude], heading, rules.muzzle);
        let elite = source.veteran_level >= 2;
        let launcher_rule = source.rule;
        let rocket = self.spawn(source.owner, aircraft, source.tile());
        let takeoff = self.tick + rules.launch_ticks;
        let pitch = rules.pitch.to_radians();
        let dx = destination[0] - x;
        let dy = destination[1] - y;
        let length = dx.hypot(dy).max(f64::EPSILON);
        let speed = rules.acceleration;
        let rocket = self.units[rocket as usize]
            .as_mut()
            .expect("launched rocket");
        (rocket.x, rocket.y, rocket.altitude) = (x, y, altitude);
        rocket.rocket_flight = Some(RocketFlight {
            launcher: id,
            launcher_rule,
            takeoff,
            destination,
            impact,
            impact_tile,
            blast: if elite { rules.elite } else { rules.regular },
            velocity: [
                dx / length * speed * pitch.cos(),
                dy / length * speed * pitch.cos(),
                speed * pitch.sin(),
            ],
            arc: None,
        });
        let launcher = self.units[id as usize].as_mut().expect("existing launcher");
        launcher.rocket_ready_at = takeoff + rules.reload_ticks + 1;
        launcher.rocket_launching_until = takeoff;
        true
    }

    pub(super) fn drop_bomb(&mut self, id: UnitId, weapon: &WeaponRule, fall: FallingBombRule) {
        let unit = self.unit(id).expect("existing bomber");
        let mut blast = BlastRule::from(weapon);
        blast.damage *= self.rules[unit.rule].bonuses(unit.veteran_level).damage;
        let owner = unit.owner;
        let position = offset_muzzle(
            [unit.x, unit.y, unit.altitude],
            unit.jumpjet_motion.heading,
            fall.muzzle,
        );
        let update_order = self.reserve_update_order();
        self.falling_effects.push(FallingEffect::Bomb(FallingBomb {
            update_order,
            owner,
            attacker: id,
            position,
            fired: self.tick,
            speed: 0.0,
            fall,
            blast,
        }));
    }

    pub(super) fn rotate_turret(unit: &mut Unit, rule: &ObjectRule) {
        if let Some(rate) = rule.turret_turn_rate {
            let delta = angle_delta(unit.aim, unit.desired_aim);
            unit.aim = (unit.aim + delta.clamp(-rate, rate)).rem_euclid(360.0);
        }
    }

    pub(super) fn advance_advanced_delivery(&mut self) {
        for id in 1..self.units.len() as UnitId {
            let moving_aim = self
                .unit(id)
                .and_then(|unit| self.moving_opportunity_aim(unit));
            let Some(unit) = self.units[id as usize].as_mut() else {
                continue;
            };
            if unit.passive_target_acquired != self.tick {
                Self::rotate_turret(unit, &self.rules[unit.rule]);
            }
            if let Some(aim) = moving_aim {
                // An opportunity task starts after this tick's turret update.
                // Its aim takes precedence over the route on the next tick.
                unit.desired_aim = aim;
            }
            if unit.rocket_flight.is_some() {
                self.advance_rocket(id);
            } else if unit.crashing.is_some() {
                self.advance_crash(id);
            } else if let Some(rules) = self.rules[unit.rule].jumpjet {
                self.hover_jumpjet(id, rules);
            }
        }
    }

    fn moving_opportunity_aim(&self, unit: &Unit) -> Option<f64> {
        let (target, scanned) = unit.opportunity_target?;
        if unit.order.kind != OrderType::AttackMove
            || unit.auto_target.is_some()
            || unit.attack_move_interruption == AttackMoveInterruption::DormantOpportunity
            || self.rules[unit.rule].turret_turn_rate.is_none()
            || scanned >= self.tick
        {
            return None;
        }
        let target = self.unit(target)?;
        let weapon = self.weapon(unit, target)?;
        if !self.in_weapon_range(unit, target, weapon) {
            return None;
        }
        let rule = &self.rules[target.rule];
        Some(flight_heading(
            target.x + f64::from(rule.width - 1) / 2.0 - unit.x,
            target.y + f64::from(rule.height - 1) / 2.0 - unit.y,
        ))
    }

    pub(super) fn advance_falling_effect(
        &mut self,
        effect: FallingEffect,
    ) -> Option<FallingEffect> {
        match effect {
            FallingEffect::Bomb(bomb) => self.advance_bomb(bomb).map(FallingEffect::Bomb),
            FallingEffect::Debris(fragment) => {
                self.advance_debris(fragment).map(FallingEffect::Debris)
            }
        }
    }

    fn advance_bomb(&mut self, mut bomb: FallingBomb) -> Option<FallingBomb> {
        if self.tick == bomb.fired {
            return Some(bomb);
        }
        let tile = Point::new(
            bomb.position[0].round() as i32,
            bomb.position[1].round() as i32,
        );
        let ground = self.ground_height(tile);
        bomb.speed = (bomb.speed + bomb.fall.acceleration).min(bomb.fall.speed);
        bomb.position[2] = (bomb.position[2] - bomb.speed).max(ground);
        if bomb.position[2] > ground {
            return Some(bomb);
        }
        self.detonate_blast_with_altitude(
            (bomb.owner, Some(bomb.attacker), Some(bomb.update_order)),
            bomb.position,
            None,
            false,
            &bomb.blast,
            false,
        );
        None
    }

    fn advance_rocket(&mut self, id: UnitId) {
        let rocket = self.unit(id).expect("existing rocket");
        let flight = rocket.rocket_flight.as_ref().expect("flight");
        if !rocket.airborne && self.unit(flight.launcher).is_none() {
            self.remove(id, EventKind::Destroy);
            return;
        }
        if self.tick < flight.takeoff {
            return;
        }
        let unit = self.units[id as usize].as_mut().expect("existing rocket");
        let flight = unit.rocket_flight.as_mut().expect("flight");
        let rules = self.rules[flight.launcher_rule]
            .rocket_launcher
            .as_ref()
            .expect("rocket rules");
        unit.airborne = true;
        let current = [unit.x * CELL, unit.y * CELL, unit.altitude];
        let max_speed = self.rules[unit.rule].speed;
        let old_speed = magnitude(flight.velocity);
        let speed = if self.tick == flight.takeoff {
            old_speed
        } else {
            (old_speed + rules.acceleration).min(max_speed)
        };
        if flight.arc.is_none() && unit.altitude >= flight.destination[2] + rules.cruise_height {
            let [x, y, z] = flight.destination;
            let target = [x * CELL, y * CELL, z];
            let horizontal = (target[0] - current[0]).hypot(target[1] - current[1]);
            let pitch = rules.pitch.to_radians();
            let control1 = std::array::from_fn(|i| {
                current[i]
                    + flight.velocity[i] / old_speed.max(f64::EPSILON) * horizontal
                        / (3.0 * pitch.cos())
            });
            let control2 = std::array::from_fn(|i| {
                if i == 2 {
                    control1[2]
                } else {
                    target[i] + (current[i] - target[i]) * 0.15
                }
            });
            flight.arc = Some(Arc::new([current, control1, control2, target]));
        }
        let (position, finished) = if let Some(arc) = &mut flight.arc {
            let (position, finished) = arc.step(speed, rules.body_length);
            flight.velocity = std::array::from_fn(|i| position[i] - current[i]);
            (position, finished)
        } else {
            let ratio = speed / old_speed.max(f64::EPSILON);
            flight.velocity = flight.velocity.map(|component| component * ratio);
            (
                std::array::from_fn(|i| current[i] + flight.velocity[i]),
                false,
            )
        };
        unit.x = position[0] / CELL;
        unit.y = position[1] / CELL;
        unit.altitude = position[2];
        if finished {
            let owner = unit.owner;
            let flight = unit.rocket_flight.take().expect("flight");
            self.remove(id, EventKind::Unspawn);
            self.detonate_blast(
                owner,
                Some(flight.launcher),
                flight.impact,
                Some(flight.impact_tile),
                false,
                &flight.blast,
            );
        }
    }

    pub(super) fn try_start_crash(
        &mut self,
        id: UnitId,
        attacker: Option<UnitId>,
        temporal: bool,
    ) -> bool {
        let unit = self.units[id as usize].as_mut().expect("existing aircraft");
        let rule = &self.rules[unit.rule];
        if temporal
            || unit.altitude <= 0.0
            || !rule.jumpjet.is_some_and(|rules| rules.crash_speed > 0.0)
        {
            return false;
        }
        if unit.crashing.is_none() {
            unit.hp = 0;
            unit.crashing = Some(Crash { attacker });
        }
        true
    }

    fn advance_crash(&mut self, id: UnitId) {
        let ground = self.ground_height(self.unit(id).expect("existing aircraft").tile());
        let unit = self.units[id as usize].as_mut().expect("existing aircraft");
        let rule = &self.rules[unit.rule];
        unit.altitude = (unit.altitude - rule.jumpjet.expect("jumpjet").crash_speed).max(ground);
        if unit.altitude > ground {
            return;
        }
        let crash = unit.crashing.take().expect("falling aircraft");
        let owner = unit.owner;
        let position = [unit.x, unit.y, ground];
        let weapon = rule
            .secondary
            .as_ref()
            .or(rule.primary.as_ref())
            .map(BlastRule::from);
        if let Some(attacker) = crash.attacker {
            self.destroy_in_combat(attacker, id);
        } else {
            self.remove(id, EventKind::Destroy);
        }
        if let Some(blast) = weapon {
            self.detonate_blast(owner, Some(id), position, None, false, &blast);
        }
    }

    pub(super) fn detonate_shot_down_rocket(&mut self, rocket: &Unit) {
        let Some(flight) = &rocket.rocket_flight else {
            return;
        };
        self.detonate_blast(
            rocket.owner,
            Some(flight.launcher),
            [rocket.x, rocket.y, rocket.altitude],
            None,
            rocket.airborne,
            &flight.blast,
        );
    }

    pub(super) fn detonate_blast(
        &mut self,
        owner: PlayerId,
        attacker: Option<UnitId>,
        position: [f64; 3],
        impact_tile: Option<Point>,
        air: bool,
        blast: &BlastRule,
    ) {
        self.detonate_blast_with_altitude(
            (owner, attacker, None),
            position,
            impact_tile,
            air,
            blast,
            false,
        );
    }

    pub(super) fn detonate_blast_with_altitude(
        &mut self,
        (owner, attacker, update_order): (PlayerId, Option<UnitId>, Option<u64>),
        [x, y, altitude]: [f64; 3],
        impact_tile: Option<Point>,
        air: bool,
        blast: &BlastRule,
        terrain_altitude: bool,
    ) {
        let tile = impact_tile.unwrap_or_else(|| Point::new(x.round() as i32, y.round() as i32));
        let mut hits = Vec::new();
        for (id, unit) in self.units.iter().enumerate() {
            let Some(unit) = unit else { continue };
            if self.is_airborne(unit) != air
                || unit.crashing.is_some()
                || unit.jump.is_some()
                || Some(id as UnitId) == attacker
                || (!blast.affects_allies && !self.hostile(owner, unit.owner))
            {
                continue;
            }
            let rules = &self.rules[unit.rule];
            let armor = blast.verses.get(rules.armor).copied().unwrap_or(1.0);
            // A shell can land before or after this unit's suppression
            // timer decrements in the current world update.
            let updated = update_order.is_none_or(|order| unit.update_order < order);
            let prone = if !unit.deployed
                && self.tick.saturating_add(Tick::from(updated)) < unit.suppressed_until
            {
                blast.prone_damage
            } else {
                1.0
            };
            let base =
                (blast.damage * armor * prone / rules.bonuses(unit.veteran_level).armor).trunc();
            let mut impact = |distance: f64| {
                // The warhead treats distances below one thousandth of a
                // tile as centered before applying damage falloff.
                let distance = if distance < 0.001 { 0.0 } else { distance };
                if distance > blast.splash || base == 0.0 {
                    return;
                }
                let ratio = if blast.splash > 0.0 {
                    1.0 - (1.0 - blast.splash_edge) * distance / blast.splash
                } else {
                    1.0
                };
                let damage = base * ratio;
                hits.push((
                    id as UnitId,
                    if damage.abs() < 1.0 && ratio >= 0.25 {
                        damage.signum() as i32
                    } else {
                        damage as i32
                    },
                ));
            };
            if rules.object_type == BUILDING {
                for point in footprint(rules, unit.tile()) {
                    if tile == point {
                        impact(0.0);
                    } else {
                        impact(
                            (x - f64::from(point.x))
                                .hypot(y - f64::from(point.y))
                                .hypot((altitude - self.ground_height(point)) / CELL),
                        );
                    }
                }
            } else {
                let target_altitude = if terrain_altitude {
                    self.weapon_altitude(unit)
                } else {
                    unit.altitude
                };
                let distance = (x - unit.x)
                    .hypot(y - unit.y)
                    .hypot((altitude - target_altitude) / CELL);
                if blast.splash > 0.0 {
                    impact(if rules.missile_spawn && air {
                        distance / 2.0
                    } else {
                        distance
                    });
                } else if unit.tile() == tile {
                    impact(0.0);
                }
            }
        }
        for (id, damage) in hits {
            self.apply_damage(id, attacker, damage, false, update_order);
        }

        if !air && !blast.terrain_effects.is_empty() && blast.damage > 0.0 {
            let index = ((blast.damage / 25.0) as usize).min(blast.terrain_effects.len() - 1);
            if let Some(effect) = &blast.terrain_effects[index] {
                self.apply_crater(tile, effect);
            }
        }
    }

    fn apply_crater(&mut self, tile: Point, effect: &TerrainEffect) {
        if let Some(resource) = self
            .map
            .resources
            .iter_mut()
            .find(|resource| resource.point == tile && (resource.ore > 0 || resource.gems > 0))
        {
            let lost = if effect.fixed_ore_loss {
                6
            } else {
                1 + (self.engine_random.random() * 6.0) as u32
            };
            if resource.gems > 0 {
                resource.gems = resource.gems.saturating_sub(lost);
            } else {
                resource.ore = resource.ore.saturating_sub(lost);
            }
        }
        self.place_smudge(tile, &effect.smudges, 0);
    }

    pub(super) fn shrapnel_scatter(
        &mut self,
        origin: Point,
        rule: &ShrapnelRule,
        count: usize,
    ) -> Vec<Point> {
        let radius = rule.weapon.range.floor().clamp(0.0, 32.0) as i32;
        let width = radius * 2 + 1;
        let mut pool: Vec<_> = (0..width * width).collect();
        let mut positions = Vec::with_capacity(count);
        while positions.len() < count
            && let Some(slot) = take_random_offset(&mut pool, &mut self.engine_random)
        {
            let tile = Point::new(
                origin.x - radius + slot % width,
                origin.y - radius + slot / width,
            );
            let distance = origin.distance_squared(tile) as f64;
            if tile != origin
                && self.map.tile(tile).is_some()
                && distance <= rule.weapon.range.powi(2)
                && distance >= rule.weapon.min_range.powi(2)
            {
                positions.push(tile);
            }
        }
        positions
    }

    pub(super) fn shrapnel_targets(
        &self,
        owner: PlayerId,
        primary: Option<UnitId>,
        origin: Point,
        rule: &ShrapnelRule,
    ) -> Vec<UnitId> {
        let mut candidates = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let limit = ((rule.count * 2 + 1) / 3) as usize;
        let radius = rule.weapon.range.floor().clamp(0.0, 32.0) as i32;
        let units_at = |tile: Point| {
            self.units.iter().enumerate().filter_map(move |(id, unit)| {
                let unit = unit.as_ref()?;
                let unit_rule = &self.rules[unit.rule];
                (unit_rule.object_type != BUILDING
                    && (unit.tile() == tile || unit.reserved_waypoint() == Some(tile)))
                .then_some(id as UnitId)
            })
        };
        for tile in (1..=radius).flat_map(|distance| crate::map::tile_ring(origin, distance)) {
            let distance = origin.distance_squared(tile) as f64;
            if distance < rule.weapon.min_range.powi(2) || distance > rule.weapon.range.powi(2) {
                continue;
            }
            let building = self.map.index(tile).and_then(|index| self.occupied[index]);
            for id in building.into_iter().chain(units_at(tile)) {
                let unit = self.unit(id).expect("occupied shrapnel target");
                if Some(id) != primary
                    && unit.jump.is_none()
                    && unit.crashing.is_none()
                    && self.hostile(owner, unit.owner)
                    && self.is_airborne(unit) == rule.weapon.anti_air
                    && seen.insert(id)
                {
                    candidates.push(id);
                    if candidates.len() == limit {
                        return candidates;
                    }
                }
            }
        }
        candidates
    }
}
