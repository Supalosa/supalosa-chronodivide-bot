use super::{advanced::offset_muzzle, *};
use std::f64::consts::{FRAC_PI_2, TAU};

const CELL: f64 = 256.0;
const WALL_LAND: u8 = 8;
const WATER_LAND: u8 = 7;

pub(super) struct Flight {
    pub(super) update_order: u64,
    owner: PlayerId,
    attacker: UnitId,
    target: UnitId,
    target_is_unit: bool,
    from_aircraft: bool,
    range: f64,
    rules: HomingRule,
    blast: BlastRule,
    origin: [f64; 3],
    position: [f64; 3],
    direction: [f64; 3],
    aim: [f64; 3],
    lost_lock: bool,
    initial_range: Option<f64>,
    speed: f64,
    travelled: f64,
    age: Tick,
}

fn displacement(to: [f64; 3], from: [f64; 3]) -> [f64; 3] {
    [
        (to[0] + 0.5) * CELL - (from[0] + 0.5) * CELL,
        (to[1] + 0.5) * CELL - (from[1] + 0.5) * CELL,
        to[2] - from[2],
    ]
}

fn length([x, y, z]: [f64; 3]) -> f64 {
    reference_sqrt(x * x + z * z + y * y)
}

fn normalized(vector: [f64; 3]) -> [f64; 3] {
    let distance = length(vector);
    if distance > 0.0 {
        vector.map(|value| value * (1.0 / distance))
    } else {
        vector
    }
}

type Quaternion = [f64; 4];

fn orientation([x, altitude, mut y]: [f64; 3]) -> Quaternion {
    // The look-at matrix uses world axes with its up vector on the second
    // axis. Tilt the forward vector slightly if it is parallel to up.
    if x == 0.0 && y == 0.0 {
        y = if altitude == 0.0 { 1.0 } else { 1e-4 };
    }
    let [forward_x, forward_y, forward_z] = normalized([x, altitude, y]);
    let side_scale = 1.0 / reference_sqrt(forward_z * forward_z + forward_x * forward_x);
    let side_x = forward_z * side_scale;
    let side_z = -forward_x * side_scale;
    let up_x = forward_y * side_z;
    let up_y = forward_z * side_x - forward_x * side_z;
    let up_z = -forward_y * side_x;
    let trace = side_x + up_y + forward_z;
    if trace > 0.0 {
        let factor = 0.5 / reference_sqrt(trace + 1.0);
        [
            (up_z - forward_y) * factor,
            (forward_x - side_z) * factor,
            -up_x * factor,
            0.25 / factor,
        ]
    } else if side_x > up_y && side_x > forward_z {
        let factor = 2.0 * reference_sqrt(1.0 + side_x - up_y - forward_z);
        [
            0.25 * factor,
            up_x / factor,
            (forward_x + side_z) / factor,
            (up_z - forward_y) / factor,
        ]
    } else if up_y > forward_z {
        let factor = 2.0 * reference_sqrt(1.0 + up_y - side_x - forward_z);
        [
            up_x / factor,
            0.25 * factor,
            (forward_y + up_z) / factor,
            (forward_x - side_z) / factor,
        ]
    } else {
        let factor = 2.0 * reference_sqrt(1.0 + forward_z - side_x - up_y);
        [
            (forward_x + side_z) / factor,
            (forward_y + up_z) / factor,
            0.25 * factor,
            -up_x / factor,
        ]
    }
}

fn steering_angle(dot: f64) -> f64 {
    // Find the closest sine sample in the first quadrant to derive acos.
    let value = dot.abs().min(1.0);
    let table_size = f64::from(advanced::FLIGHT_SINE_SAMPLES);
    let sine_sample = |index: u32| (TAU * f64::from(index) / table_size).sin();
    let mut low = 0;
    let mut high = advanced::FLIGHT_SINE_SAMPLES / 4;
    while low < high {
        let sample = (low + high) / 2;
        if sine_sample(sample) < value {
            low = sample + 1;
        } else {
            high = sample;
        }
    }
    if low > 0 && (value - sine_sample(low - 1)).abs() <= (value - sine_sample(low)).abs() {
        low -= 1;
    }
    (2.0 * (FRAC_PI_2 - TAU * f64::from(low) / table_size))
        .to_degrees()
        .round()
}

fn turn(current: [f64; 3], desired: [f64; 3], maximum: f64) -> [f64; 3] {
    let from = orientation([current[0], current[2], current[1]]);
    let mut to = orientation([desired[0], desired[2], desired[1]]);
    let angle =
        steering_angle(from[0] * to[0] + from[1] * to[1] + from[2] * to[2] + from[3] * to[3]);
    let q = if angle == 0.0 {
        from
    } else if maximum >= angle {
        to
    } else {
        let mut dot = from[3] * to[3] + from[0] * to[0] + from[1] * to[1] + from[2] * to[2];
        if dot < 0.0 {
            dot = -dot;
            to = to.map(|v| -v);
        }
        let fraction = maximum / angle;
        let sin = reference_sqrt(1.0 - dot * dot);
        let azimuth = if dot == 0.0 {
            FRAC_PI_2
        } else {
            let ratio = dot.min(sin) / dot.max(sin);
            let squared = ratio * ratio;
            let angle =
                ((-0.0464964749 * squared + 0.15931422) * squared - 0.327622764) * squared * ratio
                    + ratio;
            if dot < sin { FRAC_PI_2 - angle } else { angle }
        };
        let from_weight = advanced::flight_sine((1.0 - fraction) * azimuth) / sin;
        let to_weight = advanced::flight_sine(fraction * azimuth) / sin;
        std::array::from_fn(|i| from[i] * from_weight + to[i] * to_weight)
    };
    let [x, y, z, w] = q;
    // Preserve the order of the two quaternion products on the forward axis.
    let [qx, qy, qz, qw] = [y, -x, w, -z];
    let direction = normalized([
        qx * w + qw * (-x) + qy * (-z) - qz * (-y),
        qz * w + qw * (-z) + qx * (-y) - qy * (-x),
        qy * w + qw * (-y) + qz * (-x) - qx * (-z),
    ]);
    let magnitude = length(current);
    direction.map(|component| component * magnitude)
}

fn tile([x, y, _]: [f64; 3]) -> Point {
    Point::new(x.round() as i32, y.round() as i32)
}

impl State {
    pub(super) fn launch_homing(
        &mut self,
        attacker: UnitId,
        target: UnitId,
        weapon: &WeaponRule,
        rules: HomingRule,
        shot: u32,
    ) {
        let unit = self.unit(attacker).expect("existing attacker");
        let source = &self.rules[unit.rule];
        let victim = self.unit(target).expect("existing target");
        let target_rule = &self.rules[victim.rule];
        let mut muzzle = rules.muzzle;
        if shot & 1 == 1 {
            muzzle.lateral = -muzzle.lateral;
        }
        let heading = if source.turret_turn_rate.is_some() {
            unit.aim
        } else {
            unit.drive.heading
        };
        let mut origin = offset_muzzle(self.projectile_position(unit), heading, muzzle);
        let hull = unit.drive.heading.floor().to_radians();
        origin[0] -= rules.turret_offset * hull.sin() / CELL;
        origin[1] -= rules.turret_offset * hull.cos() / CELL;
        let aim = self.projectile_position(victim);
        let from_aircraft = source.object_type == AIRCRAFT;
        let angle = (-(heading + 90.0)).floor().to_radians();
        let [dx, dy, _] = normalized([
            (advanced::flight_sine(angle + FRAC_PI_2) * 1000.0 + 0.5).floor(),
            (advanced::flight_sine(angle) * 1000.0 + 0.5).floor(),
            0.0,
        ]);
        let direction = if rules.ini_rot == 1.0 {
            displacement(aim, origin)
        } else if from_aircraft {
            normalized([dx, dy, -9999999.0])
        } else {
            [dx, dy, 0.0]
        };
        let mut blast = BlastRule::from(weapon);
        blast.damage *= source.bonuses(unit.veteran_level).damage;
        let owner = unit.owner;
        let target_is_unit = target_rule.object_type != BUILDING;
        let update_order = self.reserve_update_order();
        self.homing_flights.push(Flight {
            update_order,
            owner,
            attacker,
            target,
            target_is_unit,
            from_aircraft,
            range: weapon.range,
            rules,
            blast,
            origin,
            position: origin,
            direction,
            aim,
            lost_lock: false,
            initial_range: None,
            speed: 0.0,
            travelled: 0.0,
            age: 0,
        });
    }

    pub(super) fn prepare_homing_launches(&self, launches: &mut [Flight]) {
        for missile in launches {
            let target = self
                .unit(missile.target)
                .map_or(missile.aim, |target| self.projectile_position(target));
            let delta = displacement(target, missile.origin);
            missile.initial_range = Some((delta[0].hypot(delta[1]) / CELL).floor());
        }
    }

    pub(super) fn advance_homing(&mut self, mut missile: Flight) -> Option<Flight> {
        let Some(ground) = self.step_homing(&mut missile) else {
            return Some(missile);
        };
        let air = !ground
            && missile.position[2] - self.ground_height(tile(missile.position))
                > advanced::AIR_IMPACT_HEIGHT;
        self.detonate_blast_with_altitude(
            (
                missile.owner,
                Some(missile.attacker),
                Some(missile.update_order),
            ),
            missile.position,
            None,
            air,
            &missile.blast,
            true,
        );
        None
    }

    fn step_homing(&self, missile: &mut Flight) -> Option<bool> {
        missile.speed = (missile.speed + missile.rules.acceleration).min(missile.rules.speed);
        let target = self
            .unit(missile.target)
            .filter(|unit| unit.crashing.is_none() && unit.jump.is_none());
        if missile.target_is_unit && target.is_none() && missile.travelled >= 2.0 * CELL {
            return Some(false);
        }
        if let Some(target) = target {
            let rules = &self.rules[target.rule];
            let aim = self.projectile_position(target);
            missile.lost_lock |= length(displacement(aim, missile.aim)) >= CELL;
            if !missile.lost_lock {
                missile.aim = aim;
            }
            let motion = length(displacement(
                [target.x, target.y, target.altitude],
                target.motion_origin,
            ));
            if missile.target_is_unit && motion > 0.0 {
                let delta = displacement(missile.position, missile.origin);
                let outside_range = if missile.from_aircraft {
                    missile.speed > 5.0 * motion && delta[0].hypot(delta[1]) > missile.range * CELL
                } else {
                    missile.rules.speed > 3.5 * rules.speed && length(delta) > missile.range * CELL
                };
                if outside_range {
                    return Some(false);
                }
            }
        }
        let delta = displacement(missile.aim, missile.position);
        let remaining = length(delta);
        let step = missile.speed.min(remaining);
        missile.travelled += step;
        missile.age += 1;
        if remaining < CELL / 4.0 {
            missile.position = missile.aim;
            return Some(false);
        }

        let before = tile(missile.position);
        let mut climb = 0.0;
        if missile.age > missile.rules.course_lock_ticks {
            let horizontal_range = (delta[0].hypot(delta[1]) / CELL).floor();
            let turn_rate = missile.rules.turn_rate;
            if horizontal_range > 2.0 && missile.rules.ini_rot > 1.0 {
                let horizontal = [delta[0], delta[1], missile.direction[2]];
                missile.direction = turn(missile.direction, horizontal, turn_rate);
                if !missile.rules.level {
                    let initial_range = missile.initial_range.expect("initialized missile");
                    let desired =
                        (initial_range - 1.0).clamp(0.0, 2.0) + (horizontal_range - 2.0).min(3.0);
                    let ground =
                        self.map
                            .elevation_at(before, missile.position[0], missile.position[1]);
                    let elevation = ((missile.position[2] / advanced::TILE_HEIGHT) * 1e14).round()
                        / 1e14
                        - ground;
                    let rate = 0.25 + (6.0 / missile.rules.ini_rot) * 0.1;
                    climb = (desired - elevation).clamp(-rate, rate) * advanced::TILE_HEIGHT;
                }
            } else {
                missile.direction = turn(missile.direction, delta, turn_rate);
            }
        }
        let [x, y, z] = missile.position;
        let step_direction = normalized(missile.direction);
        let position = [x + 0.5, y + 0.5];
        let [x, y] = std::array::from_fn(|i| {
            position[i].floor() + (position[i].fract() + step_direction[i] * step / CELL) - 0.5
        });
        let next = [x, y, z + (step_direction[2] * step + climb)];
        let point = tile(next);
        let Some(terrain) = self.map.tile(point) else {
            return Some(false);
        };
        missile.position = next;
        let ground = self.map.elevation_at(point, next[0], next[1]);
        let base = f64::from(terrain.elevation);
        let normalized_height = next[2] / advanced::TILE_HEIGHT;
        let height = ((normalized_height * 1e14).round() / 1e14 - base - (ground - base))
            * advanced::TILE_HEIGHT;
        if missile.rules.walls {
            if terrain.land == WALL_LAND && height <= 2.0 * advanced::TILE_HEIGHT {
                return Some(true);
            }
            if height <= 1.1 * advanced::TILE_HEIGHT
                && let Some(unit) = self.projectile_unit_collision(point, missile.owner)
            {
                let rule = &self.rules[unit.rule];
                missile.position = if rule.object_type == BUILDING {
                    [
                        f64::from(point.x),
                        f64::from(point.y),
                        self.ground_height(point),
                    ]
                } else {
                    self.projectile_position(unit)
                };
                return Some(true);
            }
        }
        let next_range = length(displacement(missile.aim, missile.position));
        if height < 0.0 || missile.rules.level && terrain.land != WATER_LAND {
            return Some(true);
        }
        (remaining < next_range && next_range < 2.0 * CELL).then_some(false)
    }
}
