use super::{advanced::*, *};

const CELL: f64 = 256.0;
const ARCING_SPEED: f64 = 0.75 * CELL * 0.5;
const WALL_LAND: u8 = 8;

pub(super) struct BallisticFlight {
    pub(super) update_order: u64,
    owner: PlayerId,
    attacker: UnitId,
    target: UnitId,
    rules: BallisticRule,
    range: f64,
    blast: BlastRule,
    origin: [f64; 3],
    position: [f64; 3],
    aim: [f64; 3],
    last_target: [f64; 3],
    destroyed_target: Option<BallisticTarget>,
    locked: bool,
    overshoot: f64,
    speed: f64,
}

#[derive(Clone, Copy)]
struct BallisticTarget {
    position: [f64; 3],
    velocity: [f64; 3],
    airborne: bool,
    vehicle: bool,
}

fn displacement([x, y, z]: [f64; 3], [from_x, from_y, from_z]: [f64; 3]) -> [f64; 3] {
    [(x - from_x) * CELL, (y - from_y) * CELL, z - from_z]
}

fn length([x, y, z]: [f64; 3]) -> f64 {
    x.hypot(y).hypot(z)
}

fn tile([x, y, _]: [f64; 3]) -> Point {
    Point::new(x.round() as i32, y.round() as i32)
}

impl State {
    pub(super) fn projectile_unit_collision(&self, point: Point, owner: PlayerId) -> Option<&Unit> {
        // The latest occupation can be an infantry waypoint. Such a
        // reservation masks earlier occupants until the unit enters the tile.
        self.units
            .iter()
            .flatten()
            .filter(|unit| unit.jump.is_none())
            .filter_map(|unit| {
                if unit.tile() == point {
                    Some((unit.tile_claim_since, unit))
                } else if unit.reserved_waypoint() == Some(point) {
                    Some((unit.waypoint_claim_since, unit))
                } else {
                    None
                }
            })
            .max_by_key(|&(since, _)| since)
            .map(|(_, unit)| unit)
            .filter(|unit| {
                unit.tile() == point && self.hostile(unit.owner, owner) && !self.is_airborne(unit)
            })
    }

    pub(super) fn launch_ballistic(
        &mut self,
        attacker: UnitId,
        target: UnitId,
        weapon: &WeaponRule,
        rules: BallisticRule,
        shot: u32,
    ) {
        let unit = self.unit(attacker).expect("existing attacker");
        let source = &self.rules[unit.rule];
        let victim = self.unit(target).expect("existing target");
        let victim_position = self.projectile_position(victim);
        let heading = if source.turret_turn_rate.is_some() {
            unit.aim
        } else {
            unit.drive.heading
        };
        let mut muzzle = rules.muzzle;
        if shot & 1 == 1 {
            muzzle.lateral = -muzzle.lateral;
        }
        let mut origin = offset_muzzle(self.projectile_position(unit), heading, muzzle);
        let hull = unit.drive.heading.floor().to_radians();
        origin[0] -= rules.turret_offset * hull.sin() / CELL;
        origin[1] -= rules.turret_offset * hull.cos() / CELL;
        let mut blast = BlastRule::from(weapon);
        blast.damage *= source.bonuses(unit.veteran_level).damage;
        let owner = unit.owner;
        let update_order = self.reserve_update_order();
        self.ballistic_flights.push(BallisticFlight {
            update_order,
            owner,
            attacker,
            target,
            rules,
            range: weapon.range,
            blast,
            origin,
            position: origin,
            aim: victim_position,
            last_target: victim_position,
            destroyed_target: None,
            locked: true,
            overshoot: 0.0,
            speed: 0.0,
        });
    }

    pub(super) fn remember_destroyed_ballistic_target(&mut self, id: UnitId, victim: &Unit) {
        if self
            .ballistic_flights
            .iter()
            .any(|shell| shell.target == id && shell.speed == 0.0)
        {
            let target = self.ballistic_target(victim);
            for shell in &mut self.ballistic_flights {
                if shell.target == id && shell.speed == 0.0 {
                    shell.destroyed_target = Some(target);
                }
            }
        }
    }

    fn ballistic_target(&self, victim: &Unit) -> BallisticTarget {
        let rule = &self.rules[victim.rule];
        let airborne = self.is_airborne(victim);
        let velocity = if rule.object_type == INFANTRY && !airborne {
            // Foot movement retains its full step while settling at an
            // intermediate waypoint.
            victim
                .infantry_step
                .filter(|step| {
                    step.tick == self.tick
                        || (step.tick + 1 == self.tick
                            && victim.waiting_for_waypoint.is_none()
                            && (!victim.path.is_empty()
                                || victim
                                    .egress
                                    .as_ref()
                                    .is_some_and(|egress| !egress.path.is_empty())))
                })
                .map_or([0.0; 3], |step| {
                    [step.velocity[0] * CELL, step.velocity[1] * CELL, 0.0]
                })
        } else if rule.object_type == BUILDING
            || rule.drive.is_some() && !victim.drive.travelling_to_waypoint()
        {
            [0.0; 3]
        } else {
            displacement([victim.x, victim.y, victim.altitude], victim.motion_origin)
        };
        BallisticTarget {
            position: self.projectile_position(victim),
            velocity,
            airborne,
            vehicle: rule.object_type == VEHICLE,
        }
    }

    fn aim_ballistic(&mut self, shell: &mut BallisticFlight) {
        let victim = self
            .unit(shell.target)
            .map(|unit| self.ballistic_target(unit))
            .or_else(|| shell.destroyed_target.take());
        let target = victim.map_or(shell.last_target, |victim| victim.position);
        let [dx, dy, dz] = displacement(target, shell.origin);
        let distance = dx.hypot(dy);
        let tiles = (distance / CELL).floor();
        let range_factor = if tiles > 8.0 { 1.0 + tiles / 16.0 } else { 1.0 };
        shell.speed = ARCING_SPEED * (1.0 + shell.rules.gravity / 6.0) / 2.0 * range_factor;
        shell.locked = length(displacement(target, shell.last_target)) <= CELL;
        let mut moving_overshoot = None;
        if shell.locked {
            shell.aim = target;
            shell.last_target = target;
            if let Some(victim) = victim {
                let velocity = victim.velocity;
                let target_speed = length(velocity);
                if target_speed > 0.0 && shell.speed >= 3.0 * target_speed {
                    let a = shell.speed.powi(2) - target_speed.powi(2);
                    let b = dx * velocity[0] + dy * velocity[1] + dz * velocity[2];
                    let ticks =
                        ((b + (b * b + a * length([dx, dy, dz]).powi(2)).sqrt()) / a).ceil();
                    let mut lead = [
                        target[0] + velocity[0] * ticks / CELL,
                        target[1] + velocity[1] * ticks / CELL,
                        target[2] + velocity[2] * ticks,
                    ];
                    let point = tile(lead);
                    if self.map.tile(point).is_some() {
                        if !victim.airborne {
                            lead[2] = self.map.elevation_at(point, lead[0], lead[1]) * TILE_HEIGHT;
                        }
                        shell.aim = lead;
                    }
                }
                if target_speed > 0.0 && victim.vehicle && shell.rules.scatter.is_none() {
                    let cosine = (dx * velocity[0] + dy * velocity[1]).abs()
                        / (distance * velocity[0].hypot(velocity[1]));
                    let angle_factor = cosine.clamp(0.0, 1.0).acos() / std::f64::consts::FRAC_PI_2;
                    moving_overshoot = Some(angle_factor * distance / (5.0 * CELL));
                }
            }
        }
        if let Some(scatter) = shell.rules.flak_scatter.or(shell.rules.scatter) {
            let random = self.engine_random.random();
            let radius = if shell.rules.flak_scatter.is_some() && shell.range > 0.0 {
                let distance_to_aim = length(displacement(shell.aim, shell.origin));
                scatter * random * (distance_to_aim / (shell.range * CELL))
            } else {
                scatter * (0.5 + random / 2.0)
            };
            let angle = (self.engine_random.random() * 361.0).floor().to_radians();
            let mut scattered = shell.aim;
            scattered[0] += radius * angle.cos();
            scattered[1] += radius * angle.sin();
            if self.map.tile(tile(scattered)).is_some() {
                shell.aim = scattered;
            }
        }
        if shell.locked && shell.rules.scatter.is_some() && self.engine_random.random() <= 0.5 {
            shell.overshoot = 2.0;
        }
        if let Some(chance) = moving_overshoot
            && self.engine_random.random() <= chance
        {
            shell.overshoot = 2.0 * (distance / (5.0 * CELL)).min(1.0);
        }
        if shell.rules.scatter.is_some() || shell.rules.flak_scatter.is_some() {
            shell.locked = false;
        }
    }

    pub(super) fn advance_ballistic(
        &mut self,
        mut shell: BallisticFlight,
    ) -> Option<BallisticFlight> {
        let new_shell = shell.speed == 0.0;
        if new_shell {
            // A newly spawned shell aims after the world update, when the
            // target's movement for the firing tick is known.
            self.aim_ballistic(&mut shell);
            if length(displacement(shell.aim, shell.origin)) >= ARCING_SPEED {
                return Some(shell);
            }
        }
        let Some(ground_collision) = self.move_ballistic(&mut shell) else {
            return Some(shell);
        };
        let point = tile(shell.position);
        let surface = self
            .map
            .elevation_at(point, shell.position[0], shell.position[1])
            * TILE_HEIGHT;
        let air = !ground_collision && shell.position[2] - surface > AIR_IMPACT_HEIGHT;
        self.detonate_blast_with_altitude(
            (
                shell.owner,
                Some(shell.attacker),
                (!new_shell).then_some(shell.update_order),
            ),
            shell.position,
            None,
            air,
            &shell.blast,
            true,
        );
        None
    }

    fn move_ballistic(&mut self, shell: &mut BallisticFlight) -> Option<bool> {
        if shell.locked
            && let Some(target) = self.unit(shell.target)
        {
            let coords = self.projectile_position(target);
            shell.locked = length(displacement(coords, shell.last_target)) < CELL;
            if shell.locked {
                shell.last_target = coords;
            }
        }
        let [dx, dy, _] = displacement(shell.aim, shell.position);
        let remaining = dx.hypot(dy);
        let step = remaining.min(shell.speed);
        let before = tile(shell.position);
        if remaining > 0.0 {
            shell.position[0] += dx / remaining * step / CELL;
            shell.position[1] += dy / remaining * step / CELL;
        }
        let [x, y, dz] = displacement(shell.aim, shell.origin);
        let distance = x.hypot(y);
        if distance > 0.0 {
            let [x, y, _] = displacement(shell.position, shell.origin);
            let ratio = x.hypot(y) / distance;
            let flight_time = distance / shell.speed;
            shell.position[2] = shell.origin[2]
                + dz * ratio
                + shell.rules.gravity / 2.0 * flight_time.powi(2) * ratio * (1.0 - ratio);
        }

        let point = tile(shell.position);
        let Some(terrain) = self.map.tile(point) else {
            return Some(false);
        };
        let surface = self
            .map
            .elevation_at(point, shell.position[0], shell.position[1])
            * TILE_HEIGHT;
        let relative_height = shell.position[2] - surface;
        if shell.rules.walls {
            if terrain.land == WALL_LAND && relative_height <= 2.0 * TILE_HEIGHT {
                return Some(true);
            }
            if shell.rules.scatter.is_none()
                && relative_height <= 1.1 * TILE_HEIGHT
                && let Some(victim) = self.projectile_unit_collision(point, shell.owner)
            {
                let rule = &self.rules[victim.rule];
                shell.position = if rule.object_type == BUILDING {
                    [
                        f64::from(point.x),
                        f64::from(point.y),
                        self.ground_height(point),
                    ]
                } else {
                    self.projectile_position(victim)
                };
                return Some(true);
            }
        }
        if shell.rules.cliffs
            && relative_height < 0.0
            && self.ground_height(point) - self.ground_height(before) >= 4.0 * TILE_HEIGHT
        {
            return Some(true);
        }
        if step >= shell.speed && step >= 1.0 {
            return None;
        }
        if shell.overshoot > 0.0 && distance > 0.0 {
            let angle = ((self.engine_random.random() * 91.0).floor() - 45.0).to_radians();
            shell.position[0] += (x * angle.cos() - y * angle.sin()) / distance * shell.overshoot;
            shell.position[1] += (x * angle.sin() + y * angle.cos()) / distance * shell.overshoot;
        } else if shell.locked {
            shell.position = shell.last_target;
        }
        Some(false)
    }
}
