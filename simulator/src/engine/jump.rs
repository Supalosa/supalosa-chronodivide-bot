use super::*;

const MAX_TRACKING_TICKS: Tick = 11;

pub(super) struct Jump {
    target: UnitId,
    pub(super) follow_up: Option<FollowUp>,
    launched_at: Tick,
    cooldown: Tick,
    initial_target: Point,
    target_subcell: (f64, f64),
    flight: Option<Flight>,
}

pub(super) struct FollowUp {
    pub(super) target: UnitId,
    pub(super) pursuit: LastPursuitTarget,
    pub(super) scan_delay: Tick,
}

struct Flight {
    rules: PounceRule,
    position: (f64, f64),
    heading: f64,
    speed: f64,
    last_aim: Option<(f64, f64)>,
    lost_lock: bool,
}

impl Jump {
    pub(super) fn launch(
        attacker: &Unit,
        target_id: UnitId,
        target: &Unit,
        tick: Tick,
        cooldown: Tick,
        rules: Option<PounceRule>,
    ) -> Self {
        let flight = rules.map(|rules| {
            let aimed = (target.y - attacker.y)
                .atan2(target.x - attacker.x)
                .to_degrees();
            let facing = attacker.infantry_step.map_or(aimed, |step| {
                (-f64::from(step.heading) - 90.0).rem_euclid(360.0)
            });
            let world_to_facing = |angle: f64| (-angle.round() - 90.0).rem_euclid(360.0);
            let heading = if (world_to_facing(facing) - world_to_facing(aimed)).abs() >= 45.0 {
                aimed.round()
            } else {
                facing
            };
            Flight {
                rules,
                position: (attacker.x, attacker.y),
                heading,
                speed: 0.0,
                last_aim: None,
                lost_lock: false,
            }
        });
        Self {
            target: target_id,
            follow_up: None,
            launched_at: tick,
            cooldown,
            initial_target: target.tile(),
            target_subcell: subcell_at_position(target),
            flight,
        }
    }
}

impl Flight {
    fn step(&mut self, target: Option<(f64, f64)>, elapsed: Tick) -> Option<Point> {
        let impact = |(x, y): (f64, f64)| Point::new(x.round() as i32, y.round() as i32);
        let Some(target) = target else {
            return Some(impact(self.position));
        };
        let aim = if let Some(old) = self.last_aim
            && (self.lost_lock || (target.0 - old.0).hypot(target.1 - old.1) >= 1.0)
        {
            self.lost_lock = true;
            old
        } else {
            self.last_aim = Some(target);
            target
        };
        let dx = aim.0 - self.position.0;
        let dy = aim.1 - self.position.1;
        let distance = dx.hypot(dy);
        if distance < 0.25 || (!self.lost_lock && elapsed > MAX_TRACKING_TICKS) {
            return Some(impact(aim));
        }
        // The projectile's rotation interpolates using the rounded angle
        // between its heading and the line to the target.
        if elapsed > self.rules.course_lock_ticks {
            let direction = dy.atan2(dx).to_degrees();
            let turn = (direction - self.heading + 180.0).rem_euclid(360.0) - 180.0;
            let angle = turn.abs().round();
            if angle > 0.0 {
                self.heading += turn * (self.rules.turn_rate / angle).min(1.0);
            }
        }
        self.speed = (self.speed + self.rules.acceleration).min(self.rules.speed);
        let step = (self.speed / 256.0).min(distance);
        let (sin, cos) = self.heading.to_radians().sin_cos();
        self.position.0 += step * cos;
        self.position.1 += step * sin;
        let remaining = (aim.0 - self.position.0).hypot(aim.1 - self.position.1);
        (remaining > distance && remaining < 2.0).then(|| impact(self.position))
    }
}

impl State {
    pub(super) fn advance_jump(&mut self, id: UnitId) {
        let Some(mut jump) = self.units[id as usize]
            .as_mut()
            .and_then(|unit| unit.jump.take())
        else {
            return;
        };
        let elapsed = self.tick - jump.launched_at;
        let victim = self
            .unit(jump.target)
            .filter(|victim| victim.jump.is_none());
        if let Some(target) = victim {
            jump.target_subcell = subcell_at_position(target);
        }
        let impact = if let Some(flight) = &mut jump.flight {
            flight.step(victim.map(|target| (target.x, target.y)), elapsed)
        } else {
            (elapsed > MAX_TRACKING_TICKS).then(|| {
                victim.map_or(jump.initial_target, |target| {
                    let tile = target.tile();
                    if tile.distance_squared(jump.initial_target) <= 4 {
                        tile
                    } else {
                        jump.initial_target
                    }
                })
            })
        };
        let Some(impact) = impact else {
            self.units[id as usize]
                .as_mut()
                .expect("airborne unit")
                .jump = Some(jump);
            return;
        };
        if victim.is_some_and(|target| target.tile() == impact) {
            self.destroy_in_combat(id, jump.target);
        }
        let landing = std::iter::once(impact)
            .chain(crate::map::tile_ring(impact, 1))
            .find(|&point| self.map.walkable(point) && !self.blocked(point));
        let Some(landing) = landing else {
            self.remove(id, EventKind::Unspawn);
            return;
        };
        // Leaving limbo appends the dog to the world's update order.
        self.unit_update_order.retain(|&unit| unit != id);
        self.unit_update_order.push(id);
        let update_order = self.reserve_update_order();
        let follow_up_alive = jump
            .follow_up
            .as_ref()
            .is_some_and(|follow_up| self.unit(follow_up.target).is_some());
        let attacker = self.units[id as usize].as_mut().expect("landing unit");
        attacker.update_order = update_order;
        let launch_tile = attacker.tile();
        if attacker.suppressed_until > jump.launched_at {
            // Suppression only counts down while the unit can update.
            attacker.suppressed_until = attacker.suppressed_until.saturating_add(elapsed);
        }
        // The projectile retains the target's subcell if another shot kills
        // it before this pounce lands.
        let offset = jump.target_subcell;
        // A continuing attack-move retains its original waypoint offset.
        if attacker.order.kind != OrderType::AttackMove {
            attacker.subcell = offset;
        }
        attacker.desired_subcell = (attacker.subcell != offset).then_some(offset);
        attacker.x = f64::from(landing.x) + offset.0;
        attacker.y = f64::from(landing.y) + offset.1;
        attacker.tile_claim_since = self.tick;
        attacker.path.clear();
        attacker.destination = None;
        attacker.waypoint = None;
        attacker.waiting_for_waypoint = None;
        attacker.next_repath = self.tick;
        attacker.pursuit_stop = PursuitStop::None;
        if let Some(follow_up) = jump.follow_up
            && attacker.pending_movement_order.is_none()
            && attacker.queued.is_empty()
        {
            let idle = Order::idle(&self.rules[attacker.rule]);
            // A separate target that dies during the pounce still has the tile
            // snapshot from when its follow-up task was created.
            let chase_lost_target = !follow_up_alive && follow_up.target != jump.target;
            let order = if chase_lost_target {
                Order {
                    kind: OrderType::Attack,
                    target: Some(OrderTarget::Unit(follow_up.target)),
                    pursuit_at_issue: Some(follow_up.pursuit),
                }
            } else {
                idle
            };
            attacker.order(order, self.tick);
            attacker.auto_target = follow_up_alive.then_some(follow_up.target);
            attacker.guard_anchor = (idle.kind == OrderType::GuardArea).then_some(launch_tile);
            if follow_up_alive || chase_lost_target {
                attacker.passive_scan_cooldown = follow_up.scan_delay;
                // The attack starts on the next update. Any range-closing move
                // it schedules starts one update later.
                attacker.next_repath = self.tick + 2;
            } else {
                attacker.passive_scan_cooldown = 0;
            }
        } else {
            attacker.auto_target = None;
            attacker.passive_scan_cooldown = 0;
        }
        attacker.next_fire = self.tick + jump.cooldown;
    }
}

fn subcell_at_position(unit: &Unit) -> (f64, f64) {
    let tile = unit.tile();
    let x = unit.x - f64::from(tile.x);
    let y = unit.y - f64::from(tile.y);
    if x == 0.0 || y == 0.0 {
        (0.0, 0.0)
    } else {
        (x.signum() * 0.25, y.signum() * 0.25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_pounce_lands_before_the_tracking_timeout() {
        let rules = PounceRule {
            speed: 76.8,
            acceleration: 3.0,
            turn_rate: 11.25,
            course_lock_ticks: 0,
        };
        for (target, expected_tick) in [((0.75, 0.25), 10), ((2.25, 0.75), 12)] {
            let mut flight = Flight {
                rules,
                position: (0.25, 0.75),
                heading: 0.0,
                speed: 0.0,
                last_aim: None,
                lost_lock: false,
            };
            let arrival = (1..=12).find(|&elapsed| flight.step(Some(target), elapsed).is_some());
            assert_eq!(arrival, Some(expected_tick));
        }
    }
}
