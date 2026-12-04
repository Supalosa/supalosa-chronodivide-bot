use super::*;

mod curve;
use curve::SteeringCurve;

const LEPTONS_PER_TILE: f64 = 256.0;
const OVERTAKE_REJOIN: usize = 6;
const PLANNING_RETRY_TICKS: Tick = 40;
const PLANNING_BAILOUT_TICKS: Tick = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DriveReplan {
    WaitExpired,
    StalledPursuit,
    BlockedBuildingApproach { avoid_old_path: bool },
}

pub(super) struct GroundDrive {
    pub(super) heading: f64,
    speed: f64,
    pub(super) carry: f64,
    handoff_step: f64,
    pub(super) cancel_for_attack: bool,
    pub(super) speed_penalty: bool,
    pub(super) stop_in_range: bool,
    terrain_speed: f64,
    leg: Option<DriveLeg>,
    started: bool,
    pub(super) has_momentum: bool,
    blocked_turn: Option<Point>,
    blocked_curve: Option<Point>,
    blocked_follow: Option<Point>,
    blocked_plan: Option<(Point, Tick)>,
    traffic_retry_at: Tick,
    waiting_for_busy_waypoint: Option<Point>,
    replan_after_wait: Option<DriveReplan>,
    pushed_blocker: Option<UnitId>,
    selecting_relocation: bool,
    route_blockers: Vec<(Point, UnitId)>,
    pending_retarget: Option<(Point, UnitId, Tick)>,
    pub(super) pursuit_goal_before_relocation: Option<Point>,
    relocation_behind_turn: Option<(Point, VecDeque<Point>)>,
}

impl Default for GroundDrive {
    fn default() -> Self {
        Self {
            heading: 0.0,
            speed: 0.0,
            carry: 0.0,
            handoff_step: 0.0,
            cancel_for_attack: false,
            speed_penalty: false,
            stop_in_range: false,
            terrain_speed: 1.0,
            leg: None,
            started: false,
            has_momentum: false,
            blocked_turn: None,
            blocked_curve: None,
            blocked_follow: None,
            blocked_plan: None,
            traffic_retry_at: 0,
            waiting_for_busy_waypoint: None,
            replan_after_wait: None,
            pushed_blocker: None,
            selecting_relocation: false,
            route_blockers: Vec::new(),
            pending_retarget: None,
            pursuit_goal_before_relocation: None,
            relocation_behind_turn: None,
        }
    }
}

impl GroundDrive {
    pub(super) fn stop(&mut self) {
        self.speed = 0.0;
        self.carry = 0.0;
        self.handoff_step = 0.0;
        self.cancel_for_attack = false;
        self.stop_in_range = false;
        self.leg = None;
        self.started = false;
        self.has_momentum = false;
        self.blocked_turn = None;
        self.blocked_curve = None;
        self.blocked_follow = None;
        self.blocked_plan = None;
        self.traffic_retry_at = 0;
        self.waiting_for_busy_waypoint = None;
        self.replan_after_wait = None;
        self.pushed_blocker = None;
        self.selecting_relocation = false;
        self.route_blockers.clear();
        self.pending_retarget = None;
        self.pursuit_goal_before_relocation = None;
        self.relocation_behind_turn = None;
    }

    pub(super) fn continuing_waypoint(&self) -> bool {
        self.leg.is_some()
    }

    pub(super) fn waiting_to_follow(&self) -> bool {
        self.blocked_follow.is_some()
    }

    pub(super) fn waiting_to_retry(&self, tick: Tick) -> bool {
        tick < self.traffic_retry_at
    }

    pub(super) fn waiting_on_curve(&self) -> bool {
        self.blocked_curve.is_some()
    }

    pub(super) fn pushing_blocker(&self) -> bool {
        self.pushed_blocker.is_some()
    }

    pub(super) fn blocked_since(&self, waypoint: Point) -> Option<Tick> {
        self.blocked_plan
            .filter(|&(tile, _)| tile == waypoint)
            .map(|(_, tick)| tick)
    }

    pub(super) fn waiting_for_planning_retry(&self, waypoint: Point, tick: Tick) -> bool {
        self.blocked_since(waypoint)
            .is_some_and(|since| tick.saturating_sub(since) > PLANNING_RETRY_TICKS)
    }

    pub(super) fn clear_curve_wait(&mut self) {
        self.blocked_curve = None;
    }

    pub(super) fn turning_at_blocked_waypoint(&self, from: Point) -> bool {
        self.blocked_turn.is_some_and(|point| {
            self.heading != heading_to(f64::from(point.x - from.x), f64::from(point.y - from.y))
        })
    }

    pub(super) fn clear_blocked_turn(&mut self) {
        self.blocked_turn = None;
    }

    pub(super) fn preparing_waypoint(&self) -> bool {
        self.turning_to_waypoint() || self.blocked_turn.is_some() || self.blocked_curve.is_some()
    }

    pub(super) fn turning_to_waypoint(&self) -> bool {
        self.leg.as_ref().is_some_and(|leg| leg.turning_before_move)
    }

    pub(super) fn turning_after_traffic_wait(&self) -> bool {
        self.leg
            .as_ref()
            .is_some_and(|leg| leg.turning_before_move && leg.detoured_after_wait)
    }

    pub(super) fn travelling_to_waypoint(&self) -> bool {
        self.leg.as_ref().is_some_and(|leg| leg.travelled > 0.0)
    }

    pub(super) fn waypoint(&self) -> Option<Point> {
        self.leg.as_ref().map(|leg| leg.destination)
    }

    fn terrain_adjusted_step(&self) -> f64 {
        floor_above_one(floor_above_one(self.speed) * self.terrain_speed)
    }

    fn has_full_step_to_carry(&self) -> bool {
        self.carry > 0.0 && self.carry == self.terrain_adjusted_step()
    }

    fn reserves(&self, tile: Point) -> bool {
        self.leg
            .as_ref()
            .is_some_and(|leg| leg.destination == tile || leg.reserved_corner == Some(tile))
    }

    pub(super) fn reserves_while_moving(&self, tile: Point) -> bool {
        self.travelling_to_waypoint() && self.reserves(tile)
    }

    pub(super) fn turn_toward(&mut self, heading: f64, rate: f64) -> bool {
        if self.heading == heading {
            return true;
        }
        self.heading = if rate > 0.0 {
            steer(self.heading, heading, rate)
        } else {
            heading
        };
        false
    }
}

#[derive(Clone, Copy)]
pub(super) struct MoveAside {
    direction: Point,
    next_attempt: Tick,
    attempts: u8,
    chained: bool,
    destination: Option<Point>,
}

impl MoveAside {
    pub(super) fn has_step(self) -> bool {
        self.destination.is_some()
    }
}

struct DriveLeg {
    heading: f64,
    destination: Point,
    reserved_corner: Option<Point>,
    turning_before_move: bool,
    turned_at_start: bool,
    detoured_after_wait: bool,
    resumed_after_following: bool,
    length: f64,
    travelled: f64,
    last_step: f64,
    phase: DrivePhase,
    curve: Option<SteeringCurve>,
}

enum DrivePhase {
    Cruise,
    Brake,
    Single,
}

impl State {
    pub(super) fn prepare_drive_pursuit(&mut self, id: UnitId) -> bool {
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        if unit.destination.is_some() || self.tick < unit.next_repath {
            return true;
        }
        let tile = unit.tile();
        if unit.last_range_move_from == Some(tile) {
            let ready = unit
                .range_move_retry_at
                .get_or_insert(self.tick + BASE_TICK_RATE + 1);
            if self.tick < *ready {
                return false;
            }
        }
        unit.range_move_retry_at = None;
        unit.last_range_move_from = Some(tile);
        true
    }

    pub(super) fn drive_unit(&mut self, id: UnitId, goal: Point) -> bool {
        self.advance_drive(id, goal, false)
    }

    pub(super) fn drive_to_waypoint(&mut self, id: UnitId, goal: Point) -> bool {
        self.advance_drive(id, goal, true)
    }

    fn advance_drive(&mut self, id: UnitId, goal: Point, stop_at_waypoint: bool) -> bool {
        let unit = self.unit(id).expect("existing driver");
        if unit.drive.relocation_behind_turn.is_some() {
            return self.check_driver_relocation(id, goal);
        }
        if unit.pending_move_plan.is_none()
            && let Some((order, requested_at)) = unit.pending_movement_order
            && requested_at < self.tick
            && order.kind == OrderType::AttackMove
            && let Some(OrderTarget::Tile(destination)) = order.target
        {
            // The replacement plots its route from the active waypoint while
            // the old move is still finishing.
            let from = if unit.drive.travelling_to_waypoint() {
                unit.drive.waypoint().expect("travelling driver")
            } else {
                unit.tile()
            };
            let path = self.find_drive_route_to(id, from, destination, None);
            self.units[id as usize]
                .as_mut()
                .expect("existing driver")
                .pending_move_plan = Some((from, path));
        }
        let unit = self.unit(id).expect("existing driver");
        let goal = if let Some((destination, target, ready_at)) = unit.drive.pending_retarget
            && self.tick >= ready_at
            && !unit.drive.turning_at_blocked_waypoint(unit.tile())
            && (unit.drive.pursuit_goal_before_relocation.is_none()
                || unit.drive.leg.as_ref().is_none_or(|leg| {
                    !leg.turning_before_move || unit.drive.heading == leg.heading
                })) {
            let target_exists = self.unit(target).is_some();
            let drive = &mut self.units[id as usize]
                .as_mut()
                .expect("existing driver")
                .drive;
            drive.pending_retarget = None;
            if target_exists {
                if drive.pursuit_goal_before_relocation.take().is_some()
                    && drive.turning_to_waypoint()
                {
                    // Finish the previous turn, then plan from this tile.
                    drive.leg = None;
                }
                drive.blocked_turn = None;
                self.replan_active_driver(id, destination, Some(target));
                destination
            } else {
                goal
            }
        } else {
            goal
        };
        let unit = self.unit(id).expect("existing driver");
        let starting_with_momentum = unit.destination.is_none() && unit.drive.started;
        let handoff_step = unit.drive.handoff_step / LEPTONS_PER_TILE;
        if unit.drive.waiting_to_retry(self.tick)
            && !unit.drive.stop_in_range
            && !unit.drive.cancel_for_attack
        {
            return false;
        }
        if unit.destination != Some(goal) && unit.drive.leg.is_none() {
            let target = match unit.order.target {
                Some(OrderTarget::Unit(target))
                    if matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack) =>
                {
                    Some(target)
                }
                _ if unit.order.kind == OrderType::GuardArea => unit.auto_target,
                _ => None,
            };
            // Retarget the route past a waypoint the driver has already
            // turned toward while waiting for the tile to clear.
            let keep_waypoint = unit.drive.blocked_turn.filter(|waypoint| {
                unit.drive.started
                    && target.is_some()
                    && (unit.path.front() == Some(waypoint) || unit.pursuing_last_target)
            });
            let from = keep_waypoint.unwrap_or_else(|| unit.tile());
            let mut path = self.find_drive_route_to(id, from, goal, target);
            if let Some(waypoint) = keep_waypoint {
                path.push_front(waypoint);
            }
            let unit = self.units[id as usize].as_mut().expect("existing driver");
            unit.drive.handoff_step = 0.0;
            let starting_order = unit.destination.is_none();
            // The retaliating attack scheduled its movement on the preceding tick.
            let starts_retaliation_move = starting_order
                && unit.order.kind == OrderType::Attack
                && unit.order.pursuit_at_issue.is_none()
                && unit
                    .last_drive_range_check
                    .is_some_and(|tick| tick + 1 == self.tick);
            unit.destination = Some(goal);
            unit.path = path;
            if !starting_with_momentum && keep_waypoint.is_none() {
                let carry = if starting_order {
                    unit.drive.carry
                } else {
                    0.0
                };
                let has_momentum = starting_order && unit.drive.has_momentum;
                unit.drive.stop();
                unit.drive.carry = carry;
                unit.drive.has_momentum = has_momentum;
            }
            if !starting_with_momentum
                && keep_waypoint.is_none()
                && unit.move_aside.is_none()
                && !starts_retaliation_move
                && !matches!(
                    unit.order.kind,
                    OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                )
                && !(unit.order.kind == OrderType::GuardArea && unit.auto_target.is_some())
            {
                return unit.path.is_empty();
            }
        }

        let unit = self.unit(id).expect("existing driver");
        if !unit
            .drive
            .leg
            .as_ref()
            .is_some_and(|leg| leg.turning_before_move && unit.drive.heading != leg.heading)
        {
            // The turn keeps the aim from when its waypoint was selected.
            self.track_moving_turret(id, goal);
        }
        if let Some(replan) = self
            .unit(id)
            .expect("existing driver")
            .drive
            .replan_after_wait
        {
            let unit = self.unit(id).expect("existing driver");
            if let DriveReplan::BlockedBuildingApproach { avoid_old_path } = replan
                && let Some((destination, path)) = self.find_pursuit_relocation(id, goal, |point| {
                    self.map.find_drive_path_avoiding(
                        unit.tile(),
                        point,
                        self.driver_is_wheeled(id),
                        |tile| self.drive_blocked_by_building(tile),
                        |tile| avoid_old_path && unit.path.contains(&tile),
                    )
                })
            {
                // The occupied target tile cannot end the approach. On the
                // next tick use a firing position outside its footprint.
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                if !unit.drive.started && unit.drive.blocked_turn.is_some() {
                    unit.drive.pursuit_goal_before_relocation = Some(goal);
                    unit.drive.speed_penalty = false;
                }
                unit.destination = Some(destination);
                unit.path = path;
                unit.drive.replan_after_wait = None;
                unit.drive.blocked_plan = None;
                unit.next_repath = self.tick + 1;
                return false;
            }
            let pursuit_target = match unit.order.target {
                Some(OrderTarget::Unit(target)) if replan == DriveReplan::StalledPursuit => {
                    self.unit(target)
                }
                _ => None,
            };
            let path = self.map.find_drive_route_after_wait(
                unit.tile(),
                goal,
                self.driver_is_wheeled(id),
                |tile| self.drive_blocked_by_building(tile),
                |tile| {
                    self.drive_obstructed_or_reserved(id, tile)
                        || pursuit_target.is_some_and(|target| {
                            target.tile() == tile || target.reserved_waypoint() == Some(tile)
                        })
                },
            );
            let route_blockers = pursuit_target
                .filter(|_| path.is_empty())
                .map_or_else(Vec::new, |_| self.active_route_blockers(unit));
            if path.is_empty()
                && pursuit_target.is_some()
                && let Some((destination, route)) =
                    self.find_pursuit_relocation(id, goal, |point| {
                        if route_blockers.is_empty() {
                            self.map.find_drive_route(
                                unit.tile(),
                                point,
                                self.driver_is_wheeled(id),
                                |tile| self.drive_blocked_by_building(tile),
                            )
                        } else {
                            self.map.find_drive_path_avoiding(
                                unit.tile(),
                                point,
                                self.driver_is_wheeled(id),
                                |tile| self.drive_blocked_by_building(tile),
                                |tile| route_blockers.iter().any(|&(point, _)| tile == point),
                            )
                        }
                    })
            {
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                unit.drive.replan_after_wait = None;
                unit.drive.blocked_turn = None;
                unit.drive
                    .pursuit_goal_before_relocation
                    .get_or_insert(goal);
                unit.drive.speed_penalty = false;
                unit.destination = Some(destination);
                unit.path = route;
                unit.next_repath = self.tick + 1;
                return false;
            }
            if path.is_empty()
                && matches!(
                    unit.order.kind,
                    OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                )
                && self.general.close_enough.is_some_and(|distance| {
                    unit.tile().distance_squared(goal) as f64 > distance * distance
                })
                && self.relocate_blocked_driver(id, goal, 0)
            {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .drive
                    .replan_after_wait = None;
                return false;
            }
            let unit = self.units[id as usize].as_mut().expect("existing driver");
            unit.drive.blocked_curve = None;
            unit.drive.blocked_follow = None;
            unit.drive.blocked_turn = None;
            unit.drive.replan_after_wait = None;
            unit.path = path;
        }
        let mut completed_without_motion = false;
        let mut blocked_after_completed_turn = None;
        loop {
            let unit = self.unit(id).expect("existing driver");
            let Some(&waypoint) = unit.path.front() else {
                return true;
            };
            if unit.drive.leg.is_none() {
                if unit.drive.blocked_plan.is_some_and(|(tile, since)| {
                    tile == waypoint
                        && self.tick.saturating_sub(since)
                            > PLANNING_BAILOUT_TICKS
                                + Tick::from(unit.drive.pushed_blocker.is_some())
                }) {
                    // A timeout schedules a fresh search for the next update.
                    // Test it before letting a newly cleared tile resume the old route.
                    let drive = &mut self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive;
                    drive.blocked_plan = None;
                    drive.speed = 0.0;
                    drive.waiting_for_busy_waypoint = None;
                    drive.replan_after_wait = Some(DriveReplan::WaitExpired);
                    return false;
                }
                let dx = f64::from(waypoint.x) - unit.x;
                let dy = f64::from(waypoint.y) - unit.y;
                let heading = heading_to(dx, dy);
                if (unit.drive.stop_in_range || unit.drive.cancel_for_attack)
                    && unit.drive.blocked_turn == Some(waypoint)
                {
                    let turn_rate = self.rules[unit.rule]
                        .drive
                        .as_ref()
                        .expect("drive rules")
                        .turn_rate;
                    let driver = &mut self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive;
                    // The outstanding turn finishes before a replacement
                    // movement task selects its first waypoint.
                    let ready = driver.turn_toward(heading, turn_rate);
                    if ready {
                        driver.blocked_turn = None;
                        if driver.cancel_for_attack {
                            // The replacement inherits the waypoint already
                            // selected by the old attack's movement task.
                            driver.started = true;
                        }
                    }
                    return ready;
                }
                let curve_candidate = unit.path.get(1).copied().filter(|&next| {
                    let angle = (polar_angle(dx, dy)
                        - polar_angle(
                            f64::from(next.x - waypoint.x),
                            f64::from(next.y - waypoint.y),
                        ))
                    .abs();
                    unit.drive.has_momentum
                        && heading == unit.drive.heading
                        // The turn was planned for a straight leg, so keep it
                        // when the vehicle finishes turning toward that tile.
                        && unit.drive.blocked_turn != Some(waypoint)
                        && angle > 0.0
                        && angle < 90.0
                });
                let moving_infantry = (unit.order.kind == OrderType::AttackMove
                    && (starting_with_momentum || !unit.drive.started))
                    .then(|| {
                        self.drive_obstacles(id, unit, waypoint)
                            .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                    })
                    .flatten()
                    .and_then(|(_, blocker)| {
                        let step = blocker.infantry_step?;
                        (blocker.owner == unit.owner
                            && blocker.waypoint.is_some()
                            && self.tick.saturating_sub(step.tick) <= 1)
                            .then_some((blocker.tile(), f64::from(step.heading)))
                    });
                let turn_before_checking_infantry = unit.drive.heading != heading
                    && self.rules[unit.rule]
                        .drive
                        .as_ref()
                        .is_some_and(|drive| drive.turn_rate > 0.0)
                    && (starting_with_momentum
                        && unit.drive.carry > 0.0
                        && moving_infantry.is_some()
                        || unit.drive.selecting_relocation
                            && self.units.iter().flatten().any(|other| {
                                other.tile() == waypoint
                                    && other.jump.is_none()
                                    && self.rules[other.rule].object_type == INFANTRY
                            })
                        || unit.order.kind == OrderType::AttackMove
                            && unit.drive.started
                            && unit.drive.carry > 0.0
                            && [unit.x, unit.y] != unit.motion_origin[..2]
                            && self
                                .drive_obstacles(id, unit, waypoint)
                                .any(|(_, blocker)| {
                                    blocker.owner == unit.owner
                                        && blocker.waypoint == Some(waypoint)
                                        && blocker.infantry_step.is_some_and(|step| {
                                            let crossing =
                                                (f64::from(step.heading) - heading).abs();
                                            let turn =
                                                (unit.drive.heading - heading).rem_euclid(360.0);
                                            let head_on = (f64::from(step.heading)
                                                - unit.drive.heading)
                                                .abs()
                                                == 180.0;
                                            self.tick.saturating_sub(step.tick) <= 1
                                                && (crossing == 0.0
                                                    || head_on
                                                    || crossing == 45.0
                                                        && (90.0..=270.0).contains(&turn))
                                        })
                                }));
                let obstructed = !turn_before_checking_infantry
                    && if unit.factory_departure.is_some() && !unit.drive.started {
                        // An exiting unit must yield to traffic already moving into its path.
                        self.drive_obstructed_or_reserved(id, waypoint)
                    } else {
                        self.drive_obstructed(id, waypoint)
                    };
                // A turn must finish before an obstructed waypoint starts its wait.
                let blocked_plan = (obstructed && unit.drive.heading == heading).then(|| {
                    unit.drive
                        .blocked_plan
                        .filter(|&(tile, _)| tile == waypoint)
                        .unwrap_or((waypoint, self.tick))
                });
                if unit.drive.blocked_plan != blocked_plan {
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_plan = blocked_plan;
                }
                let unit = self.unit(id).expect("existing driver");
                if let Some(waited_at) = unit.drive.waiting_for_busy_waypoint {
                    // After the timed wait, stay behind the same occupied
                    // waypoint until its attack child releases it.
                    if waited_at == waypoint
                        && obstructed
                        && self.busy_friendly_driver_at(id, unit, waypoint)
                    {
                        return false;
                    }
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .waiting_for_busy_waypoint = None;
                }
                let unit = self.unit(id).expect("existing driver");
                if blocked_plan == Some((waypoint, self.tick))
                    && unit.drive.blocked_turn == Some(waypoint)
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && (blocker.drive.waiting_to_retry(self.tick)
                                    || blocker.drive.waiting_for_busy_waypoint.is_some())
                        })
                    && self.detour_driver(id, 1, false)
                {
                    // A finished turn can detour around a driver already
                    // waiting to retry its own blocked waypoint.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if obstructed
                    && unit.factory_departure.is_some()
                    && !unit.drive.started
                    && unit.drive.heading == heading
                    && self.units.iter().flatten().any(|other| {
                        !self.is_airborne(other)
                            && other.drive.travelling_to_waypoint()
                            && (other.tile() == waypoint || other.drive.reserves(waypoint))
                    })
                {
                    // An exit waiting on moving traffic keeps its planned waypoint.
                    return false;
                }
                if obstructed
                    && unit.drive.carry > 0.0
                    && [unit.x, unit.y] != unit.motion_origin[..2]
                    && unit
                        .path
                        .get(1)
                        .is_some_and(|&next| self.drive_obstructed(id, next))
                    && self
                        .departing_friendly_driver(unit.owner, waypoint)
                        .is_some_and(|blocker| {
                            blocker.drive.heading != heading
                                && (matches!(
                                    unit.order.kind,
                                    OrderType::Move | OrderType::AttackMove
                                ) && blocker.drive.waiting_to_follow()
                                    || matches!(
                                        unit.order.kind,
                                        OrderType::Attack | OrderType::ForceAttack
                                    ) && blocker.order.kind == unit.order.kind
                                        && blocker.order.target == unit.order.target
                                        && blocker.drive.turning_after_traffic_wait())
                        })
                    && self.detour_driver(id, 1, false)
                {
                    // A driver entering a stopped column from another
                    // direction detours to the nearest open waypoint.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if obstructed
                    && starting_with_momentum
                    && unit.order.kind == OrderType::AttackMove
                    && unit.drive.blocked_follow == Some(waypoint)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && self.rules[blocker.rule].object_type == INFANTRY
                                && blocker.tile() == waypoint
                                && blocker.destination.is_none()
                                && blocker.waypoint.is_none()
                                && matches!(
                                    blocker.order.kind,
                                    OrderType::Attack | OrderType::ForceAttack
                                )
                        })
                {
                    if self.detour_driver(id, 1, false) {
                        continue;
                    }
                    // An infantry unit waiting to start its attack is busy.
                    // If the local detour fails, plan around all traffic.
                    let drive = &mut self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive;
                    drive.replan_after_wait = Some(DriveReplan::WaitExpired);
                    drive.speed = 0.0;
                    return false;
                }
                if obstructed
                    && starting_with_momentum
                    && unit.order.kind == OrderType::AttackMove
                    && unit.drive.heading == heading
                    && unit.drive.carry == 0.0
                    && unit.drive.speed == 0.0
                    && self
                        .departing_friendly_driver(unit.owner, waypoint)
                        .is_some_and(|leader| {
                            leader.drive.stop_in_range
                                && leader.pending_movement_order.is_some_and(|(order, _)| {
                                    order.kind == unit.order.kind
                                        && order.target == unit.order.target
                                })
                        })
                {
                    // Vehicles taking the same new order keep their place
                    // while the driver ahead finishes its previous turn.
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_follow = Some(waypoint);
                    return false;
                }
                if obstructed
                    && !unit.drive.started
                    && unit.order.kind == OrderType::AttackMove
                    && heading == unit.drive.heading
                    && let Some(exit) = unit.path.get(1)
                    && self.units.iter().flatten().any(|leader| {
                        leader.owner == unit.owner
                            && leader.tile() == waypoint
                            && leader.order.kind == OrderType::AttackMove
                            && leader.destination == Some(goal)
                            && (!leader.drive.started && leader.path.front() == Some(exit)
                                || unit.drive.blocked_turn.is_none()
                                    && leader.drive.blocked_turn.is_none()
                                    && leader.path.front().is_some_and(|&next| {
                                        next != unit.tile()
                                            && !leader.drive.waiting_to_follow()
                                            && !leader.drive.waiting_on_curve()
                                            && (unit.drive.blocked_follow == Some(waypoint)
                                                && leader.drive.continuing_waypoint()
                                                || leader.drive.blocked_plan.is_some_and(
                                                    |(_, since)| {
                                                        unit.drive.blocked_since(waypoint)
                                                            == Some(since)
                                                            && self.tick.saturating_sub(since)
                                                                <= PLANNING_RETRY_TICKS
                                                    },
                                                ))
                                    }))
                    })
                {
                    // Drivers starting from rest wait for resolved traffic
                    // from the same order to leave the tile.
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_follow = Some(waypoint);
                    return false;
                }
                let unit = self.unit(id).expect("existing driver");
                if let Some(next) = curve_candidate
                    && !obstructed
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && unit.path.back() == Some(&goal)
                    && self.general.close_enough.is_some_and(|distance| {
                        unit.tile().distance_squared(goal) as f64 > distance * distance
                    })
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && blocker.tile() == next
                            && blocker.drive.waiting_to_follow()
                    })
                    && unit
                        .path
                        .iter()
                        .skip(1)
                        .all(|&tile| self.drive_obstructed(id, tile))
                    && self.relocate_blocked_driver(id, goal, 1)
                {
                    // The second tile of the curve is the start of a stopped
                    // queue to the destination. Restart planning beside it.
                    return false;
                }
                let unit = self.unit(id).expect("existing driver");
                let step_to_waypoint =
                    (unit.x - unit.motion_origin[0]).hypot(unit.y - unit.motion_origin[1]);
                if blocked_plan == Some((waypoint, self.tick))
                    && (step_to_waypoint > 0.0 || unit.drive.blocked_turn == Some(waypoint))
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && unit.path.back() != Some(&goal)
                    && self.general.close_enough.is_some_and(|distance| {
                        unit.tile().distance_squared(goal) as f64 <= distance * distance
                    })
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.tile() == waypoint
                                && !blocker.drive.continuing_waypoint()
                                && blocker.waypoint.is_none()
                                && (blocker.destination.is_none() && can_step_aside(blocker)
                                    || blocker.order.kind == OrderType::AttackMove
                                        && blocker.auto_target.is_some()
                                        && blocker.path.is_empty())
                        })
                    && unit
                        .path
                        .iter()
                        .skip(1)
                        .all(|&point| self.drive_obstructed(id, point))
                {
                    // Once aligned, an idle or firing blocker can end a partial route.
                    return true;
                }
                if let Some(next) = curve_candidate
                    && !obstructed
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && blocker.tile() == next
                            && blocker.drive.leg.is_none()
                            && (step_to_waypoint > 0.0
                                && (blocker.drive.waiting_to_follow()
                                    || blocker.destination.is_none())
                                || unit.order.kind == OrderType::AttackMove
                                    && blocker.order.kind == unit.order.kind
                                    && blocker.order.target == unit.order.target
                                    && blocker.drive.waiting_on_curve()
                                    && (step_to_waypoint > 0.0
                                        || unit.drive.blocked_curve == Some(waypoint)
                                            && blocker.drive.heading == heading
                                            && blocker.drive.blocked_curve.is_some_and(|entry| {
                                                blocker.drive.blocked_since(entry).is_some_and(
                                                    |since| self.tick.saturating_sub(since) <= 1,
                                                )
                                            })))
                            && self.rules[blocker.rule].drive.is_some()
                    })
                    && self.detour_driver(id, 2, false)
                {
                    // A stopped vehicle in the second tile of the curve
                    // prevents either tile from being used for this leg.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if curve_candidate.is_some()
                    && obstructed
                    && step_to_waypoint > 0.0
                    && unit.order.kind == OrderType::AttackMove
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && blocker.tile() == waypoint
                            && blocker.order.kind == unit.order.kind
                            && blocker.order.target == unit.order.target
                            && blocker.drive.waiting_on_curve()
                    })
                    && self.detour_driver(id, 1, false)
                {
                    // A vehicle whose curve is blocked is stationary traffic.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if let Some(next) = curve_candidate
                    && step_to_waypoint > 0.0
                    && self.units.iter().flatten().any(|blocker| {
                        let blocked_waypoint = if obstructed { waypoint } else { next };
                        blocker.owner == unit.owner
                            && blocker.tile() == blocked_waypoint
                            && (blocker.drive.heading - heading).abs() <= 45.0
                            && (blocker.drive.preparing_waypoint()
                                || !obstructed
                                    && blocker.drive.leg.as_ref().is_some_and(|leg| {
                                        leg.destination == next
                                            && leg.travelled > 0.0
                                            && step_to_waypoint * LEPTONS_PER_TILE
                                                > 1.5 * leg.last_step
                                    }))
                    })
                    && self.detour_driver(id, OVERTAKE_REJOIN + usize::from(!obstructed), true)
                {
                    // Pass stopped or slower traffic on the curve, then
                    // rejoin beyond the obstructed waypoint.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if let Some(next) = curve_candidate
                    && step_to_waypoint > 0.0
                    && self.units.iter().flatten().any(|blocker| {
                        let tile = if obstructed { waypoint } else { next };
                        blocker.owner == unit.owner
                            && blocker.tile() == tile
                            && blocker
                                .waypoint
                                .is_some_and(|exit| !obstructed || exit != waypoint)
                            && blocker.infantry_step.is_some_and(|step| {
                                self.tick.saturating_sub(step.tick) <= 1
                                    && (f64::from(step.heading) - heading).abs() <= 45.0
                                    && step_to_waypoint > 1.5 * step.speed
                            })
                    })
                    && self.detour_driver(id, OVERTAKE_REJOIN + usize::from(!obstructed), true)
                {
                    // Pass slower infantry before committing to both tiles of the curve.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if obstructed
                    && unit.drive.blocked_follow == Some(waypoint)
                    && let Some(leader) = self.units.iter().flatten().find(|leader| {
                        leader.owner == unit.owner
                            && leader.tile() == waypoint
                            && leader.drive.blocked_curve.is_some()
                    })
                {
                    if (leader.drive.heading - heading).abs() > 45.0
                        && [leader.x, leader.y] != leader.motion_origin[..2]
                        && self.detour_driver(id, 1, false)
                    {
                        // A crossing vehicle just stopped to plan its curve.
                        // Check for a local detour while its exit is blocked.
                        continue;
                    }
                    // A leader paused before its next curve keeps its place
                    // in the queue while waiting for the path ahead to clear.
                    return false;
                }
                if curve_candidate.is_none()
                    && obstructed
                    && unit.drive.started
                    && unit.drive.heading == heading
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && blocker.tile() == waypoint
                            && blocker.drive.started
                            && blocker.destination.is_none()
                            && (blocker.drive.heading - heading).abs() == 180.0
                            && ((step_to_waypoint > 0.0 && blocker.next_repath == self.tick + 1)
                                || unit.drive.blocked_follow == Some(waypoint))
                    })
                {
                    // An oncoming driver still occupies the tile while its
                    // replacement order is waiting to plan a new waypoint.
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_follow = Some(waypoint);
                    return false;
                }
                if obstructed
                    && unit.drive.blocked_turn == Some(waypoint)
                    && unit.drive.heading == heading
                    && unit.drive.carry > 0.0
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && self.rules[blocker.rule].object_type == INFANTRY
                                && blocker.tile() == waypoint
                                && blocker.waypoint.is_none()
                                && self.tick >= blocker.next_waypoint
                                && (blocker.pending_deploy.is_some() || blocker.deployed)
                        })
                    && self.detour_driver(id, 1, false)
                {
                    // A deployed soldier holds its tile even when other
                    // infantry are moving through it.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                let waiting_for_infantry = obstructed
                    && unit.drive.started
                    && unit.drive.carry > 0.0
                    && (heading != unit.drive.heading
                        || unit.drive.blocked_turn == Some(waypoint)
                        || unit.order.kind == OrderType::AttackMove)
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && blocker.jump.is_none()
                            && (blocker.tile() == waypoint
                                || blocker.reserved_waypoint() == Some(waypoint))
                            && blocker.infantry_step.is_some_and(|step| {
                                self.tick.saturating_sub(step.tick)
                                    <= combat::INFANTRY_WAYPOINT_SETTLE_TICKS
                                    && ((f64::from(step.heading) - heading).abs() == 180.0
                                        || unit.drive.blocked_turn == Some(waypoint)
                                        || self.rules[unit.rule].harvester
                                            && blocker.waypoint == Some(waypoint)
                                            && (135.0..=225.0).contains(
                                                &(f64::from(step.heading) - heading).abs(),
                                            )
                                        || starting_with_momentum
                                            && unit.order.kind == OrderType::AttackMove
                                            && heading != unit.drive.heading
                                            && blocker.waypoint == Some(waypoint)
                                            && f64::from(step.heading) == heading
                                        || (unit.order.kind == OrderType::AttackMove
                                            || self.rules[unit.rule].harvester)
                                            && heading != unit.drive.heading
                                            && step_to_waypoint > 0.0
                                            && blocker.tile() == waypoint
                                            && (f64::from(step.heading) == heading
                                                && unit.path.get(1).is_some_and(|&exit| {
                                                    blocker.reserved_waypoint() == Some(exit)
                                                })
                                                || f64::from(step.heading) == unit.drive.heading
                                                    && blocker
                                                        .waypoint
                                                        .is_some_and(|exit| exit != waypoint)))
                            })
                    });
                if let Some(next) = curve_candidate
                    && obstructed
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && blocker.drive.blocked_follow == Some(next)
                                && !blocker.drive.travelling_to_waypoint()
                                && (starting_with_momentum
                                    && self.drive_obstructed_or_reserved(id, next)
                                    || step_to_waypoint > 0.0
                                        && blocker.drive.waiting_to_retry(self.tick))
                        })
                    && self.detour_driver(id, 1, false)
                {
                    // Route around stopped traffic before committing to
                    // both tiles of the curve.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if let Some(next) = curve_candidate
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && ((blocker.drive.travelling_to_waypoint()
                                && (blocker.tile() == waypoint
                                    || blocker.tile() == next
                                    || blocker.drive.reserves(waypoint)
                                    || blocker.drive.reserves(next)))
                                || (blocker.tile() == waypoint
                                    && blocker.drive.started
                                    && !blocker.path.is_empty()
                                    && (blocker.drive.heading - heading).abs() == 180.0)
                                || (obstructed
                                    && blocker.reserved_waypoint() == Some(waypoint)
                                    && blocker.jump.is_none()
                                    && blocker.infantry_step.is_some_and(|step| {
                                        self.tick.saturating_sub(step.tick) <= 1
                                            && (f64::from(step.heading) - heading).abs() <= 45.0
                                            && step_to_waypoint <= 1.5 * step.speed
                                    })))
                    })
                {
                    // Both tiles of the curve must clear before it can start.
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_curve = Some(waypoint);
                    return false;
                }
                let reserving_driver = self.units.iter().flatten().find(|blocker| {
                    blocker.owner == unit.owner && blocker.drive.reserves_while_moving(waypoint)
                });
                let has_reserving_driver = reserving_driver.is_some();
                let turning_toward_reserved_tile = matches!(
                    unit.order.kind,
                    OrderType::Attack | OrderType::ForceAttack | OrderType::AttackMove
                ) && unit.drive.started
                    && unit.drive.carry > 0.0
                    && unit.drive.heading != heading
                    && has_reserving_driver;
                if unit.drive.started
                    && !turning_toward_reserved_tile
                    && let Some(leader) = reserving_driver
                {
                    let step =
                        (unit.x - unit.motion_origin[0]).hypot(unit.y - unit.motion_origin[1]);
                    let waits_for_leader = (leader.tile() == waypoint
                        && unit.drive.heading == heading
                        && leader.drive.heading == heading
                        && step * LEPTONS_PER_TILE <= leader.drive.speed.floor() * 1.5)
                        || (step > 0.0
                            && heading == unit.drive.heading
                            && matches!(
                                unit.order.kind,
                                OrderType::Attack | OrderType::ForceAttack
                            )
                            && leader.order.kind == unit.order.kind
                            && leader.order.target == unit.order.target
                            && leader.drive.waypoint() == Some(waypoint))
                        || (curve_candidate.is_none()
                            && heading == unit.drive.heading
                            && (leader.drive.heading - heading).abs() >= 45.0
                            && (step > 0.0
                                || (unit.drive.carry > 0.0
                                    && (unit.order.kind == OrderType::AttackMove
                                        || handoff_step > 0.0
                                            && unit.order.kind == OrderType::Attack
                                            && leader.order.kind == unit.order.kind
                                            && leader.order.target == unit.order.target)
                                    && leader.drive.waypoint() == Some(waypoint))));
                    if curve_candidate.is_none()
                        && unit.drive.blocked_follow != Some(waypoint)
                        && heading == unit.drive.heading
                        && (leader.drive.heading - heading).abs() <= 45.0
                        && leader.drive.leg.as_ref().is_some_and(|leg| {
                            ((!obstructed && leg.reserved_corner == Some(waypoint))
                                || leg.destination == waypoint
                                    && (leader.tile() == waypoint
                                        || !obstructed
                                            && unit.order.kind == OrderType::AttackMove
                                            && leader.order.kind == unit.order.kind
                                            && leg.turned_at_start
                                            && leg.travelled == leg.last_step))
                                && step * LEPTONS_PER_TILE > 1.5 * leg.last_step
                        })
                        && self.detour_driver(id, OVERTAKE_REJOIN, true)
                    {
                        // Pass a slower vehicle that is still entering the
                        // waypoint, including on a curve through it.
                        continue;
                    }
                    if waits_for_leader {
                        // The leader is still settling into this tile. Keep
                        // waiting while it starts the next leg out of it.
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .blocked_follow = Some(waypoint);
                    }
                    return false;
                }
                // A pursuit turns toward its initial waypoint before checking
                // the tile for other units and planning a detour around them.
                let departing_driver = obstructed
                    .then(|| self.departing_friendly_driver(unit.owner, waypoint))
                    .flatten();
                if departing_driver.is_some_and(|leader| {
                    leader.drive.continuing_waypoint()
                        && (leader.drive.heading - heading).abs() > 45.0
                }) && unit.factory_departure.is_some_and(|departure| {
                    departure.ramp.is_none()
                        && self
                            .map
                            .index(unit.tile())
                            .and_then(|index| self.occupied[index])
                            == Some(departure.factory)
                }) {
                    // A vehicle leaving the ramp yields to crossing traffic
                    // on the first tile of its rally route.
                    return false;
                }
                if curve_candidate.is_some()
                    && departing_driver.is_some_and(|leader| {
                        unit.factory_departure
                            .is_some_and(|departure| departure.ramp.is_none())
                            || leader.drive.leg.as_ref().is_some_and(|leg| {
                                leg.turning_before_move
                                    && (leader.drive.heading - heading).abs() <= 45.0
                            })
                    })
                {
                    // Keep the selected curve while the vehicle ahead is
                    // turning out of it.
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_curve = Some(waypoint);
                    return false;
                }
                let leader_turning =
                    departing_driver.is_some_and(|driver| !driver.drive.travelling_to_waypoint());
                if leader_turning
                    && departing_driver.is_some_and(|leader| leader.drive.continuing_waypoint())
                    && step_to_waypoint > 0.0
                    && unit.drive.heading == heading
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && unit.path.len() > 1
                    && unit.path.back() == Some(&goal)
                    && self.general.close_enough.is_some_and(|distance| {
                        unit.tile().distance_squared(goal) as f64 > distance * distance
                    })
                    && unit
                        .path
                        .iter()
                        .any(|&tile| !self.drive_obstructed(id, tile))
                    && unit
                        .path
                        .iter()
                        .all(|&tile| self.drive_obstructed_or_reserved(id, tile))
                    && self.relocate_blocked_driver(id, goal, 0)
                {
                    // A moving reservation can close the last open waypoint
                    // while the vehicle at the front of the queue turns.
                    return false;
                }
                let unit = self.unit(id).expect("existing driver");
                let departing_driver = obstructed
                    .then(|| self.departing_friendly_driver(unit.owner, waypoint))
                    .flatten();
                let vehicle_step = step_to_waypoint.max(handoff_step) * LEPTONS_PER_TILE;
                let just_finished_blocked_turn = unit.drive.blocked_turn == Some(waypoint)
                    && blocked_plan == Some((waypoint, self.tick))
                    && unit.drive.carry > 0.0;
                if curve_candidate.is_none()
                    && unit.drive.started
                    && unit.drive.heading == heading
                    && unit.drive.speed > 0.0
                    && (vehicle_step > 0.0
                        || completed_without_motion && unit.drive.carry > 0.0
                        || just_finished_blocked_turn)
                    && unit.drive.blocked_follow != Some(waypoint)
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, leader)| {
                            leader.owner == unit.owner
                                && leader.tile() == waypoint
                                && leader.order.kind == unit.order.kind
                                && leader.order.target == unit.order.target
                                && leader.drive.leg.is_none()
                                // Replanning toward the same last known tile
                                // leaves a straight queue behind the leader.
                                && !(unit.pursuing_last_target
                                    && leader.pursuing_last_target
                                    && leader.drive.heading == heading
                                    && leader.path.front() == unit.path.get(1))
                                && (leader.drive.blocked_follow.is_some_and(|exit| {
                                    !just_finished_blocked_turn
                                        && unit.path.get(1) == Some(&exit)
                                        && !self.planning_behind_departing_driver(id, leader, exit)
                                }) || leader.drive.waiting_on_curve()
                                    && unit.path.get(1).is_some_and(|&next| {
                                        self.drive_obstructed_or_reserved(id, next)
                                    }))
                        })
                {
                    if self.detour_driver(id, 1, false) {
                        continue;
                    }
                    // A moving pursuer first tries to pass a waiting vehicle.
                    // If the detour fails, retry after a planning wait.
                    let drive = &mut self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive;
                    drive.blocked_follow = Some(waypoint);
                    drive.traffic_retry_at = self.tick + PLANNING_RETRY_TICKS + 1;
                    drive.speed = 0.0;
                    return false;
                }
                if unit.order.kind == OrderType::AttackMove
                    && unit.drive.heading == heading
                    && step_to_waypoint > 0.0
                    && let Some(leader) = departing_driver.filter(|leader| {
                        leader.order.kind == unit.order.kind
                            && leader.order.target == unit.order.target
                            && leader.drive.waiting_to_follow()
                            && !leader.drive.travelling_to_waypoint()
                            && (leader.drive.heading != heading
                                && leader.path.front() != unit.path.get(1)
                                || leader.drive.blocked_turn.is_none()
                                    && leader.drive.blocked_follow == unit.path.get(1).copied())
                    })
                {
                    let passing_a_turned_leader = leader.drive.blocked_turn.is_some()
                        && leader.drive.blocked_turn == leader.drive.blocked_follow
                        && (leader.drive.heading - heading).abs() <= 45.0
                        && leader.path.front() != unit.path.get(1);
                    let leader_waiting_to_resume = leader.drive.heading == heading
                        && leader.drive.speed == 0.0
                        && leader.drive.carry > 0.0
                        && leader.path.front() == unit.path.get(1);
                    let overtake = passing_a_turned_leader || leader_waiting_to_resume;
                    let rejoin = if overtake { OVERTAKE_REJOIN } else { 1 };
                    if self.detour_driver(id, rejoin, overtake) {
                        continue;
                    }
                    if overtake {
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .blocked_follow = Some(waypoint);
                        return false;
                    }
                    let unit = self.unit(id).expect("existing driver");
                    if unit.path.back() != Some(&goal)
                        && unit.path.len() > 1
                        && self.general.close_enough.is_some_and(|distance| {
                            unit.tile().distance_squared(goal) as f64 > distance * distance
                        })
                        && unit
                            .path
                            .iter()
                            .all(|&tile| self.drive_obstructed_or_reserved(id, tile))
                        && self.replan_blocked_route(id, goal)
                    {
                        return false;
                    }
                    if curve_candidate.is_none()
                        && self
                            .unit(id)
                            .expect("existing driver")
                            .path
                            .iter()
                            .skip(1)
                            .any(|&tile| !self.drive_obstructed_or_reserved(id, tile))
                    {
                        // A failed pass waits before trying to plan again.
                        let drive = &mut self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive;
                        drive.blocked_follow = Some(waypoint);
                        drive.traffic_retry_at = self.tick + PLANNING_RETRY_TICKS + 1;
                        return false;
                    }
                }
                let unit = self.unit(id).expect("existing driver");
                let departing_driver = obstructed
                    .then(|| self.departing_friendly_driver(unit.owner, waypoint))
                    .flatten();
                let waiting_pursuit_leader = departing_driver.is_some_and(|leader| {
                    matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                        && leader.order.kind == unit.order.kind
                        && leader.order.target == unit.order.target
                        && leader.drive.blocked_follow.is_some_and(|exit| {
                            unit.path.get(1) == Some(&exit)
                                && self.units.iter().flatten().any(|next| {
                                    next.owner == unit.owner
                                        && next.tile() == exit
                                        && next.drive.turning_to_waypoint()
                                })
                        })
                });
                if curve_candidate.is_none()
                    && unit.drive.started
                    && unit.drive.heading == heading
                    && vehicle_step > 0.0
                    && unit.drive.blocked_follow != Some(waypoint)
                    && let Some(leader) = departing_driver.filter(|leader| {
                        (leader.drive.heading - heading).abs() <= 45.0
                            && (waiting_pursuit_leader
                                || leader_turning
                                || leader.drive.leg.as_ref().is_some_and(|leg| {
                                    // The first step may use only the distance
                                    // left over from the previous leg.
                                    let speed = if leg.curve.is_none()
                                        && leg.travelled == leg.last_step
                                        && (leader.drive.heading != heading
                                            && (leg.turned_at_start
                                                || unit.order.kind == OrderType::AttackMove
                                                    && leader.order.kind == unit.order.kind
                                                    && leader.order.target == unit.order.target
                                                    && vehicle_step
                                                        > leader.drive.terrain_adjusted_step())
                                            || unit.order.kind == OrderType::AttackMove
                                                && leader.order.kind == unit.order.kind
                                                && leader.order.target == unit.order.target
                                                && leg.resumed_after_following
                                                && unit.path.get(1) == Some(&leg.destination))
                                    {
                                        leg.last_step
                                    } else {
                                        leader.drive.terrain_adjusted_step()
                                    };
                                    leg.destination != waypoint && vehicle_step > 1.5 * speed
                                }))
                    })
                {
                    // A stalled driver can be passed by rejoining at the
                    // nearest open waypoint. Moving traffic needs more space.
                    let shares_pursuit =
                        matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                            && leader.order.kind == unit.order.kind
                            && leader.order.target == unit.order.target;
                    let stalled_pursuit = shares_pursuit
                        && step_to_waypoint > 0.0
                        && leader.drive.blocked_follow.is_some_and(|exit| {
                            unit.path.get(1) == Some(&exit)
                                && !self.drive_obstructed_or_reserved(id, exit)
                                && !self.planning_behind_departing_driver(id, leader, exit)
                                || leader_turning
                                    && leader.drive.blocked_turn.is_none()
                                    && leader.drive.heading != heading
                                    && unit.path.get(1) != Some(&exit)
                        });
                    let blocked_building_pursuit = shares_pursuit
                        && leader_turning
                        && self.drive_blocked_by_building(goal)
                        && leader.drive.blocked_follow.is_some()
                        && leader.drive.blocked_follow == unit.path.get(1).copied();
                    let stalled = waiting_pursuit_leader
                        || stalled_pursuit
                        || blocked_building_pursuit
                        || leader.drive.blocked_follow.is_some_and(|exit| {
                            leader.drive.blocked_curve.is_some()
                                || leader_turning
                                    && self.units.iter().flatten().any(|next| {
                                        next.owner == unit.owner
                                            && next.tile() == exit
                                            && (self.rules[next.rule].object_type == INFANTRY
                                                && next.reserved_waypoint() == Some(exit)
                                                || unit.order.kind == OrderType::Attack
                                                    && next.order.kind == leader.order.kind
                                                    && next.order.target == leader.order.target
                                                    && next.drive.waiting_to_follow()
                                                    && !next.drive.continuing_waypoint()
                                                || next.drive.travelling_to_waypoint()
                                                    && (next.drive.terrain_adjusted_step()
                                                        < leader.drive.terrain_adjusted_step()
                                                        || (next.drive.waypoint() == Some(exit)
                                                            && unit.path.get(2).is_some_and(
                                                                |&tile| {
                                                                    self.drive_obstructed(id, tile)
                                                                },
                                                            ))))
                                    })
                        });
                    let rejoin = if stalled { 1 } else { OVERTAKE_REJOIN };
                    let following_slower_traffic = unit.order.kind == OrderType::AttackMove
                        && leader.drive.travelling_to_waypoint()
                        && leader.drive.heading == heading;
                    if self.detour_driver(id, rejoin, !stalled) {
                        continue;
                    }
                    if blocked_building_pursuit {
                        let drive = &mut self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive;
                        drive.blocked_follow = Some(waypoint);
                        drive.traffic_retry_at = self.tick + PLANNING_RETRY_TICKS + 1;
                        return false;
                    }
                    let unit = self.unit(id).expect("existing driver");
                    if !stalled
                        && (following_slower_traffic
                            || leader_turning
                                && (shares_pursuit && unit.path.len() > OVERTAKE_REJOIN
                                    || unit
                                        .path
                                        .iter()
                                        .skip(OVERTAKE_REJOIN)
                                        .any(|&tile| !self.drive_obstructed_or_reserved(id, tile))))
                    {
                        // A failed pass keeps the route until the leader clears it.
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .blocked_follow = Some(waypoint);
                        return false;
                    }
                }
                let unit = self.unit(id).expect("existing driver");
                let departing_driver = obstructed
                    .then(|| self.departing_friendly_driver(unit.owner, waypoint))
                    .flatten();
                if !unit.drive.started
                    && unit.drive.heading == heading
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && departing_driver.is_some_and(|leader| {
                        let shared_pursuit = leader.order.kind == unit.order.kind
                            && leader.order.target == unit.order.target;
                        let pending_pursuit = leader.drive.cancel_for_attack
                            && leader.pending_movement_order.is_some_and(|(order, _)| {
                                order.kind == unit.order.kind && order.target == unit.order.target
                            });
                        let selected_exit = leader.drive.waypoint().or(leader.drive.blocked_turn);
                        shared_pursuit
                            && selected_exit.is_some_and(|exit| {
                                unit.path.get(1) == Some(&exit)
                                    || unit.drive.blocked_follow == Some(waypoint)
                                        && exit != unit.tile()
                                        && !leader.drive.waiting_for_planning_retry(exit, self.tick)
                            })
                            || pending_pursuit
                                && unit
                                    .path
                                    .get(1)
                                    .is_some_and(|exit| leader.path.front() == Some(exit))
                    })
                {
                    // A leader turning or changing exits during a shared
                    // pursuit still has its place in the column.
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_follow = Some(waypoint);
                    return false;
                }
                if unit.drive.blocked_turn == Some(waypoint)
                    && unit.drive.heading == heading
                    && unit.drive.carry > 0.0
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && departing_driver.is_some_and(|driver| driver.drive.waiting_to_follow())
                    && unit.path.len() >= 3
                    && unit.path.iter().take(3).all(|&point| {
                        self.units.iter().flatten().any(|blocker| {
                            blocker.owner == unit.owner
                                && blocker.tile() == point
                                && self.rules[blocker.rule].drive.is_some()
                                && !self.is_airborne(blocker)
                                && !blocker.drive.travelling_to_waypoint()
                        })
                    })
                    && self.detour_driver(id, 1, false)
                {
                    // An approaching driver that has finished its turn can
                    // rejoin beyond a queue of stationary vehicles.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                let departing_driver = obstructed
                    .then(|| self.departing_friendly_driver(unit.owner, waypoint))
                    .flatten();
                if let Some((leader, leader_step)) = departing_driver.map(|leader| {
                    let shared_leg = unit.order.kind == OrderType::AttackMove
                        && leader.order.kind == unit.order.kind
                        && leader.order.target == unit.order.target
                        && leader.path.front() == unit.path.get(1);
                    let first_step = leader.drive.leg.as_ref().filter(|leg| {
                        shared_leg
                            && leg.resumed_after_following
                            && leg.curve.is_none()
                            && leg.travelled == leg.last_step
                            && leg.last_step > 0.0
                    });
                    let speed = first_step
                        .map_or_else(|| leader.drive.terrain_adjusted_step(), |leg| leg.last_step);
                    (leader, speed)
                }) && unit.drive.started
                    && unit.drive.heading == heading
                    && (unit.drive.blocked_follow == Some(waypoint)
                        || leader.drive.blocked_follow.is_some()
                        || (starting_with_momentum
                            && vehicle_step == 0.0
                            && leader.drive.travelling_to_waypoint()
                            && (unit.drive.carry == 0.0 && leader.drive.heading == heading
                                // A stationary replacement keeps its place
                                // behind a leader turning through the shared route.
                                || unit.order.kind == OrderType::AttackMove
                                    && leader.order.kind == unit.order.kind
                                    && leader.order.target == unit.order.target
                                    && leader.path.front() == Some(&waypoint)
                                    && leader.drive.leg.as_ref().is_some_and(|leg| {
                                        leg.curve.is_some()
                                            && unit.path.get(1) == Some(&leg.destination)
                                    })))
                        || (!leader_turning
                            && ((step_to_waypoint == 0.0
                                && unit.drive.carry > 0.0
                                && (leader.drive.heading == heading || completed_without_motion)
                                && (vehicle_step == 0.0 || vehicle_step > leader_step))
                                || (leader.drive.heading == heading
                                    && step_to_waypoint * LEPTONS_PER_TILE > leader_step
                                    && step_to_waypoint * LEPTONS_PER_TILE <= 1.5 * leader_step)
                                || (leader.drive.waypoint() != Some(waypoint)
                                    && leader.drive.heading != heading
                                    && vehicle_step > 0.0
                                    && (vehicle_step <= leader_step
                                        || unit.order.kind == OrderType::AttackMove
                                            && (leader.drive.heading - heading).abs() <= 45.0
                                            && vehicle_step <= 1.5 * leader_step
                                        || unit.order.kind == OrderType::Attack
                                            && leader.order.kind == unit.order.kind
                                            && leader.order.target == unit.order.target
                                            && (leader.drive.heading - heading).abs() > 45.0))))
                        || (leader_turning
                            && (unit.path.len() <= OVERTAKE_REJOIN
                                || (leader.drive.heading - heading).abs() > 45.0
                                || leader.drive.waypoint().is_some_and(|exit| {
                                    heading_to(
                                        f64::from(exit.x - waypoint.x),
                                        f64::from(exit.y - waypoint.y),
                                    ) == heading
                                }))))
                {
                    let crossing_pursuit = unit.order.kind == OrderType::Attack
                        && leader.order.kind == unit.order.kind
                        && leader.order.target == unit.order.target
                        && unit.drive.blocked_turn == Some(waypoint)
                        && unit.drive.blocked_follow != Some(waypoint)
                        && leader.drive.waiting_to_follow()
                        && (leader.drive.heading - heading).abs() >= 45.0
                        && leader.path.front() != unit.path.get(1);
                    let head_on_wait = (leader.drive.heading - heading).abs() == 180.0
                        && leader.drive.blocked_plan.is_some_and(|(tile, since)| {
                            tile == unit.tile() && self.tick - since > PLANNING_RETRY_TICKS
                        })
                        && blocked_plan
                            .is_some_and(|(_, since)| self.tick - since <= PLANNING_RETRY_TICKS);
                    let head_on_attack_move_wait =
                        head_on_wait && unit.order.kind == OrderType::AttackMove;
                    let turned_into_queue = unit.drive.blocked_turn == Some(waypoint)
                        && blocked_plan == Some((waypoint, self.tick))
                        && !leader.drive.travelling_to_waypoint();
                    let crossing_queue = turned_into_queue
                        && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                        && leader.drive.waiting_to_follow()
                        && leader.path.front() != unit.path.get(1)
                        && unit
                            .path
                            .get(1)
                            .is_some_and(|&next| self.drive_obstructed_or_reserved(id, next));
                    let leader_started_pushing = unit.order.kind == OrderType::AttackMove
                        && unit.drive.blocked_follow == Some(waypoint)
                        && leader.drive.pushing_blocker()
                        && leader
                            .drive
                            .blocked_plan
                            .is_some_and(|(_, since)| since == self.tick);
                    if (leader.drive.waiting_to_retry(self.tick) || leader.drive.pushing_blocker())
                        && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                        && self.general.close_enough.is_some_and(|distance| {
                            unit.tile().distance_squared(goal) as f64 <= distance * distance
                        })
                        && unit
                            .path
                            .iter()
                            .skip(1)
                            .all(|&tile| self.drive_obstructed(id, tile))
                    {
                        // The queue has stopped and every remaining waypoint
                        // is occupied, so this tile can end the move.
                        return true;
                    }
                    if ((step_to_waypoint > 0.0 || turned_into_queue)
                        && leader
                            .drive
                            .blocked_follow
                            .as_ref()
                            .is_some_and(|exit| leader.path.front() == Some(exit))
                        || leader.drive.pushed_blocker.is_some())
                        && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                        && unit.path.back() == Some(&goal)
                        && self.general.close_enough.is_some_and(|distance| {
                            unit.tile().distance_squared(goal) as f64 > distance * distance
                        })
                        && unit
                            .path
                            .iter()
                            .all(|&tile| self.drive_obstructed(id, tile))
                        && self.relocate_blocked_driver(id, goal, 0)
                    {
                        // A stopped column can occupy every remaining waypoint.
                        return false;
                    }
                    if crossing_queue || leader_started_pushing || head_on_attack_move_wait {
                        if self.detour_driver(id, 1, false) {
                            continue;
                        }
                        // Retry a failed detour around stationary traffic
                        // after the planning delay, even if the tile clears.
                        let drive = &mut self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive;
                        drive.blocked_follow = Some(waypoint);
                        drive.traffic_retry_at = self.tick + PLANNING_RETRY_TICKS + 1;
                        return false;
                    }
                    if (crossing_pursuit || head_on_wait) && self.detour_driver(id, 1, false) {
                        continue;
                    }
                    // Wait for a turning leader when there is no safe pass.
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_follow = Some(waypoint);
                    return false;
                }
                // Start the turn while the friendly vehicle ahead is still
                // clearing the waypoint. The unused step survives the turn.
                let pursuit_turn = obstructed
                    && unit.drive.started
                    && !self.drive_blocked_by_building(waypoint)
                    && (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                        || (unit.order.kind == OrderType::GuardArea && unit.auto_target.is_some()));
                let move_turn = obstructed
                    && unit.drive.started
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && (unit.path.back() != Some(&goal)
                        || self.units.iter().flatten().any(|blocker| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && (self.rules[blocker.rule].drive.is_some()
                                    || self.rules[blocker.rule].object_type == INFANTRY
                                        && can_step_aside(blocker))
                                && !self.is_airborne(blocker)
                                && !blocker.drive.continuing_waypoint()
                        }))
                    && !self.drive_blocked_by_building(waypoint);
                let waiting_after_head_on_pass = unit.drive.blocked_follow == Some(waypoint)
                    && unit.drive.traffic_retry_at != 0
                    && unit.drive.speed == 0.0;
                if obstructed
                    && unit.order.kind == OrderType::AttackMove
                    && (step_to_waypoint > 0.0 || waiting_after_head_on_pass)
                    && heading == unit.drive.heading
                    && curve_candidate.is_none()
                    && let Some((_, blocker)) = self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .filter(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && self.rules[blocker.rule].object_type == INFANTRY
                        })
                {
                    if blocker
                        .waiting_for_waypoint
                        .is_some_and(|(exit, _)| exit == unit.tile())
                    {
                        // Both units need each other's tile. Keep waiting
                        // after the first attempt to pass fails.
                        if !waiting_after_head_on_pass && self.detour_driver(id, 1, false) {
                            continue;
                        }
                        if !waiting_after_head_on_pass {
                            let drive = &mut self.units[id as usize]
                                .as_mut()
                                .expect("existing driver")
                                .drive;
                            drive.blocked_follow = Some(waypoint);
                            drive.traffic_retry_at = self.tick + PLANNING_RETRY_TICKS + 1;
                            drive.speed = 0.0;
                        }
                        return false;
                    }
                    if waiting_after_head_on_pass
                        && blocker.waypoint.is_none()
                        && blocker.path.is_empty()
                        && self.detour_driver(id, 1, false)
                    {
                        // The infantry stopped planning but still occupies
                        // the tile. Search for a way around it again.
                        continue;
                    }
                }
                let unit = self.unit(id).expect("existing driver");
                let departing_driver = obstructed
                    .then(|| self.departing_friendly_driver(unit.owner, waypoint))
                    .flatten();
                let waiting_behind_infantry = obstructed
                    && unit.drive.started
                    && unit.drive.carry > 0.0
                    && curve_candidate.is_none()
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && blocker.tile() == waypoint
                            && self.rules[blocker.rule].object_type == INFANTRY
                            && blocker.jump.is_none()
                            && unit.path.get(1).is_some_and(|&exit| {
                                blocker.waiting_for_waypoint.is_some_and(|(tile, _)| {
                                    tile == exit
                                        || (tile == unit.tile()
                                            && unit.drive.blocked_turn != Some(waypoint))
                                }) || (blocker.path.front() == Some(&exit)
                                    && self.units.iter().flatten().any(|oncoming| {
                                        oncoming.owner == unit.owner
                                            && oncoming.tile() == exit
                                            && self.rules[oncoming.rule].drive.is_some()
                                            && oncoming.path.front() == Some(&waypoint)
                                    }))
                            })
                    });
                if waiting_behind_infantry
                    && heading == unit.drive.heading
                    && unit.drive.pushed_blocker.is_none()
                    && let Some(blocker) = self.first_idle_infantry_blocker(id, waypoint)
                {
                    let current = unit.tile();
                    if self.detour_driver(id, 1, false) {
                        continue;
                    }
                    // Infantry can share a tile. The first occupant can step
                    // aside even while another soldier is planning a move.
                    let direction = Point::new(waypoint.x - current.x, waypoint.y - current.y);
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .pushed_blocker = Some(blocker);
                    self.request_move_aside(
                        blocker,
                        direction,
                        self.tick + Tick::from(blocker < id),
                    );
                    return false;
                }
                let unit = self.unit(id).expect("existing driver");
                let turning_at_blocked_waypoint = turning_toward_reserved_tile
                    || (unit.drive.blocked_turn == Some(waypoint)
                        || (departing_driver.is_some() || pursuit_turn || move_turn)
                            && unit.drive.carry > 0.0
                        || pursuit_turn && unit.pursuing_last_target && unit.drive.speed == 0.0)
                        && unit.drive.heading != heading;
                let replanned_pursuit = !unit.drive.route_blockers.is_empty()
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack);
                let restarting_turn_in_place = (starting_with_momentum || replanned_pursuit)
                    && matches!(
                        unit.order.kind,
                        OrderType::AttackMove | OrderType::Attack | OrderType::ForceAttack
                    )
                    && unit.drive.speed == 0.0
                    && unit.drive.carry == 0.0
                    && step_to_waypoint == 0.0;
                let begins_turn_from_rest = (!unit.drive.started || restarting_turn_in_place)
                    && unit.drive.heading != heading
                    && obstructed
                    && self.rules[unit.rule]
                        .drive
                        .as_ref()
                        .is_some_and(|rules| rules.turn_rate > 0.0)
                    && !self.drive_blocked_by_building(waypoint);
                let turning_from_rest = begins_turn_from_rest
                    && (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                        || self.units.iter().flatten().any(|blocker| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && blocker.jump.is_none()
                                && !self.is_airborne(blocker)
                                && (self.rules[blocker.rule].drive.is_some()
                                    || self.rules[blocker.rule].object_type == INFANTRY)
                        }));
                let waiting_after_turn = unit.drive.blocked_turn == Some(waypoint);
                let pursuit_waiting_on_infantry = obstructed
                    && !unit.drive.started
                    && (waiting_after_turn || unit.drive.heading == heading)
                    && unit.drive.speed == 0.0
                    && unit.drive.carry == 0.0
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            let starting_pursuit = blocker.tile() == waypoint
                                && blocker.destination.is_none()
                                && blocker.next_repath == self.tick + 1
                                && matches!(
                                    blocker.order.kind,
                                    OrderType::Attack | OrderType::ForceAttack
                                );
                            blocker.owner == unit.owner
                                && (blocker.waypoint.is_some() || starting_pursuit)
                                && (waiting_after_turn
                                    || blocker.tile() == waypoint
                                        && blocker.waypoint.is_some_and(|exit| exit != waypoint))
                                && blocker.waiting_for_waypoint.is_none()
                                && blocker.infantry_step.is_some_and(|step| {
                                    self.tick.saturating_sub(step.tick)
                                        <= combat::INFANTRY_WAYPOINT_SETTLE_TICKS
                                })
                        });
                let waiting_for_crossing_infantry = obstructed
                    && !unit.drive.started
                    && (begins_turn_from_rest || waiting_after_turn)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && (blocker.tile() == waypoint
                                    || begins_turn_from_rest
                                        && blocker.reserved_waypoint() == Some(waypoint))
                                && blocker.infantry_step.is_some_and(|step| {
                                    self.tick.saturating_sub(step.tick)
                                        <= combat::INFANTRY_WAYPOINT_SETTLE_TICKS
                                })
                                && !blocker.path.is_empty()
                        });
                let pursuit_leader_replanning = obstructed
                    && unit.drive.blocked_follow == Some(waypoint)
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self.units.iter().flatten().any(|leader| {
                        leader.owner == unit.owner
                            && leader.tile() == waypoint
                            && leader.order.kind == unit.order.kind
                            && leader.order.target == unit.order.target
                            && leader.destination.is_none()
                            && leader.path.is_empty()
                            && leader.drive.carry > 0.0
                            && self.tick <= leader.next_repath
                    });
                let waiting_for_friendly_driver = pursuit_leader_replanning
                    || unit.drive.blocked_turn == Some(waypoint)
                        && (departing_driver.is_some()
                            || obstructed
                                && self.units.iter().flatten().any(|blocker| {
                                    blocker.owner == unit.owner
                                        && blocker.tile() == waypoint
                                        && self.rules[blocker.rule].drive.is_some()
                                        && (blocker.drive.heading == heading
                                            && blocker.path.front().is_some()
                                            && (blocker.path.front() == unit.path.get(1)
                                                || blocker.drive.selecting_relocation
                                                    && blocker.order.kind == unit.order.kind)
                                            || unit.order.kind == OrderType::Attack
                                                && blocker.order.kind == unit.order.kind
                                                && blocker.order.target == unit.order.target
                                                && blocker.path.is_empty()
                                                && blocker.destination.is_none()
                                                && blocker.drive.carry > 0.0
                                                && [blocker.x, blocker.y]
                                                    != blocker.motion_origin[..2])
                                }))
                    || !unit.drive.started
                        && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                        && unit.drive.heading == heading
                        && (has_reserving_driver
                            || departing_driver.is_some_and(|driver| {
                                driver.drive.travelling_to_waypoint()
                                    || (unit.drive.speed_penalty
                                        && driver.order.kind == unit.order.kind
                                        && driver.order.target == unit.order.target
                                        && driver.drive.turning_to_waypoint())
                                    || (driver.drive.carry > 0.0
                                        && driver.order.kind == OrderType::Attack
                                        && driver.order.target == unit.order.target
                                        && driver.drive.preparing_waypoint())
                            })
                            || obstructed
                                && self.units.iter().flatten().any(|blocker| {
                                    blocker.owner == unit.owner
                                        && blocker.tile() == waypoint
                                        && blocker.order.kind == OrderType::Attack
                                        && blocker.order.target == unit.order.target
                                        && (blocker.drive.carry > 0.0
                                            && self.tick <= blocker.next_repath
                                            || (unit.drive.speed_penalty
                                                || unit
                                                    .drive
                                                    .pursuit_goal_before_relocation
                                                    .is_some())
                                                && blocker.path.front() == unit.path.get(1)
                                                && blocker.drive.blocked_plan.is_some_and(
                                                    |(tile, _)| blocker.path.front() == Some(&tile),
                                                ))
                                }))
                    || !unit.drive.started
                        && matches!(
                            unit.order.kind,
                            OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                        )
                        && (has_reserving_driver || departing_driver.is_some());
                if waiting_after_turn
                    && !unit.drive.started
                    && unit.drive.heading == heading
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && departing_driver.is_some_and(|leader| {
                        leader.drive.waiting_to_follow()
                            && leader.path.front() != unit.path.get(1)
                            && (leader.factory_departure.is_some()
                                || leader.drive.leg.is_none() && leader.drive.heading != heading)
                    })
                    && self.detour_driver(id, 1, false)
                {
                    // A vehicle stopped across the route remains an obstacle
                    // after its arrival leg ends.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if waiting_after_turn
                    && obstructed
                    && !unit.drive.started
                    && unit.drive.heading == heading
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self
                        .departing_friendly_driver(unit.owner, waypoint)
                        .is_some_and(|leader| {
                            let observed_tick =
                                self.tick - Tick::from(leader.update_order > unit.update_order);
                            leader.order.kind == unit.order.kind
                                && leader.order.target == unit.order.target
                                && leader.drive.leg.is_none()
                                && leader.drive.blocked_follow.is_some_and(|exit| {
                                    leader.drive.waiting_for_planning_retry(exit, observed_tick)
                                })
                        })
                {
                    if self.detour_driver(id, 1, false) {
                        continue;
                    }
                    // A leader that has waited long enough is a blocker. Retry
                    // after the planning wait even if its tile clears sooner.
                    let drive = &mut self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive;
                    drive.traffic_retry_at = self.tick + PLANNING_RETRY_TICKS + 1;
                    drive.speed = 0.0;
                    return false;
                }
                let unit = self.unit(id).expect("existing driver");
                if turning_at_blocked_waypoint
                    || turning_from_rest
                    || waiting_for_friendly_driver
                    || waiting_for_crossing_infantry
                    || pursuit_waiting_on_infantry
                    || waiting_behind_infantry
                    || waiting_for_infantry
                {
                    // A driver can turn toward an occupied waypoint and wait
                    // for traffic to clear before moving into it.
                    let turn_rate = self.rules[unit.rule]
                        .drive
                        .as_ref()
                        .expect("drive rules")
                        .turn_rate;
                    let unit = self.units[id as usize].as_mut().expect("existing driver");
                    if unit.drive.blocked_turn == Some(waypoint) {
                        unit.drive.turn_toward(heading, turn_rate);
                    } else if unit.drive.heading != heading
                        || (waiting_for_infantry && curve_candidate.is_none())
                    {
                        unit.drive.blocked_turn = Some(waypoint);
                        if unit.drive.started {
                            // The next waypoint has been selected even
                            // though traffic delays entering it.
                            unit.drive.speed_penalty = false;
                        }
                    }
                    if waiting_behind_infantry && unit.drive.heading == heading {
                        unit.drive.blocked_follow = Some(waypoint);
                    }
                    return false;
                }
                // A straight step can follow a unit moving out of the tile in
                // the same direction. At the waypoint, compare the distance
                // actually travelled, which can be less than a full step.
                // The first obstacle determines whether a shared tile can be entered.
                let following_unit = obstructed
                    && curve_candidate.is_none()
                    && unit.drive.started
                    && vehicle_step > 0.0
                    && heading == unit.drive.heading
                    && !self.drive_blocked_by_building(waypoint)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && (blocker.drive.heading == heading
                                    && blocker.drive.terrain_adjusted_step() >= vehicle_step
                                    && blocker.drive.travelling_to_waypoint()
                                    && blocker
                                        .drive
                                        .waypoint()
                                        .is_some_and(|exit| exit != waypoint)
                                    || step_to_waypoint > 0.0
                                        && blocker.waypoint.is_some_and(|exit| exit != waypoint)
                                        && blocker.infantry_step.is_some_and(|step| {
                                            self.tick.saturating_sub(step.tick) <= 1
                                                && f64::from(step.heading) == heading
                                                && step.speed >= step_to_waypoint
                                        }))
                        });
                let obstructed = obstructed && !following_unit;
                // A settled obstacle can end a move that is already
                // close enough and has no free waypoint to rejoin.
                if obstructed
                    && heading == unit.drive.heading
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && self.general.close_enough.is_some_and(|distance| {
                        unit.tile().distance_squared(goal) as f64 <= distance * distance
                    })
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.tile() == waypoint
                            && (can_step_aside(blocker)
                                || blocker.owner == unit.owner
                                    && blocker.order.kind == unit.order.kind
                                    && blocker.order.target == Some(OrderTarget::Tile(waypoint))
                                    && blocker.path.is_empty()
                                    && !blocker.drive.continuing_waypoint())
                    })
                    && unit
                        .path
                        .iter()
                        .skip(1)
                        .all(|&tile| self.drive_obstructed(id, tile))
                {
                    return true;
                }
                if let Some(next) = curve_candidate
                    && !obstructed
                    && unit.drive.blocked_curve == Some(waypoint)
                    && self.units.iter().flatten().any(|leader| {
                        leader.owner == unit.owner
                            && leader.tile() == next
                            && leader.order.kind == unit.order.kind
                            && leader.order.target == unit.order.target
                            && leader.drive.started
                            && !leader.drive.continuing_waypoint()
                            && leader.path.front().is_some_and(|&exit| {
                                (unit.order.kind == OrderType::AttackMove
                                    && unit.path.get(2) == Some(&exit)
                                    || matches!(
                                        unit.order.kind,
                                        OrderType::Attack | OrderType::ForceAttack
                                    ) && leader.drive.waiting_to_follow())
                                    && self.drive_obstructed_or_reserved(id, exit)
                            })
                    })
                {
                    // The leader has settled at the curve's exit and is
                    // waiting for its next tile to open.
                    return false;
                }
                if let Some(next) = curve_candidate
                    && !obstructed
                    && self.drive_obstructed(id, next)
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.tile() == next
                            && (can_step_aside(blocker)
                                || (step_to_waypoint > 0.0
                                    && blocker.owner == unit.owner
                                    && blocker.order.kind == OrderType::AttackMove
                                    && blocker.auto_target.is_some()
                                    && !blocker.drive.continuing_waypoint())
                                || (unit.drive.blocked_curve == Some(waypoint)
                                    && blocker.owner == unit.owner
                                    && matches!(
                                        blocker.order.kind,
                                        OrderType::Attack | OrderType::ForceAttack
                                    )
                                    && blocker.destination.is_none()
                                    && blocker.drive.leg.is_none())
                                || (blocker.owner == unit.owner
                                    && blocker.drive.started
                                    && blocker.drive.leg.is_none()
                                    && blocker.path.front().is_some_and(|&exit| {
                                        self.units.iter().flatten().any(|leader| {
                                            leader.drive.travelling_to_waypoint()
                                                && leader.drive.waypoint() == Some(exit)
                                        })
                                    })))
                    })
                {
                    // The curve reserves both waypoints. Detour when a
                    // vehicle stops in the corner or waits for a reservation.
                    if self.detour_driver(id, 2, false) {
                        continue;
                    }
                    let unit = self.unit(id).expect("existing driver");
                    if unit.drive.blocked_curve == Some(waypoint)
                        && unit.order.kind == OrderType::AttackMove
                        && unit.drive.carry > 0.0
                        && unit.path.get(2).is_some_and(|&tile| {
                            self.units.iter().flatten().any(|blocker| {
                                blocker.tile() == tile
                                    && self.rules[blocker.rule].object_type == INFANTRY
                                    && can_step_aside(blocker)
                            })
                        })
                        && self
                            .units
                            .iter()
                            .flatten()
                            .any(|blocker| blocker.tile() == next && can_step_aside(blocker))
                        && self.replan_drive(id, goal, Some(next))
                    {
                        // The front tile has cleared, but the stopped queue still
                        // prevents using the curve. Replan around its first blocker.
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .blocked_curve = None;
                        return false;
                    }
                    let unit = self.unit(id).expect("existing driver");
                    if let Some(distance) = self.general.close_enough
                        && unit
                            .path
                            .iter()
                            .skip(2)
                            .all(|&tile| self.drive_obstructed(id, tile))
                    {
                        if unit.tile().distance_squared(goal) as f64 <= distance * distance {
                            return true;
                        }
                        // A driver arriving at an open corner also needs to
                        // replan before entering it when the whole tail is blocked.
                        if (unit.drive.blocked_curve == Some(waypoint)
                            || (step_to_waypoint > 0.0
                                && self.units.iter().flatten().any(|blocker| {
                                    blocker.tile() == next && can_step_aside(blocker)
                                })))
                            && unit.path.back() == Some(&goal)
                            && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                            && self.relocate_blocked_driver(id, goal, 1)
                        {
                            return false;
                        }
                    }
                }
                let unit = self.unit(id).expect("existing driver");
                if obstructed
                    && unit.drive.blocked_curve == Some(waypoint)
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self
                        .drive_obstacles(id, unit, waypoint)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && blocker.order.kind == unit.order.kind
                                && blocker.order.target == unit.order.target
                                && blocker.destination.is_none()
                                && !blocker.drive.continuing_waypoint()
                        })
                    && self.detour_driver(id, 1, false)
                {
                    // The vehicle ahead has stopped to fire. Take a local
                    // detour around the front tile of the curve.
                    continue;
                }
                let unit = self.unit(id).expect("existing driver");
                if obstructed
                    && unit.drive.blocked_curve == Some(waypoint)
                    && self
                        .units
                        .iter()
                        .flatten()
                        .any(|blocker| blocker.tile() == waypoint && can_step_aside(blocker))
                    && self.replan_drive(id, goal, Some(waypoint))
                {
                    let unit = self.units[id as usize].as_mut().expect("existing driver");
                    unit.drive.blocked_curve = None;
                    unit.drive.blocked_turn = None;
                    unit.drive.pushed_blocker = None;
                    return false;
                }
                let unit = self.unit(id).expect("existing driver");
                if let Some(next) = curve_candidate
                    && (unit.drive.blocked_curve == Some(waypoint)
                        || (self.drive_obstructed(id, next)
                            && self.units.iter().flatten().any(|blocker| {
                                blocker.owner == unit.owner
                                    && blocker.tile() == next
                                    && (blocker
                                        .reserved_waypoint()
                                        .is_some_and(|exit| exit != next)
                                        || blocker.path.back().is_some_and(|exit| *exit != next))
                            }))
                        || obstructed
                            && self.units.iter().flatten().any(|blocker| {
                                blocker.owner == unit.owner
                                    && blocker.tile() == waypoint
                                    && blocker.waypoint.is_some_and(|exit| {
                                        (exit.x - waypoint.x).signum()
                                            == (waypoint.x - unit.tile().x).signum()
                                            && (exit.y - waypoint.y).signum()
                                                == (waypoint.y - unit.tile().y).signum()
                                    })
                            }))
                    && (obstructed || self.drive_obstructed(id, next))
                {
                    let head_on = obstructed
                        && unit.drive.blocked_curve == Some(waypoint)
                        && self.units.iter().flatten().any(|blocker| {
                            blocker.owner == unit.owner
                                && blocker.tile() == waypoint
                                && blocker
                                    .waiting_for_waypoint
                                    .is_some_and(|(tile, _)| tile == unit.tile())
                        });
                    if head_on && self.detour_driver(id, 1, false) {
                        // The two units need each other's tile. Keep the current
                        // momentum when the detour opens a new leg.
                        continue;
                    }
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing driver")
                        .drive
                        .blocked_curve = Some(waypoint);
                    return false;
                }
                if obstructed {
                    let stationary = unit.drive.speed == 0.0 && unit.drive.carry == 0.0;
                    if stationary
                        && heading == unit.drive.heading
                        && moving_infantry.is_some_and(|(tile, direction)| {
                            tile == waypoint
                                && (90.0..=270.0).contains(&(direction - heading).rem_euclid(360.0))
                        })
                    {
                        // Drivers from rest keep the waypoint while moving
                        // infantry crosses in the opposite direction.
                        return false;
                    }
                    let following_infantry = unit.drive.blocked_follow == Some(waypoint);
                    if following_infantry
                        && unit.order.kind == OrderType::AttackMove
                        && self
                            .drive_obstacles(id, unit, waypoint)
                            .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                            .is_some_and(|(_, blocker)| {
                                blocker.owner == unit.owner
                                    && blocker.tile() == waypoint
                                    && self.rules[blocker.rule].object_type == INFANTRY
                                    && self.tick == blocker.next_waypoint
                                    && blocker.waiting_for_waypoint.is_some()
                            })
                        && self.detour_driver(id, 1, false)
                    {
                        // An infantry unit that cannot leave the tile is
                        // already an obstacle on the tick its step settles.
                        continue;
                    }
                    let unit = self.unit(id).expect("existing driver");
                    if unit.order.kind == OrderType::AttackMove
                        && heading == unit.drive.heading
                        && (stationary || following_infantry)
                        && self
                            .drive_obstacles(id, unit, waypoint)
                            .any(|(_, blocker)| {
                                let settling =
                                    blocker.tile() == waypoint && self.tick < blocker.next_waypoint;
                                blocker.owner == unit.owner
                                    && self.rules[blocker.rule].object_type == INFANTRY
                                    && (stationary
                                        && (blocker.waypoint == Some(waypoint) || settling)
                                        || following_infantry
                                            && blocker.tile() == waypoint
                                            && self.tick <= blocker.next_waypoint
                                            && !blocker.path.is_empty())
                            })
                    {
                        // Keep waiting while the infantry settles onto the tile
                        // between movement steps.
                        return false;
                    }
                    if unit.drive.blocked_follow == Some(waypoint)
                        && self.units.iter().flatten().any(|leader| {
                            leader.owner == unit.owner
                                && leader.tile() == waypoint
                                && (leader.drive.started
                                    || unit.order.kind == OrderType::AttackMove
                                        && leader.order.kind == unit.order.kind
                                        && leader.order.target == unit.order.target
                                        && leader.drive.heading == heading
                                        && leader.drive.blocked_plan.is_some_and(|(tile, _)| {
                                            leader.path.front() == Some(&tile)
                                        }))
                                && leader.path.front().is_some_and(|exit| {
                                    Some(exit) == unit.path.get(1)
                                        || (unit.drive.blocked_turn == Some(waypoint)
                                            && *exit != unit.tile()
                                            && leader.drive.carry > 0.0
                                            && self.tick <= leader.next_repath)
                                })
                        })
                    {
                        // A leader retains its place in the column while
                        // planning the next step or waiting for it to open.
                        return false;
                    }
                    if unit.drive.started
                        && heading == unit.drive.heading
                        && let Some((speed, aligned)) =
                            self.units.iter().flatten().find_map(|blocker| {
                                let step = blocker.infantry_step?;
                                let aligned = (heading - f64::from(step.heading)).abs() <= 45.0;
                                let entering_waypoint = step_to_waypoint > 0.0
                                    && blocker.waypoint == Some(waypoint)
                                    && (blocker.tile() == waypoint
                                        || unit.order.kind == OrderType::AttackMove);
                                (blocker.owner == unit.owner
                                    && (blocker.tile() == waypoint
                                        || (aligned
                                            || entering_waypoint
                                            || unit.drive.blocked_follow == Some(waypoint))
                                            && blocker.reserved_waypoint() == Some(waypoint))
                                    && blocker.jump.is_none()
                                    && !blocker.path.is_empty()
                                    && self.tick.saturating_sub(step.tick) <= 2
                                    && (unit.drive.blocked_follow == Some(waypoint)
                                        || aligned
                                        || entering_waypoint
                                        || blocker.waypoint.is_some_and(|exit| exit != waypoint)))
                                .then_some((step.speed * LEPTONS_PER_TILE, aligned))
                            })
                    {
                        // Passing rejoins beyond the next five waypoints.
                        // Once waiting, keep the plan even if the leader turns.
                        if unit.drive.blocked_follow != Some(waypoint)
                            && aligned
                            && vehicle_step > 1.5 * speed
                            && self.detour_driver(id, OVERTAKE_REJOIN, true)
                        {
                            continue;
                        }
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .blocked_follow = Some(waypoint);
                        return false;
                    }
                    let pushed_blocker = unit.drive.pushed_blocker;
                    let selects_new_initial_waypoint = !unit.drive.started
                        && (unit.drive.blocked_turn == Some(waypoint)
                            || unit.order.kind == OrderType::AttackMove
                            || (heading == unit.drive.heading
                                && matches!(
                                    unit.order.kind,
                                    OrderType::Attack | OrderType::ForceAttack
                                )));
                    if self.drive_blocked_by_building(waypoint) && self.replan_drive(id, goal, None)
                    {
                        continue;
                    }
                    if pushed_blocker.is_some_and(|blocker| {
                        self.unit(blocker)
                            .is_some_and(|blocker| blocker.move_aside.is_some())
                    }) {
                        return false;
                    }
                    if !self.detour_driver(id, 1, false) {
                        let unit = self.unit(id).expect("existing driver");
                        let building_pursuit =
                            matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                                && matches!(unit.order.target, Some(OrderTarget::Unit(target))
                                if self.unit(target).is_some_and(|target| {
                                    self.rules[target.rule].object_type == BUILDING
                                }));
                        if (unit.drive.started || unit.drive.blocked_turn == Some(waypoint))
                            && heading == unit.drive.heading
                            && building_pursuit
                            && unit.path.len() > 1
                            && unit.path.back() == Some(&goal)
                            && self.drive_blocked_by_building(goal)
                        {
                            let all_waypoints_blocked = unit
                                .path
                                .iter()
                                .all(|&tile| self.drive_obstructed_or_reserved(id, tile));
                            if all_waypoints_blocked
                                || self
                                    .drive_obstacles(id, unit, waypoint)
                                    .any(|(_, blocker)| {
                                        blocker.owner == unit.owner
                                            && blocker.tile() == waypoint
                                            && blocker.path.is_empty()
                                            && blocker.waypoint.is_none()
                                            && !blocker.drive.continuing_waypoint()
                                            && !can_step_aside(blocker)
                                    })
                            {
                                self.units[id as usize]
                                    .as_mut()
                                    .expect("existing driver")
                                    .drive
                                    .replan_after_wait =
                                    Some(DriveReplan::BlockedBuildingApproach {
                                        avoid_old_path: all_waypoints_blocked,
                                    });
                                return false;
                            }
                        }
                        if starting_with_momentum
                            && unit.drive.carry == 0.0
                            && unit.drive.heading == heading
                            && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                            && matches!(unit.order.target, Some(OrderTarget::Unit(target))
                            if self.unit(target).is_some_and(|target| {
                                self.rules[target.rule].object_type == INFANTRY
                            }))
                            && self
                                .departing_friendly_driver(unit.owner, waypoint)
                                .is_none()
                            && self.replan_drive(id, goal, Some(waypoint))
                        {
                            // After a failed pass, keep the initial route's
                            // goal and plan around the specific obstruction.
                            return false;
                        }
                        let unit = self.unit(id).expect("existing driver");
                        let committed_waypoint = unit.drive.started
                            && (unit.drive.blocked_turn == Some(waypoint)
                                || blocked_after_completed_turn == Some(waypoint)
                                || unit.drive.carry > 0.0
                                    && (step_to_waypoint > 0.0 || completed_without_motion));
                        let retrying_blocked_waypoint = unit.drive.carry > 0.0
                            && unit
                                .drive
                                .blocked_since(waypoint)
                                .is_some_and(|since| since < self.tick);
                        let leader_still_starting = !unit.drive.started
                            && unit.drive.speed_penalty
                            && matches!(
                                unit.order.kind,
                                OrderType::Attack | OrderType::ForceAttack
                            )
                            && self
                                .drive_obstacles(id, unit, waypoint)
                                .any(|(_, blocker)| {
                                    blocker.owner == unit.owner
                                        && blocker.order.kind == unit.order.kind
                                        && blocker.order.target == unit.order.target
                                        && blocker.tile() == waypoint
                                        && blocker.path.front() == unit.path.get(1)
                                        && blocker.drive.blocked_plan.is_none()
                                        && !blocker.drive.continuing_waypoint()
                                        && blocker.next_repath + 1 == self.tick
                                });
                        if leader_still_starting
                            || ((unit.drive.started && unit.drive.blocked_turn.is_none()
                                || committed_waypoint
                                || !unit.drive.started
                                    && (unit.drive.blocked_turn == Some(waypoint)
                                        || unit.drive.pursuit_goal_before_relocation.is_some()))
                                && matches!(
                                    unit.order.kind,
                                    OrderType::Attack | OrderType::ForceAttack
                                )
                                && matches!(unit.order.target, Some(OrderTarget::Unit(target))
                                    if self.unit(target).is_some_and(|target| {
                                    let kind = self.rules[target.rule].object_type;
                                    kind == INFANTRY
                                        || kind == VEHICLE
                                            && (committed_waypoint
                                                || retrying_blocked_waypoint
                                                || unit.drive.speed_penalty && unit.drive.carry == 0.0)
                                        || kind == BUILDING
                                            && unit.drive.pursuit_goal_before_relocation.is_some()
                                }))
                                && self
                                    .drive_obstacles(id, unit, waypoint)
                                    .any(|(_, blocker)| {
                                        blocker.owner == unit.owner
                                            && (!committed_waypoint && can_step_aside(blocker)
                                                || blocker.order.kind == unit.order.kind
                                                    && blocker.order.target == unit.order.target
                                                    && blocker.tile() == waypoint
                                                    && blocker.destination.is_none()
                                                    && blocker.path.is_empty()
                                                    && blocker.drive.carry == 0.0)
                                    }))
                        {
                            // A failed local detour around an idle unit makes
                            // the pursuit replan around all traffic next tick.
                            self.units[id as usize]
                                .as_mut()
                                .expect("existing driver")
                                .drive
                                .replan_after_wait = Some(DriveReplan::StalledPursuit);
                            return false;
                        }
                        if heading == unit.drive.heading
                            && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                            && self.general.close_enough.is_some_and(|distance| {
                                unit.tile().distance_squared(goal) as f64 > distance * distance
                            })
                            && unit.path.len() > 1
                            && unit
                                .path
                                .iter()
                                .all(|&tile| self.drive_obstructed_or_reserved(id, tile))
                            && (unit.path.back() != Some(&goal)
                                && self.replan_blocked_route(id, goal)
                                || self.relocate_blocked_driver(id, goal, 0))
                        {
                            return false;
                        }
                        let unit = self.unit(id).expect("existing driver");
                        if matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                            && self.busy_friendly_driver_at(id, unit, waypoint)
                        {
                            // A busy friendly vehicle holds its tile while
                            // the blocked move waits before trying again.
                            let drive = &mut self.units[id as usize]
                                .as_mut()
                                .expect("existing driver")
                                .drive;
                            drive.traffic_retry_at = self.tick + PLANNING_RETRY_TICKS + 1;
                            drive.waiting_for_busy_waypoint = Some(waypoint);
                            return false;
                        }
                        if matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                            && unit.drive.started
                            && unit.drive.heading == heading
                            && unit.path.len() > 1
                            && unit.path.back() == Some(&goal)
                            && unit.path.iter().all(|&tile| {
                                self.units.iter().flatten().any(|blocker| {
                                    blocker.owner == unit.owner
                                        && blocker.tile() == tile
                                        && !self.is_airborne(blocker)
                                        && self.rules[blocker.rule].drive.is_some()
                                        && !blocker.drive.continuing_waypoint()
                                        && blocker.path.is_empty()
                                })
                            })
                            && self.relocate_blocked_pursuer(id, goal)
                        {
                            return false;
                        }
                        let unit = self.unit(id).expect("existing driver");
                        // A curved waypoint reserves two tiles. A settled obstruction
                        // requires a new route when the local detour cannot get around it.
                        if curve_candidate.is_some()
                            && self.units.iter().flatten().any(|other| {
                                other.tile() == waypoint
                                    && (can_step_aside(other)
                                        || building_pursuit
                                            && !self.drive_blocked_by_building(goal)
                                            && other.owner == unit.owner
                                            && self.rules[other.rule].object_type == INFANTRY
                                            && other.path.is_empty()
                                            && other.waypoint.is_none())
                            })
                            && self.replan_drive(id, goal, Some(waypoint))
                        {
                            // The new route selects its first waypoint on
                            // the next update. A follower still sees this
                            // driver preparing to leave its tile.
                            self.units[id as usize]
                                .as_mut()
                                .expect("existing driver")
                                .next_repath = self.tick + 1;
                            return false;
                        }
                        let unit = self.unit(id).expect("existing driver");
                        if building_pursuit
                            && !self.drive_blocked_by_building(goal)
                            && !unit.drive.route_blockers.is_empty()
                            && unit.drive.started
                            && heading == unit.drive.heading
                            && self
                                .drive_obstacles(id, unit, waypoint)
                                .any(|(_, blocker)| {
                                    blocker.owner == unit.owner
                                        && self.rules[blocker.rule].object_type == INFANTRY
                                        && blocker.tile() == waypoint
                                        && blocker.waypoint.is_none()
                                        && blocker.path.is_empty()
                                        && !can_step_aside(blocker)
                                })
                        {
                            self.units[id as usize]
                                .as_mut()
                                .expect("existing driver")
                                .drive
                                .replan_after_wait = Some(DriveReplan::WaitExpired);
                            return false;
                        }
                        if self
                            .unit(id)
                            .expect("existing driver")
                            .drive
                            .pushed_blocker
                            .is_none()
                        {
                            self.push_blocking_unit(id, waypoint);
                        }
                        return false;
                    }
                    if selects_new_initial_waypoint {
                        // Choosing a detour after the first waypoint has
                        // been selected ends its movement penalty.
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .speed_penalty = false;
                    }
                    continue;
                }
                let curve_end = curve_candidate.filter(|&next| !self.drive_obstructed(id, next));
                let curve = curve_end.map(|next| {
                    SteeringCurve::new(
                        (unit.x, unit.y),
                        (f64::from(waypoint.x), f64::from(waypoint.y)),
                        (f64::from(next.x), f64::from(next.y)),
                    )
                });
                let waypoint_count = 1 + usize::from(curve.is_some());
                let phase = match (unit.drive.started, unit.path.len() == waypoint_count) {
                    (false, true) => DrivePhase::Single,
                    (true, true) => DrivePhase::Brake,
                    _ => DrivePhase::Cruise,
                };
                let drive_rules = self.rules[unit.rule].drive.as_ref().expect("drive rules");
                let turns = heading != unit.drive.heading && drive_rules.turn_rate > 0.0;
                let resumed_after_following = unit.drive.blocked_follow == Some(waypoint);
                let detoured_after_wait = unit
                    .drive
                    .blocked_curve
                    .is_some_and(|tile| tile != waypoint)
                    || unit.drive.blocked_follow.is_some()
                        && !resumed_after_following
                        && unit.drive.traffic_retry_at != 0
                        && unit.drive.speed == 0.0;
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                unit.drive.blocked_turn = None;
                unit.drive.pushed_blocker = None;
                unit.drive.blocked_curve = None;
                unit.drive.blocked_follow = None;
                if unit.drive.started || unit.drive.selecting_relocation {
                    // Selecting a new waypoint ends the slowdown even if
                    // traffic prevented movement on the previous one.
                    unit.drive.speed_penalty = false;
                }
                unit.drive.selecting_relocation = false;
                unit.drive.leg = Some(DriveLeg {
                    heading,
                    destination: curve_end.unwrap_or(waypoint),
                    reserved_corner: curve_end.map(|_| waypoint),
                    turning_before_move: turns,
                    turned_at_start: turns,
                    detoured_after_wait,
                    resumed_after_following,
                    length: curve
                        .as_ref()
                        .map_or_else(|| dx.hypot(dy), SteeringCurve::length)
                        * LEPTONS_PER_TILE,
                    travelled: 0.0,
                    last_step: 0.0,
                    phase,
                    curve,
                });
                unit.drive.started = true;
                unit.drive.has_momentum = true;
                if turns {
                    return false;
                }
            }

            let unit = self.unit(id).expect("existing driver");
            let rules = &self.rules[unit.rule];
            let drive_rules = rules.drive.as_ref().expect("drive rules");
            let previous_tile = unit.tile();
            let on_tile = self.drive_terrain_speed(previous_tile, drive_rules);
            let leg = unit.drive.leg.as_ref().expect("active drive leg");
            let turn_complete = leg.turning_before_move
                && unit.drive.heading == leg.heading
                && !unit.drive.cancel_for_attack
                && !unit.drive.stop_in_range;
            if turn_complete
                && self.units.iter().flatten().any(|blocker| {
                    blocker.owner == unit.owner
                        && blocker.drive.reserves_while_moving(leg.destination)
                })
            {
                // A vehicle that started entering while this driver was
                // turning keeps the reservation. Count that obstruction
                // from the first movement check after the turn.
                let destination = leg.destination;
                let drive = &mut self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .drive;
                if drive.blocked_since(destination).is_none() {
                    drive.blocked_plan = Some((destination, self.tick));
                }
                return false;
            }
            // The tile can become occupied while the driver turns in place.
            let blocked_after_turn = turn_complete && self.drive_obstructed(id, leg.destination);
            if blocked_after_turn {
                if matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && unit.drive.carry > 0.0
                    && let Some(OrderTarget::Unit(target)) = unit.order.target
                    && self
                        .unit(target)
                        .is_some_and(|target| self.rules[target.rule].object_type == BUILDING)
                    && !self.drive_blocked_by_building(goal)
                    && self
                        .drive_obstacles(id, unit, leg.destination)
                        .any(|(_, leader)| {
                            leader.owner == unit.owner
                                && leader.tile() == leg.destination
                                && leader.order.kind == unit.order.kind
                                && leader.order.target == unit.order.target
                                && self.rules[leader.rule].drive.is_some()
                                && !leader.drive.waiting_to_follow()
                                && !leader.drive.waiting_on_curve()
                                && leader
                                    .path
                                    .front()
                                    .is_some_and(|&next| next != previous_tile)
                                && (leader.destination == Some(goal)
                                    || matches!(
                                        leader.drive.replan_after_wait,
                                        Some(DriveReplan::BlockedBuildingApproach { .. })
                                    ))
                        })
                {
                    // Keep the lane while the driver ahead replans its approach
                    // to the same building or leaves for the new firing position.
                    return false;
                }
                if unit.order.kind == OrderType::AttackMove
                    && let Some((_, infantry)) = self
                        .drive_obstacles(id, unit, leg.destination)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .filter(|(_, blocker)| {
                            blocker.owner == unit.owner
                                && self.rules[blocker.rule].object_type == INFANTRY
                        })
                {
                    if infantry.infantry_step.is_some_and(|step| {
                        let moving = self.tick.saturating_sub(step.tick) <= 1
                            && (infantry.waypoint == Some(leg.destination)
                                || unit.drive.carry > 0.0 && infantry.waypoint.is_some());
                        let settling = unit.drive.carry > 0.0
                            && infantry.tile() == leg.destination
                            && !infantry.path.is_empty()
                            && self.tick <= infantry.next_waypoint;
                        let angle = (f64::from(step.heading) - leg.heading).abs();
                        (moving || settling)
                            && (angle > 45.0
                                || angle == 45.0
                                    && moving
                                    && unit.drive.carry > 0.0
                                    && infantry.waypoint == Some(leg.destination)
                                    && infantry.waiting_for_waypoint.is_none())
                    }) {
                        // Infantry crossing the waypoint keeps it while
                        // the driver finishes its turn.
                        return false;
                    }
                    if unit.drive.carry > 0.0
                        && infantry.waiting_for_waypoint.is_some()
                        && self.detour_driver(id, 1, false)
                    {
                        // A stopped blocker is checked before other infantry
                        // still entering the same tile.
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .leg = None;
                        continue;
                    }
                }
                let unit = self.unit(id).expect("existing driver");
                let destination = unit
                    .drive
                    .leg
                    .as_ref()
                    .expect("active drive leg")
                    .destination;
                if unit.drive.blocked_since(destination).is_some()
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && self
                        .drive_obstacles(id, unit, destination)
                        .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
                        .is_some_and(|(_, leader)| {
                            leader.owner == unit.owner
                                && leader.tile() == destination
                                && leader.order.kind == unit.order.kind
                                && leader.order.target == unit.order.target
                                && leader.destination.is_none()
                                && leader.drive.carry > 0.0
                                && self.tick < leader.next_repath
                        })
                {
                    // The driver ahead completed its old move and has yet
                    // to select the first waypoint of its new pursuit.
                    return false;
                }
                if let Some(blocker) = self.departing_friendly_driver(unit.owner, destination) {
                    let exit = blocker
                        .drive
                        .waypoint()
                        .or(blocker.drive.blocked_turn)
                        .or(blocker.drive.blocked_follow);
                    let blocked_exit = blocker.drive.waiting_to_follow()
                        && exit.as_ref() == unit.path.get(1)
                        && exit.is_some_and(|tile| self.drive_obstructed_or_reserved(id, tile));
                    let head_on = exit == Some(previous_tile);
                    // A blocker that spent none of its last step can still
                    // be planning with a resolved collision after arrival.
                    let has_resolved_exit = head_on
                        && blocker.drive.blocked_follow == exit
                        && blocker.drive.has_full_step_to_carry()
                        && blocker.drive.blocked_since(previous_tile).is_some()
                        && !blocker
                            .drive
                            .waiting_for_planning_retry(previous_tile, self.tick);
                    // A driver in a timed planning wait is stationary traffic,
                    // even when it has a different route out of the waypoint.
                    let try_detour = blocker.drive.waiting_to_retry(self.tick)
                        || blocked_exit
                        || head_on && !has_resolved_exit;
                    if !try_detour || !self.detour_driver(id, 1, false) {
                        if head_on {
                            // An oncoming driver can be waiting even when
                            // it selected this leg before the turn began.
                            let drive = &mut self.units[id as usize]
                                .as_mut()
                                .expect("existing driver")
                                .drive;
                            if drive.blocked_since(destination).is_none() {
                                drive.blocked_plan = Some((destination, self.tick));
                            }
                        }
                        return false;
                    }
                }
                // Keep the completed turn when checking the blocked route again.
                blocked_after_completed_turn = Some(destination);
                self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .drive
                    .leg = None;
                continue;
            }
            let unit = self.units[id as usize].as_mut().expect("existing driver");
            let drive = &mut unit.drive;
            let leg = drive.leg.as_mut().expect("active drive leg");
            if leg.turning_before_move && drive.heading != leg.heading {
                drive.heading = steer(drive.heading, leg.heading, drive_rules.turn_rate);
                return false;
            }
            if leg.turning_before_move {
                drive.blocked_plan = None;
            }
            leg.turning_before_move = false;
            if (drive.cancel_for_attack || drive.stop_in_range) && leg.travelled == 0.0 {
                // Finish the turn, then release a cancelled waypoint before
                // beginning to drive toward it.
                if drive.cancel_for_attack
                    && unit
                        .pending_movement_order
                        .is_some_and(|(_, issued)| issued == self.tick)
                {
                    // An attack issued this tick hasn't started yet. The old
                    // locomotor goes idle before the attack can start a move.
                    drive.stop();
                } else {
                    drive.leg = None;
                }
                return true;
            }
            let damaged = rules.object_type == VEHICLE && unit.hp <= rules.hp / 2;
            let base_speed = rules.speed
                * rules.bonuses(unit.veteran_level).speed
                * if damaged { 0.75 } else { 1.0 }
                * if drive.cancel_for_attack || drive.speed_penalty {
                    0.5
                } else {
                    1.0
                };
            drive.speed = match (drive_rules.acceleration, &leg.phase) {
                (Some(acceleration), DrivePhase::Cruise) => {
                    (drive.speed + acceleration * base_speed).min(base_speed)
                }
                (Some(_), DrivePhase::Brake) if leg.length > 0.0 => {
                    let progress = leg.travelled / leg.length;
                    let braking = if leg.curve.is_some() {
                        (2.0 * progress - 1.0).max(0.0)
                    } else {
                        progress
                    };
                    1.0 + (base_speed - 1.0) * (1.0 - braking)
                }
                (Some(_), DrivePhase::Single) => base_speed * 0.5,
                _ => base_speed,
            };
            if on_tile > 0.0 {
                drive.terrain_speed = on_tile;
            }
            let unmodified = floor_above_one(drive.speed);
            let step = if drive.carry > 0.0 {
                drive.carry
            } else {
                floor_above_one(unmodified * drive.terrain_speed)
            };
            let x = unit.x + 0.5;
            let y = unit.y + 0.5;
            let dx = (f64::from(waypoint.x) + 0.5 - x) * LEPTONS_PER_TILE;
            let dy = (f64::from(waypoint.y) + 0.5 - y) * LEPTONS_PER_TILE;
            let remaining = if leg.curve.is_some() {
                (leg.length - leg.travelled).max(0.0)
            } else {
                reference_sqrt(dx * dx + dy * dy)
            };
            if remaining >= step && remaining > 0.0 {
                leg.travelled += step;
                leg.last_step = step;
                if let Some(curve) = &leg.curve {
                    let (position, tangent) = curve.at_distance(leg.travelled / LEPTONS_PER_TILE);
                    (unit.x, unit.y) = position;
                    let occupied = Point::new(position.0.round() as i32, position.1.round() as i32);
                    if leg.reserved_corner == Some(occupied) {
                        leg.reserved_corner = None;
                    }
                    drive.heading = steer(
                        drive.heading,
                        heading_to(tangent.0, tangent.1),
                        drive_rules.turn_rate,
                    );
                } else {
                    let inverse_distance = 1.0 / remaining;
                    let vx = dx * inverse_distance * step / LEPTONS_PER_TILE;
                    let vy = dy * inverse_distance * step / LEPTONS_PER_TILE;
                    // Move within the current tile before recombining its position and offset.
                    unit.x = x.floor() + (x.fract() + vx) - 0.5;
                    unit.y = y.floor() + (y.fract() + vy) - 0.5;
                }
                drive.carry = 0.0;
                self.crush_on_entry(id, previous_tile);
                return false;
            }
            // A full step can end exactly at the waypoint. The next tick
            // advances the path without adding any movement before planning.
            completed_without_motion = remaining == 0.0;
            unit.x = f64::from(leg.destination.x);
            unit.y = f64::from(leg.destination.y);
            unit.path.pop_front();
            if let Some(curve) = &leg.curve {
                unit.path.pop_front();
                let (_, tangent) = curve.at_distance(curve.length());
                drive.heading = steer(
                    drive.heading,
                    heading_to(tangent.0, tangent.1),
                    drive_rules.turn_rate,
                );
            }
            drive.carry = step - remaining;
            let cancelled = drive.cancel_for_attack || drive.stop_in_range;
            let finished_braking = matches!(leg.phase, DrivePhase::Brake);
            if cancelled {
                drive.started = !finished_braking;
                drive.has_momentum = drive.started;
            }
            if drive.cancel_for_attack && unit.pending_movement_order.is_some() {
                // A pursuit beginning on the next tick can still follow a
                // vehicle using the step that completed the old move.
                drive.handoff_step = remaining;
            }
            drive.leg = None;
            let replacement = unit
                .pending_movement_order
                .and_then(|(order, requested_at)| match (order.kind, order.target) {
                    (OrderType::AttackMove, Some(OrderTarget::Tile(tile))) => {
                        Some((order, tile, requested_at))
                    }
                    _ => None,
                });
            if let Some((order, tile, requested_at)) = replacement {
                if requested_at == self.tick {
                    // Planning on the following tick still sees the last
                    // movement into this waypoint when checking traffic.
                    drive.handoff_step = remaining;
                }
                let current_tile = unit.tile();
                let plan = unit
                    .pending_move_plan
                    .take()
                    .filter(|(from, path)| *from == current_tile && !path.is_empty());
                unit.factory_departure = None;
                self.crush_on_entry(id, previous_tile);
                self.retarget_driver(id, order);
                if let Some((_, path)) = plan {
                    let unit = self.units[id as usize].as_mut().expect("existing driver");
                    unit.destination = Some(tile);
                    unit.path = path;
                }
                // A replacement from an order issued this tick is queued after
                // the old task runs. One queued earlier can use this tick's carry.
                if requested_at != self.tick {
                    if self.acquire_driving_attack_move_target(id) {
                        let unit = self.units[id as usize].as_mut().expect("existing driver");
                        unit.attack_move_pending = true;
                    } else {
                        self.drive_unit(id, tile);
                    }
                }
                return false;
            }
            let reached_goal = unit.path.is_empty() && unit.destination == Some(goal);
            let redirected = unit.destination != Some(goal);
            let resumes_gathering = rules.harvester
                && unit.queued.is_empty()
                && unit
                    .factory_departure
                    .is_some_and(|departure| departure.rally == goal);
            if reached_goal && !resumes_gathering {
                let finishes_ramp = unit
                    .factory_departure
                    .is_some_and(|departure| departure.ramp == Some(goal));
                let carry = drive.carry;
                drive.stop();
                // The outside leg starts a new speed profile, but a vehicle
                // that just left the ramp can already take a steering curve.
                drive.has_momentum = finishes_ramp;
                if finishes_ramp
                    || (cancelled
                        && unit.pending_movement_order.is_some_and(|(order, _)| {
                            matches!(order.kind, OrderType::Move | OrderType::ForceMove)
                        }))
                {
                    drive.carry = carry;
                }
            }
            let redirecting_to_ore =
                redirected && rules.harvester && !unit.returning_cargo && unit.resource.is_some();
            if redirecting_to_ore {
                unit.destination = None;
                if finished_braking {
                    drive.started = false;
                    drive.speed = 0.0;
                }
            }
            self.crush_on_entry(id, previous_tile);
            if cancelled || stop_at_waypoint {
                return true;
            }
            if !reached_goal && !redirected && self.stop_drive_pursuit_in_range(id) {
                return true;
            }
            if !redirected && self.acquire_driving_attack_move_target(id) {
                return false;
            }
            if reached_goal {
                return true;
            }
            if redirected {
                if redirecting_to_ore {
                    // Plan the gather task's new route on the old route's
                    // final tick. Movement can use the carry on the next update.
                    let from = self.unit(id).expect("existing harvester").tile();
                    let path = self.find_drive_route_to(id, from, goal, None);
                    let harvester = self.units[id as usize]
                        .as_mut()
                        .expect("existing harvester");
                    harvester.destination = Some(goal);
                    harvester.path = path;
                }
                return false;
            }
        }
    }

    fn stop_drive_pursuit_in_range(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing driver");
        if !matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
            || unit.pending_movement_order.is_some()
            || unit.pursuing_last_target
        {
            return false;
        }
        let Some(OrderTarget::Unit(target)) = unit.order.target else {
            return false;
        };
        let Some(target) = self.unit(target) else {
            return false;
        };
        if target.tile() == unit.tile()
            || !self
                .weapon(unit, target)
                .is_some_and(|weapon| self.in_weapon_range(unit, target, weapon))
        {
            return false;
        }
        // The movement task tests the completed waypoint before using its
        // leftover movement to start the next leg of the pursuit.
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        unit.drive.stop();
        unit.path.clear();
        unit.destination = None;
        true
    }

    pub(super) fn schedule_driver_retarget(&mut self, id: UnitId, goal: Point, target: UnitId) {
        self.units[id as usize]
            .as_mut()
            .expect("existing driver")
            .drive
            .pending_retarget = Some((goal, target, self.tick + 1));
    }

    pub(super) fn replan_lost_pursuit_after_turn(&mut self, id: UnitId, goal: Point) -> bool {
        let unit = self.unit(id).expect("existing driver");
        if unit.drive.pursuit_goal_before_relocation.is_none()
            || unit.drive.carry != 0.0
            || unit.drive.leg.is_some()
            || unit.drive.blocked_turn.is_none()
            || unit.drive.turning_at_blocked_waypoint(unit.tile())
            || self.active_route_blockers(unit).is_empty()
        {
            return false;
        }
        // The replacement route starts at the tile where the old turn ended.
        self.units[id as usize]
            .as_mut()
            .expect("existing driver")
            .drive
            .clear_blocked_turn();
        self.replan_active_driver(id, goal, None);
        true
    }

    pub(super) fn replan_active_driver(&mut self, id: UnitId, goal: Point, target: Option<UnitId>) {
        let unit = self.unit(id).expect("existing driver");
        if target.is_none()
            && let Some(leg) = unit
                .drive
                .leg
                .as_ref()
                .filter(|leg| leg.turning_before_move)
        {
            if unit.drive.pursuit_goal_before_relocation.is_some()
                && unit.drive.carry == 0.0
                && self.active_route_blockers(unit).is_empty()
            {
                // Let the fallback waypoint start before updating the target.
                return;
            }
            if unit.drive.heading == leg.heading
                && self
                    .departing_friendly_driver(unit.owner, leg.destination)
                    .is_some()
            {
                if unit.destination == Some(goal) {
                    return;
                }
                // The turn has finished and traffic is still blocking the
                // waypoint. Replan from the current tile toward the new goal.
                let drive = &mut self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .drive;
                drive.leg = None;
                drive.blocked_plan = None;
            } else {
                // A turn in place finishes before a target-loss replan selects a
                // waypoint. The vehicle never travels along the discarded leg.
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                unit.pursuing_last_target = true;
                unit.pursuit_retarget = Some(goal);
                unit.drive.stop_in_range = true;
                return;
            }
        }
        let unit = self.unit(id).expect("existing driver");
        let (from, keep) = unit.drive.leg.as_ref().map_or((unit.tile(), 0), |leg| {
            (leg.destination, 1 + usize::from(leg.curve.is_some()))
        });
        let blockers = if target.is_none() {
            self.active_route_blockers(unit)
        } else {
            Vec::new()
        };
        let path = if blockers.is_empty() {
            self.find_drive_route_to(id, from, goal, target)
        } else {
            self.map.find_drive_path_avoiding(
                from,
                goal,
                self.driver_is_wheeled(id),
                |tile| self.drive_blocked_by_building(tile),
                |tile| blockers.iter().any(|&(point, _)| tile == point),
            )
        };
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        unit.drive.pending_retarget = None;
        if keep == 0 {
            unit.drive.stop_in_range = false;
        }
        unit.pursuing_last_target = target.is_none();
        unit.destination = Some(goal);
        unit.path.truncate(keep);
        unit.path.extend(path);
    }

    pub(super) fn drive_turn_blocked(&self, unit: &Unit) -> bool {
        unit.drive.leg.is_none()
            && unit.drive.blocked_turn.is_some_and(|tile| {
                unit.path.front() == Some(&tile)
                    && self.units.iter().flatten().any(|blocker| {
                        blocker.owner == unit.owner
                            && (self.rules[blocker.rule].object_type == INFANTRY
                                && blocker.jump.is_none()
                                && (blocker.tile() == tile
                                    || blocker.reserved_waypoint() == Some(tile))
                                || blocker.tile() == tile && blocker.drive.preparing_waypoint())
                    })
            })
    }

    fn find_drive_route_to(
        &mut self,
        id: UnitId,
        from: Point,
        goal: Point,
        target: Option<UnitId>,
    ) -> VecDeque<Point> {
        let footprint = target.and_then(|id| self.unit(id)).map(|target| {
            let rule = &self.rules[target.rule];
            let tile = target.tile();
            (0..rule.width)
                .flat_map(|x| (0..rule.height).map(move |y| Point::new(tile.x + x, tile.y + y)))
                .collect::<Vec<_>>()
        });
        let wheeled = self.driver_is_wheeled(id);
        // Ignoring a target changes the neighbor order only in this
        // vehicle's movement graph.
        if let Some(footprint) = &footprint {
            self.reconnect_drive_tiles(footprint, target, wheeled);
        }
        let path = self.map.find_drive_route(from, goal, wheeled, |point| {
            self.drive_blocked_except(point, target)
        });
        if let Some(footprint) = &footprint {
            self.reconnect_drive_tiles(footprint, None, wheeled);
        }
        path
    }

    pub(super) fn retarget_driver(&mut self, id: UnitId, order: Order) {
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        let mut drive = std::mem::take(&mut unit.drive);
        drive.cancel_for_attack = false;
        drive.stop_in_range = false;
        drive.traffic_retry_at = 0;
        drive.waiting_for_busy_waypoint = None;
        drive.pending_retarget = None;
        drive.pursuit_goal_before_relocation = None;
        drive.relocation_behind_turn = None;
        drive.route_blockers.clear();
        if matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack) {
            unit.desired_aim = drive.heading;
        }
        // An opportunity attack runs independently of the move it interrupts.
        let opportunity_fire = (unit.order.kind == OrderType::AttackMove
            && order.kind == OrderType::AttackMove
            && unit.auto_target.is_none()
            && unit.opportunity_target.is_some())
        .then(|| {
            (
                unit.opportunity_target,
                unit.projectile_burst.take(),
                unit.fire_windup,
            )
        });
        unit.order(order, self.tick);
        unit.drive = drive;
        if let Some((target, burst, windup)) = opportunity_fire {
            unit.opportunity_target = target;
            unit.projectile_burst = burst;
            unit.fire_windup = windup;
        }
    }

    pub(super) fn redirect_driver_move(&mut self, id: UnitId, order: Order, goal: Point) {
        let unit = self.unit(id).expect("existing driver");
        let leg = unit.drive.leg.as_ref().expect("driver with an active leg");
        let keep = if leg.curve.is_some() { 2 } else { 1 };
        let origin = leg.destination;
        let path = self
            .map
            .find_drive_route(origin, goal, self.driver_is_wheeled(id), |point| {
                self.drive_blocked_except(point, None)
            });
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        // The movement task replans from the reserved waypoint and keeps
        // the current turn, speed and progress along its active leg.
        if !path.is_empty() || origin == goal {
            unit.order = order;
            unit.destination = Some(goal);
            unit.path.truncate(keep);
            unit.path.extend(path);
        }
        unit.auto_target = None;
        unit.queued.clear();
    }

    fn crush_on_entry(&mut self, id: UnitId, previous_tile: Point) {
        let mover = self.unit(id).expect("existing driver");
        let entered_tile = mover.tile();
        if entered_tile == previous_tile || !self.rules[mover.rule].crusher {
            return;
        }
        let victims: Vec<_> = self
            .units
            .iter()
            .enumerate()
            .filter_map(|(other_id, other)| {
                let other = other.as_ref()?;
                let rule = &self.rules[other.rule];
                (other_id as UnitId != id
                    && rule.crushable
                    && self.hostile(mover.owner, other.owner)
                    && !self.is_airborne(other)
                    && other.jump.is_none()
                    && other.tile() == entered_tile)
                    .then_some(other_id as UnitId)
            })
            .collect();
        for victim in victims {
            self.destroy_in_combat(id, victim);
        }
        if self.map.crush_wall(entered_tile) {
            self.reconnect_infantry_tiles(&[entered_tile], None);
            self.reconnect_drive_tiles(&[entered_tile], None, false);
            self.reconnect_drive_tiles(&[entered_tile], None, true);
        }
    }

    fn drive_terrain_speed(&self, point: Point, rules: &DriveRule) -> f64 {
        let land = self.map.land_type(point).unwrap_or(0);
        rules
            .terrain_speeds
            .get(usize::from(land))
            .copied()
            .unwrap_or(1.0)
    }

    pub(super) fn driver_is_wheeled(&self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing driver");
        self.rules[unit.rule]
            .drive
            .as_ref()
            .is_some_and(|rule| rule.wheeled)
    }

    pub(super) fn drive_obstructed(&self, id: UnitId, tile: Point) -> bool {
        let mover = self.unit(id).expect("existing driver");
        let exits_its_own_factory = mover.factory_departure.is_some_and(|departure| {
            self.map.index(tile).and_then(|index| self.occupied[index]) == Some(departure.factory)
        });
        (self.driver_is_wheeled(id) && self.map.is_wall(tile))
            || (!exits_its_own_factory && self.drive_blocked_by_building(tile))
            || self.drive_obstacles(id, mover, tile).next().is_some()
    }

    fn drive_obstacles<'a>(
        &'a self,
        id: UnitId,
        mover: &'a Unit,
        tile: Point,
    ) -> impl Iterator<Item = (Tick, &'a Unit)> + 'a {
        self.units
            .iter()
            .enumerate()
            .filter_map(move |(other_id, blocker)| {
                let blocker = blocker.as_ref()?;
                let rule = &self.rules[blocker.rule];
                if other_id as UnitId == id
                    || rule.object_type == BUILDING
                    || blocker.jump.is_some()
                    || self.is_airborne(blocker)
                    || (rule.crushable
                        && self.rules[mover.rule].crusher
                        && self.hostile(mover.owner, blocker.owner))
                {
                    return None;
                }
                if blocker.tile() == tile {
                    Some((blocker.tile_claim_since, blocker))
                } else if blocker.reserved_waypoint() == Some(tile) {
                    Some((blocker.waypoint_claim_since, blocker))
                } else {
                    None
                }
            })
    }

    fn drive_obstructed_or_reserved(&self, id: UnitId, tile: Point) -> bool {
        self.drive_obstructed(id, tile)
            || self.units.iter().enumerate().any(|(other, unit)| {
                other as UnitId != id
                    && unit.as_ref().is_some_and(|unit| {
                        !self.is_airborne(unit) && unit.drive.reserves_while_moving(tile)
                    })
            })
    }

    pub(super) fn infantry_can_follow_vehicle(
        &self,
        follower: &Unit,
        leader: &Unit,
        waypoint: Point,
    ) -> bool {
        let Some(step) = follower.infantry_step else {
            return false;
        };
        if follower.waiting_for_waypoint.is_some()
            || self.tick.saturating_sub(step.tick) > 3
            || leader.owner != follower.owner
            || leader.tile() != waypoint
            || !leader.drive.travelling_to_waypoint()
            || leader.drive.waypoint() == Some(waypoint)
        {
            return false;
        }
        let heading = heading_to(
            f64::from(waypoint.x) + follower.subcell.0 - follower.x,
            f64::from(waypoint.y) + follower.subcell.1 - follower.y,
        );
        let moved = (leader.x - leader.motion_origin[0]).hypot(leader.y - leader.motion_origin[1]);
        let speed = if moved > 0.0 {
            moved * LEPTONS_PER_TILE
        } else {
            leader.drive.terrain_adjusted_step()
        };
        leader.drive.heading == heading && step.speed * LEPTONS_PER_TILE <= speed
    }

    pub(super) fn drive_blocked_by_building(&self, tile: Point) -> bool {
        self.drive_blocked_except(tile, None)
    }

    fn busy_friendly_driver_at(&self, id: UnitId, unit: &Unit, tile: Point) -> bool {
        self.drive_obstacles(id, unit, tile)
            .min_by_key(|(claim, blocker)| (*claim, blocker.update_order))
            .is_some_and(|(_, blocker)| {
                blocker.owner == unit.owner
                    && blocker.tile() == tile
                    && blocker.order.kind == OrderType::AttackMove
                    && blocker.auto_target.is_some()
                    && !blocker.drive.continuing_waypoint()
            })
    }

    fn departing_friendly_driver(&self, owner: PlayerId, tile: Point) -> Option<&Unit> {
        self.units.iter().flatten().find(|blocker| {
            blocker.owner == owner
                && blocker.tile() == tile
                && blocker
                    .drive
                    .waypoint()
                    .or(blocker.drive.blocked_turn)
                    .or(blocker.drive.blocked_follow)
                    .is_some_and(|exit| exit != tile)
        })
    }

    fn planning_behind_departing_driver(
        &self,
        follower: UnitId,
        driver: &Unit,
        waypoint: Point,
    ) -> bool {
        // The waypoint can stay resolved while a driver waits for traffic
        // without spending any distance on this step.
        (!driver.drive.started || driver.drive.has_full_step_to_carry())
            && driver.drive.blocked_turn.is_none()
            && !driver.drive.waiting_to_retry(self.tick)
            && driver.drive.blocked_since(waypoint).is_some()
            && !driver.drive.waiting_for_planning_retry(waypoint, self.tick)
            && (self
                .departing_friendly_driver(driver.owner, waypoint)
                .is_some_and(|leader| {
                    leader.drive.travelling_to_waypoint()
                        && leader.drive.waypoint() != Some(waypoint)
                })
                // The front vehicle may have cleared the tile since the
                // driver ahead last tried to enter it.
                || driver.drive.has_full_step_to_carry()
                    && !self.drive_obstructed_or_reserved(follower, waypoint))
    }

    fn drive_blocked_except(&self, tile: Point, ignored: Option<UnitId>) -> bool {
        self.map
            .index(tile)
            .and_then(|index| self.occupied[index])
            .filter(|id| Some(*id) != ignored)
            .and_then(|id| self.unit(id))
            .is_some_and(|building| {
                let rule = &self.rules[building.rule];
                let width = rule.vehicle_impassable_width.unwrap_or(rule.width);
                tile.x - building.tile().x < width
            })
    }

    fn replan_drive(&mut self, id: UnitId, goal: Point, excluded: Option<Point>) -> bool {
        let driver = self.unit(id).expect("existing driver");
        let start = driver.tile();
        let mut blockers = self.active_route_blockers(driver);
        let path = self
            .map
            .find_drive_path(start, goal, self.driver_is_wheeled(id), |point| {
                excluded == Some(point)
                    || self.drive_blocked_by_building(point)
                    || blockers.iter().any(|&(tile, _)| tile == point)
            });
        if path.is_empty() {
            return false;
        }
        if let Some(tile) = excluded {
            self.remember_route_blocker(id, tile, &mut blockers);
        }
        let driver = self.units[id as usize].as_mut().expect("existing driver");
        driver.path = path;
        driver.drive.route_blockers = blockers;
        true
    }

    fn replan_blocked_route(&mut self, id: UnitId, goal: Point) -> bool {
        let unit = self.unit(id).expect("existing driver");
        // A best-effort path can try another approach to the original
        // destination after its remaining waypoints become blocked.
        let path =
            self.map
                .find_drive_route(unit.tile(), goal, self.driver_is_wheeled(id), |point| {
                    self.drive_blocked_by_building(point) || unit.path.contains(&point)
                });
        if path.is_empty() {
            return false;
        }
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        unit.path = path;
        unit.drive.blocked_curve = None;
        unit.drive.blocked_turn = None;
        unit.next_repath = self.tick + 1;
        true
    }

    fn relocate_blocked_driver(&mut self, id: UnitId, goal: Point, first_blocked: usize) -> bool {
        let unit = self.unit(id).expect("existing driver");
        let mut previous_blockers = self.active_route_blockers(unit);
        let Some((destination, path)) = self.find_driver_relocation(id, goal, |point| {
            unit.path
                .iter()
                .skip(first_blocked)
                .any(|&tile| tile == point)
                || previous_blockers.iter().any(|&(tile, _)| tile == point)
        }) else {
            return false;
        };
        // The destination is chosen after the replan fails on the next tick.
        // A turning vehicle can claim it by then, even though it is free now.
        let relocation_behind_turn = self
            .units
            .iter()
            .flatten()
            .any(|leader| {
                leader.drive.turning_to_waypoint() && leader.drive.waypoint() == Some(destination)
            })
            .then(|| {
                (
                    goal,
                    unit.path.iter().skip(first_blocked).copied().collect(),
                )
            });
        // A different destination can still be obstructed by units that
        // blocked the preceding route. Keep these exclusions while they hold.
        for &tile in unit.path.iter().skip(first_blocked) {
            self.remember_route_blocker(id, tile, &mut previous_blockers);
        }
        // A path with no open waypoints first fails its replan. The move
        // selects a free tile around the destination on the following tick.
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        unit.order.target = Some(OrderTarget::Tile(destination));
        unit.destination = Some(destination);
        unit.path = path;
        unit.drive.blocked_curve = None;
        unit.drive.selecting_relocation = true;
        unit.drive.route_blockers = previous_blockers;
        unit.next_repath = self.tick
            + if relocation_behind_turn.is_some() {
                1
            } else {
                2
            };
        unit.drive.relocation_behind_turn = relocation_behind_turn;
        true
    }

    fn find_driver_relocation(
        &self,
        id: UnitId,
        goal: Point,
        excluded: impl Fn(Point) -> bool,
    ) -> Option<(Point, VecDeque<Point>)> {
        let from = self.unit(id).expect("existing driver").tile();
        (1..=5)
            .flat_map(|distance| crate::map::tile_ring(goal, distance))
            .filter(|&point| !self.drive_obstructed_or_reserved(id, point))
            .find_map(|destination| {
                let path = self.map.find_drive_path_avoiding(
                    from,
                    destination,
                    self.driver_is_wheeled(id),
                    |point| self.drive_blocked_by_building(point),
                    &excluded,
                );
                (!path.is_empty()).then_some((destination, path))
            })
    }

    fn check_driver_relocation(&mut self, id: UnitId, goal: Point) -> bool {
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        if self.tick < unit.next_repath {
            return false;
        }
        let (original_goal, blocked) = unit
            .drive
            .relocation_behind_turn
            .take()
            .expect("waiting driver");
        unit.next_repath = self.tick + 1;
        if !self.drive_obstructed_or_reserved(id, goal) {
            return false;
        }
        let earlier_blockers = self.active_route_blockers(self.unit(id).expect("existing driver"));
        let Some((destination, path)) = self.find_driver_relocation(id, original_goal, |point| {
            blocked.contains(&point) || earlier_blockers.iter().any(|&(tile, _)| tile == point)
        }) else {
            return true;
        };
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        unit.order.target = Some(OrderTarget::Tile(destination));
        unit.destination = Some(destination);
        unit.path = path;
        false
    }

    fn active_route_blockers(&self, driver: &Unit) -> Vec<(Point, UnitId)> {
        driver
            .drive
            .route_blockers
            .iter()
            .copied()
            .filter(|&(tile, id)| {
                self.unit(id).is_some_and(|blocker| {
                    blocker.tile() == tile && blocker.jump.is_none() && !self.is_airborne(blocker)
                })
            })
            .collect()
    }

    fn remember_route_blocker(
        &self,
        driver: UnitId,
        tile: Point,
        blockers: &mut Vec<(Point, UnitId)>,
    ) {
        if !blockers.iter().any(|&(blocked, _)| blocked == tile)
            && let Some(blocker) = self.unit_update_order.iter().copied().find(|&id| {
                id != driver
                    && self.unit(id).is_some_and(|unit| {
                        unit.tile() == tile && unit.jump.is_none() && !self.is_airborne(unit)
                    })
            })
        {
            blockers.push((tile, blocker));
        }
    }

    fn relocate_blocked_pursuer(&mut self, id: UnitId, goal: Point) -> bool {
        let from = self.unit(id).expect("existing driver").tile();
        let wheeled = self.driver_is_wheeled(id);
        let Some((_, path)) = self.find_pursuit_relocation(id, goal, |point| {
            self.map.find_drive_detour(
                from,
                point,
                wheeled,
                |tile| self.drive_blocked_by_building(tile),
                |tile| self.drive_obstructed(id, tile),
            )
        }) else {
            return false;
        };
        // Recalculate the failed approach before selecting the new waypoint.
        // Keep the attack target and the distance left over from the last leg.
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        unit.path = path;
        unit.drive.blocked_turn = None;
        unit.drive.blocked_follow = None;
        unit.next_repath = self.tick + 2;
        true
    }

    fn find_pursuit_relocation(
        &self,
        id: UnitId,
        goal: Point,
        route: impl Fn(Point) -> VecDeque<Point>,
    ) -> Option<(Point, VecDeque<Point>)> {
        let unit = self.unit(id).expect("existing driver");
        let Some(OrderTarget::Unit(target)) = unit.order.target else {
            return None;
        };
        let target_id = target;
        let target = self.unit(target)?;
        let weapon = self.weapon(unit, target)?;
        let building = self.rules[target.rule].object_type == BUILDING;
        let elevation = self.map.tile(goal)?.elevation;
        let position = self.projectile_position(target);
        (1..=5)
            .flat_map(|radius| crate::map::tile_ring(goal, radius))
            .filter(|&point| {
                if self.drive_obstructed(id, point) {
                    return false;
                }
                let Some(tile) = self.map.tile(point) else {
                    return false;
                };
                if tile.elevation.abs_diff(elevation) >= 2 {
                    return false;
                }
                if building {
                    return self.map.index(point).and_then(|index| self.occupied[index])
                        != Some(target_id)
                        && self.in_weapon_range_from_tile(unit, target, weapon, point);
                }
                let x = f64::from(point.x);
                let y = f64::from(point.y);
                let altitude = f64::from(tile.elevation) * advanced::TILE_HEIGHT;
                let delta_z = if weapon.cell_rangefinding {
                    0.0
                } else {
                    (altitude - position[2]) / LEPTONS_PER_TILE
                };
                let distance =
                    (x - position[0]).powi(2) + (y - position[1]).powi(2) + delta_z.powi(2);
                distance <= weapon.range.powi(2) && distance >= weapon.min_range.powi(2)
            })
            .find_map(|point| {
                let path = route(point);
                (!path.is_empty()).then_some((point, path))
            })
    }

    fn detour_driver(
        &mut self,
        id: UnitId,
        first_rejoin: usize,
        exclude_skipped_tiles: bool,
    ) -> bool {
        let unit = self.unit(id).expect("existing driver");
        let reserved_tiles: Vec<_> = self
            .units
            .iter()
            .enumerate()
            .filter_map(|(index, other)| {
                let other = other.as_ref()?;
                if index as UnitId == id || self.is_airborne(other) {
                    return None;
                }
                other.drive.leg.as_ref().filter(|leg| leg.travelled > 0.0)
            })
            .flat_map(|leg| std::iter::once(leg.destination).chain(leg.reserved_corner))
            .collect();
        let blocked = |tile| reserved_tiles.contains(&tile) || self.drive_obstructed(id, tile);
        let Some((index, &goal)) = unit
            .path
            .iter()
            .enumerate()
            .skip(first_rejoin)
            .find(|&(_, &tile)| !blocked(tile))
        else {
            return false;
        };
        let detour = self.map.find_drive_detour(
            unit.tile(),
            goal,
            self.driver_is_wheeled(id),
            |tile| self.drive_blocked_by_building(tile),
            |tile| {
                blocked(tile)
                    || (exclude_skipped_tiles
                        && unit.path.iter().take(index).any(|&point| point == tile))
            },
        );
        if detour.is_empty() {
            return false;
        }
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        unit.path.drain(..=index);
        for tile in detour.into_iter().rev() {
            unit.path.push_front(tile);
        }
        true
    }

    fn push_blocking_unit(&mut self, id: UnitId, waypoint: Point) {
        let unit = self.unit(id).expect("existing driver");
        if self.drive_blocked_by_building(waypoint) {
            return;
        }
        let current = unit.tile();
        let dx = waypoint.x - current.x;
        let dy = waypoint.y - current.y;
        let direction = Point::new(dx.signum(), dy.signum());
        let heading = heading_to(f64::from(dx), f64::from(dy));
        let turn_rate = self.rules[unit.rule]
            .drive
            .as_ref()
            .expect("drive rules")
            .turn_rate;
        let mut blockers = self
            .units
            .iter()
            .enumerate()
            .filter_map(|(other_id, other)| {
                let other = other.as_ref()?;
                let rule = &self.rules[other.rule];
                (other_id as UnitId != id
                    && !self.is_airborne(other)
                    && rule.object_type != BUILDING
                    && other.jump.is_none()
                    && (other.tile() == waypoint || other.reserved_waypoint() == Some(waypoint)))
                .then_some((other_id as UnitId, other))
            });
        let Some((mut blocker_id, blocker)) = blockers.next() else {
            return;
        };
        if let Some((_, second)) = blockers.next() {
            let infantry_on_waypoint = |other: &Unit| {
                other.owner == unit.owner
                    && other.tile() == waypoint
                    && self.rules[other.rule].object_type == INFANTRY
            };
            if !matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                || !infantry_on_waypoint(blocker)
                || !infantry_on_waypoint(second)
                || blockers.any(|(_, other)| !infantry_on_waypoint(other))
            {
                return;
            }
            // Infantry sharing a tile are asked to move one at a time.
            let Some(first) = self.first_idle_infantry_blocker(id, waypoint) else {
                return;
            };
            blocker_id = first;
        } else if blocker.owner != unit.owner
            || blocker.tile() != waypoint
            || !can_step_aside(blocker)
        {
            return;
        }
        let driver = self.units[id as usize].as_mut().expect("existing driver");
        if driver.drive.heading != heading {
            if driver.drive.blocked_turn == Some(waypoint) {
                driver.drive.turn_toward(heading, turn_rate);
            } else {
                driver.drive.blocked_turn = Some(waypoint);
            }
            return;
        }
        driver.drive.pushed_blocker = Some(blocker_id);
        self.request_move_aside(
            blocker_id,
            direction,
            self.tick + Tick::from(blocker_id < id),
        );
    }

    fn first_idle_infantry_blocker(&self, id: UnitId, waypoint: Point) -> Option<UnitId> {
        let driver = self.unit(id).expect("existing driver");
        self.unit_update_order
            .iter()
            .copied()
            .filter_map(|other| self.unit(other).map(|unit| (other, unit)))
            .filter(|(_, unit)| {
                unit.tile() == waypoint
                    && self.rules[unit.rule].object_type == INFANTRY
                    && unit.jump.is_none()
                    && !self.is_airborne(unit)
            })
            .min_by_key(|(_, unit)| (unit.tile_claim_since, unit.update_order))
            .filter(|(_, unit)| unit.owner == driver.owner && can_step_aside(unit))
            .map(|(blocker, _)| blocker)
    }

    pub(super) fn request_move_aside(&mut self, id: UnitId, direction: Point, start: Tick) {
        let unit = self.units[id as usize].as_mut().expect("existing blocker");
        unit.move_aside = Some(MoveAside {
            direction,
            next_attempt: start,
            attempts: 0,
            chained: false,
            destination: None,
        });
    }

    pub(super) fn advance_move_aside(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing unit");
        let Some(mut task) = unit.move_aside else {
            return false;
        };
        if self.tick < task.next_attempt {
            return true;
        }
        if let Some(goal) = task.destination {
            if !self.move_unit(id, goal) || self.tick < self.unit(id).unwrap().next_waypoint {
                return true;
            }
            let unit = self.units[id as usize].as_mut().expect("cleared blocker");
            unit.move_aside = None;
            unit.infantry_step = None;
            // An attack-move waiting behind the move-aside task starts on
            // the following tick, after the old task releases its waypoint.
            if unit.order.kind == OrderType::AttackMove {
                unit.queued_order_released = self.tick;
                return true;
            }
            return false;
        }
        if task.attempts > 40 {
            self.units[id as usize]
                .as_mut()
                .expect("stopped blocker")
                .move_aside = None;
            return false;
        }
        task.attempts += 1;
        let current = unit.tile();
        let goal = [0, 45, 90, 135, 225, 270, 315]
            .into_iter()
            .filter(|&angle| angle != 0 || task.chained)
            .map(|angle| rotate_step(current, task.direction, angle))
            .find(|&point| self.can_move_aside_to(id, unit, current, point));
        if let Some(goal) = goal {
            let unit = self.units[id as usize].as_mut().expect("moving blocker");
            unit.deployed = false;
            // Moving aside starts a new move after the previous order ended.
            unit.drive.speed_penalty = false;
            task.destination = Some(goal);
            task.next_attempt = self.tick + 1;
        } else {
            task.next_attempt = self.tick + 6;
            let ahead = rotate_step(current, task.direction, 0);
            if !task.chained && self.map.tile(ahead).is_some() {
                let blockers = self
                    .units
                    .iter()
                    .enumerate()
                    .filter_map(|(other_id, other)| {
                        let other = other.as_ref()?;
                        (other.tile() == ahead
                            && other.owner == unit.owner
                            && self.rules[other.rule].object_type != BUILDING
                            && !self.rules[other.rule].air
                            && other.jump.is_none())
                        .then_some((other_id as UnitId, other))
                    })
                    .collect::<Vec<_>>();
                if blockers.iter().all(|(_, blocker)| can_step_aside(blocker)) {
                    let blockers = blockers.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
                    for blocker in blockers {
                        let start = self.tick + Tick::from(blocker < id);
                        self.request_move_aside(blocker, task.direction, start);
                    }
                    task.chained = true;
                    task.next_attempt = self.tick + 2;
                }
            }
        }
        self.units[id as usize]
            .as_mut()
            .expect("existing blocker")
            .move_aside = Some(task);
        true
    }

    fn can_move_aside_to(&self, id: UnitId, unit: &Unit, from: Point, to: Point) -> bool {
        let Some((from, tile)) = self.map.tile(from).zip(self.map.tile(to)) else {
            return false;
        };
        if from.elevation.abs_diff(tile.elevation) >= 2 {
            return false;
        }
        if self.rules[unit.rule].object_type != INFANTRY {
            return tile.passable && !self.drive_obstructed_or_reserved(id, to);
        }
        let subcell = unit.desired_subcell();
        let subcell_occupied = INFANTRY_SUBCELLS
            .iter()
            .position(|&offset| offset == subcell)
            .map_or_else(
                || self.map_infantry_subcell_occupied(to, id, subcell),
                |index| self.occupied_infantry_subcells(to, Some(id))[index],
            );
        tile.infantry_passable.unwrap_or(tile.passable)
            && !self.blocked(to)
            && !subcell_occupied
            && !self
                .drive_obstacles(id, unit, to)
                .any(|(_, blocker)| self.rules[blocker.rule].object_type != INFANTRY)
            && !self
                .units
                .iter()
                .flatten()
                .any(|other| !self.is_airborne(other) && other.drive.reserves_while_moving(to))
    }
}

pub(super) fn can_step_aside(unit: &Unit) -> bool {
    matches!(
        unit.order.kind,
        OrderType::Guard | OrderType::GuardArea | OrderType::Stop
    ) && unit.auto_target.is_none()
        && unit.pending_movement_order.is_none()
        && unit.move_aside.is_none()
        && unit.waiting_for_waypoint.is_none()
        && unit.egress.is_none()
        && unit.path.is_empty()
}

fn rotate_step(center: Point, direction: Point, angle: i32) -> Point {
    let (sin, cos) = f64::from(angle).to_radians().sin_cos();
    let x = (f64::from(direction.x) * cos - f64::from(direction.y) * sin).round() as i32;
    let y = (f64::from(direction.x) * sin + f64::from(direction.y) * cos).round() as i32;
    Point::new(center.x + x.signum(), center.y + y.signum())
}

fn floor_above_one(value: f64) -> f64 {
    if value > 1.0 { value.floor() } else { value }
}

fn polar_angle(dx: f64, dy: f64) -> f64 {
    dy.atan2(dx).to_degrees().rem_euclid(360.0).round()
}

pub(super) fn heading_to(dx: f64, dy: f64) -> f64 {
    (-polar_angle(dx, dy) - 90.0).rem_euclid(360.0)
}

fn steer(from: f64, to: f64, max_turn: f64) -> f64 {
    let clockwise = (to - from).rem_euclid(360.0);
    let delta = if clockwise > 180.0 {
        clockwise - 360.0
    } else {
        clockwise
    };
    if delta.abs() <= max_turn {
        to
    } else {
        (from + delta.signum() * max_turn).rem_euclid(360.0)
    }
}
