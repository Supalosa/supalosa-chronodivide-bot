use super::*;

const DEPLOY_TICKS: Tick = 26;
const TARGET_SCAN_TICKS: Tick = 10;
const RETRY_PATH_TICKS: Tick = 18;
pub(super) const INFANTRY_WAYPOINT_SETTLE_TICKS: Tick = 2;
const SUPPRESSION_TICKS: Tick = 30;
const INFANTRY_WAIT_TIMEOUT: Tick = 200;
const INFANTRY_PLANNING_WAIT_TICKS: Tick = 40;
const INFANTRY_PLANNING_BAILOUT_TICKS: Tick = 200;
const INFANTRY_OVERTAKE_SPEED_RATIO: f64 = 1.5;
const INFANTRY_OVERTAKE_REJOIN: usize = 6;

#[derive(Clone, Copy)]
pub(super) struct ProjectileBurst {
    target: UnitId,
    weapon_slot: usize,
    shots: u32,
    pub(super) recovery: Tick,
}

pub(super) struct WeaponHit {
    attacker: UnitId,
    target: UnitId,
    damage: f64,
    prone_damage: f64,
    temporal: bool,
    direct_impact: Option<DirectImpact>,
}

struct DirectImpact {
    owner: PlayerId,
    rule: RuleId,
    weapon_slot: usize,
    base_damage: f64,
}

fn weapon_slots(rule: &ObjectRule) -> [Option<&WeaponRule>; 4] {
    [
        rule.primary.as_ref(),
        rule.secondary.as_ref(),
        rule.elite_primary.as_ref(),
        rule.elite_secondary.as_ref(),
    ]
}

fn active_weapons(rule: &ObjectRule, veteran_level: u8) -> [Option<&WeaponRule>; 2] {
    let [primary, secondary, elite_primary, elite_secondary] = weapon_slots(rule);
    if veteran_level >= 2 {
        [elite_primary.or(primary), elite_secondary.or(secondary)]
    } else {
        [primary, secondary]
    }
}

impl State {
    pub(super) fn apply_order(
        &mut self,
        owner: PlayerId,
        mut kind: OrderType,
        ids: Vec<UnitId>,
        mut target: Option<OrderTarget>,
        queued: bool,
    ) -> Result<(), Rejection> {
        if ids.is_empty() {
            return Err(Rejection::InvalidTarget);
        }
        for &id in &ids {
            let unit = self.unit_owned_by(id, owner)?;
            let rule = &self.rules[unit.rule];
            if kind == OrderType::Capture && !(rule.capturer || rule.name.ends_with("ENGINEER")) {
                return Err(Rejection::InvalidTarget);
            }
        }
        if matches!(kind, OrderType::Deploy | OrderType::DeploySelected) {
            let deploy_only = kind == OrderType::DeploySelected
                && ids.iter().any(|&id| {
                    self.unit(id)
                        .is_some_and(|unit| self.rules[unit.rule].deployer && !unit.deployed)
                });
            let mut first_error = None;
            for id in ids {
                if deploy_only
                    && self
                        .unit(id)
                        .is_some_and(|unit| self.rules[unit.rule].deployer && unit.deployed)
                {
                    continue;
                }
                if let Err(error) = self.deploy(id) {
                    first_error.get_or_insert(error);
                }
            }
            return first_error.map_or(Ok(()), Err);
        }
        if let Some(OrderTarget::Tile(tile)) = target {
            if matches!(kind, OrderType::Attack | OrderType::ForceAttack) {
                let building = self.map.index(tile).and_then(|index| self.occupied[index]);
                let occupant = building
                    .into_iter()
                    .chain(self.units.iter().enumerate().filter_map(|(index, unit)| {
                        let unit = unit.as_ref()?;
                        (unit.tile() == tile).then_some(index as UnitId)
                    }))
                    .find(|&id| {
                        self.unit(id).is_some_and(|unit| {
                            kind == OrderType::ForceAttack || self.hostile(owner, unit.owner)
                        })
                    });
                if let Some(id) = occupant {
                    target = Some(OrderTarget::Unit(id));
                } else {
                    kind = OrderType::AttackMove;
                }
            }
        }
        match (kind, target) {
            (
                OrderType::Move | OrderType::ForceMove | OrderType::AttackMove | OrderType::Gather,
                Some(OrderTarget::Tile(tile)),
            ) => {
                if self.map.tile(tile).is_none() {
                    return Err(Rejection::InvalidTarget);
                }
            }
            (
                OrderType::Attack | OrderType::ForceAttack | OrderType::Capture,
                Some(OrderTarget::Unit(id)),
            ) => {
                let unit = self.unit(id).ok_or(Rejection::MissingUnit(id))?;
                if kind != OrderType::ForceAttack && !self.hostile(owner, unit.owner) {
                    return Err(Rejection::InvalidTarget);
                }
                if kind == OrderType::Capture && self.rules[unit.rule].object_type != BUILDING {
                    return Err(Rejection::InvalidTarget);
                }
            }
            (OrderType::ForceAttack, Some(OrderTarget::Tile(tile)))
                if self.map.tile(tile).is_some() => {}
            (
                OrderType::Guard | OrderType::GuardArea | OrderType::Stop | OrderType::Scatter,
                None,
            ) => {}
            _ => return Err(Rejection::InvalidTarget),
        }
        let mut scatter_destinations = Vec::new();
        for id in ids {
            if let (OrderType::Attack | OrderType::ForceAttack, Some(OrderTarget::Unit(target))) =
                (kind, target)
            {
                let source = self.unit(id).expect("validated unit");
                if source.deployed && !self.target_in_weapon_range(source, target) {
                    continue;
                }
            }
            let (kind, target) = if let (
                OrderType::Attack | OrderType::ForceAttack,
                Some(OrderTarget::Unit(target_id)),
            ) = (kind, target)
                && let Some(target) = self.unit(target_id)
                && let Some(source) = self.unit(id)
                && self.weapon(source, target).is_none()
                && self.rules[source.rule].object_type != BUILDING
            {
                (OrderType::Move, Some(OrderTarget::Tile(target.tile())))
            } else {
                (kind, target)
            };
            let source = self.unit(id).expect("validated unit");
            if source.deployed
                && self.rules[source.rule].object_type == INFANTRY
                && matches!(
                    kind,
                    OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                )
            {
                // Deployment disables movement. An invalid new order leaves
                // the current guard mode and tasks intact.
                continue;
            }
            let starts_guard_mode = kind == OrderType::Guard && !self.rules[source.rule].harvester;
            let kind = if starts_guard_mode {
                OrderType::GuardArea
            } else {
                kind
            };
            let order = if kind == OrderType::Scatter {
                let Some(destination) =
                    self.scatter_destination(id, &scatter_destinations, &[], false)
                else {
                    continue;
                };
                scatter_destinations.push(destination);
                Order {
                    kind: OrderType::Move,
                    target: Some(OrderTarget::Tile(destination)),
                    pursuit_at_issue: None,
                }
            } else {
                Order {
                    kind,
                    target,
                    pursuit_at_issue: match target {
                        Some(OrderTarget::Unit(target))
                            if matches!(kind, OrderType::Attack | OrderType::ForceAttack) =>
                        {
                            self.unit(target).and_then(|victim| {
                                self.weapon(self.unit(id).expect("validated unit"), victim)
                                    .map(|weapon| LastPursuitTarget {
                                        tile: victim.tile(),
                                        checked_at: self.tick,
                                        range: weapon.range,
                                        cell_rangefinding: weapon.cell_rangefinding,
                                    })
                            })
                        }
                        _ => None,
                    },
                }
            };
            let rule = &self.rules[self.unit(id).expect("validated unit").rule];
            if rule.object_type == BUILDING
                && matches!(kind, OrderType::Move | OrderType::ForceMove)
                && !rule.undeploys_into.is_empty()
                && (!rule.yard || self.mcv_repacks)
            {
                self.deploy(id)?;
                let unit = self.units[id as usize].as_mut().expect("packing building");
                if queued && unit.order.target.is_some() {
                    if unit.queued.len() < 32 {
                        unit.queued.push_back(order);
                    }
                } else {
                    unit.order(order, self.tick);
                    unit.queued.clear();
                }
                continue;
            }
            let finishing_pursuit = self.unit(id).is_some_and(|unit| {
                (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    || (unit.order.kind == OrderType::GuardArea
                        && (unit.auto_target.is_some() || unit.returning_to_guard)
                        && (unit.waypoint.is_some()
                            || (unit.returning_to_guard && unit.pending_movement_order.is_some()))))
                    && (!unit.at_waypoint(self.tick) || unit.next_waypoint == self.tick)
            });
            let finishing_attack = self.unit(id).is_some_and(|unit| {
                let rule = &self.rules[unit.rule];
                let starting_infantry_pursuit = rule.object_type == INFANTRY
                    && unit.next_repath == self.tick
                    && unit.destination.is_none();
                let replacing_passive_attack = rule.drive.is_some()
                    && !queued
                    && unit.auto_target.is_some()
                    && !unit.drive.continuing_waypoint()
                    && (matches!(
                        order.kind,
                        OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                    ) || (matches!(order.kind, OrderType::Attack | OrderType::ForceAttack)
                        && matches!(unit.order.kind, OrderType::Guard | OrderType::GuardArea)));
                let replacing_attack_move_attack = rule.drive.is_some()
                    && !queued
                    && unit.order.kind == OrderType::AttackMove
                    && unit.auto_target.is_some()
                    && !unit.drive.continuing_waypoint()
                    && matches!(order.kind, OrderType::Attack | OrderType::ForceAttack);
                (self.has_attack_to_finish(unit)
                    || replacing_passive_attack
                    || replacing_attack_move_attack)
                    && (unit.order.kind != order.kind
                        || unit.order.target != order.target
                        || starting_infantry_pursuit)
            });
            let unit = self.units[id as usize].as_mut().expect("validated unit");
            // The guard callback starts once the infantry move has settled.
            let finishing_move_for_guard = !queued
                && matches!(kind, OrderType::Guard | OrderType::GuardArea)
                && self.rules[unit.rule].object_type == INFANTRY
                && matches!(
                    unit.order.kind,
                    OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                )
                && (unit.waypoint.is_some() || unit.next_waypoint == self.tick);
            if self.rules[unit.rule].drive.is_some()
                && !queued
                && matches!(order.kind, OrderType::Attack | OrderType::ForceAttack)
                && (unit.drive.continuing_waypoint()
                    || unit.factory_departure.is_some()
                    || (unit.auto_target.is_some()
                        && matches!(unit.order.kind, OrderType::Guard | OrderType::GuardArea))
                    || unit.order.kind == OrderType::AttackMove
                    || matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack))
            {
                unit.drive.speed_penalty = true;
            }
            if order.kind == OrderType::Stop {
                unit.drive.speed_penalty = false;
            }
            if !queued
                && self.rules[unit.rule].jumpjet.is_some()
                && let Some(departure) = &mut unit.factory_departure
                && self.tick > departure.ready_at
            {
                departure.rally_replaced = true;
            }
            if let Some(egress) = &mut unit.egress {
                if !queued {
                    if egress.cleared_factory {
                        egress.cancel_rally = true;
                        egress.order_received_at_waypoint = !egress.moving;
                    }
                    unit.queued.clear();
                }
                if unit.queued.len() < 32 {
                    unit.queued.push_back(order);
                }
            } else if let Some(departure) = unit.factory_departure.filter(|job| !job.rally_replaced)
            {
                if !queued {
                    unit.queued.clear();
                    unit.pending_movement_order = None;
                    unit.pending_move_plan = None;
                    if departure.ramp.is_none()
                        && unit.drive.travelling_to_waypoint()
                        && order.kind == OrderType::AttackMove
                        && matches!(order.target, Some(OrderTarget::Tile(_)))
                    {
                        // Past the ramp, the exit task can hand off its current
                        // movement step to a replacement attack-move.
                        unit.pending_movement_order = Some((order, self.tick));
                        continue;
                    }
                    if departure.ramp.is_none()
                        && (unit.drive.waiting_on_curve() || unit.drive.turning_to_waypoint())
                    {
                        unit.factory_departure
                            .as_mut()
                            .expect("factory departure")
                            .cancel_rally = true;
                    }
                }
                if unit.queued.len() < 32 {
                    unit.queued.push_back(order);
                }
            } else if !queued && unit.jumpjet_motion.cancel_goal.is_some() {
                unit.queued.clear();
                unit.queued.push_back(order);
            } else if !queued
                && (unit.drive.continuing_waypoint()
                    || ((order.kind == OrderType::AttackMove
                        || matches!(order.kind, OrderType::Guard | OrderType::GuardArea)
                            && unit.pursuing_last_target
                            && unit.drive.carry > 0.0)
                        && unit.drive.turning_at_blocked_waypoint(unit.tile())))
                && (matches!(
                    kind,
                    OrderType::Scatter | OrderType::Guard | OrderType::GuardArea
                ) || (order.kind == OrderType::AttackMove
                    && matches!(
                        unit.order.kind,
                        OrderType::AttackMove | OrderType::Attack | OrderType::ForceAttack
                    )))
            {
                unit.drive.stop_in_range = true;
                unit.pending_move_plan = None;
                unit.pending_movement_order = Some((order, self.tick));
                unit.queued.clear();
            } else if !queued
                && kind == OrderType::AttackMove
                && unit.order.kind == OrderType::AttackMove
                && self.rules[unit.rule].drive.is_some()
                && (unit.drive.waiting_to_follow() && unit.order.target == order.target
                    || unit.auto_target.is_some()
                        && (unit
                            .opportunity_target
                            .is_none_or(|(target, _)| unit.auto_target != Some(target))
                            || unit.destination.is_none()
                                && (unit.projectile_burst.is_some()
                                    || unit.next_fire > self.tick + 1
                                    || unit.last_fire.is_some_and(|fired| fired + 1 == self.tick))
                            || unit.attack_move_fired
                                && unit.next_fire > self.tick + 1
                                && unit.at_waypoint(self.tick)))
            {
                // A repeated attack-move can replace a blocked move or an
                // active attack child, even when the destination is unchanged.
                if (unit.projectile_burst.is_some() || unit.next_fire > self.tick + 1)
                    && unit.auto_target.is_some_and(|target| {
                        unit.opportunity_target.is_some_and(|(id, _)| id == target)
                    })
                {
                    // Cancelling the attack child clears the shared attack state.
                    // The opportunity task still occupies its scan slot.
                    unit.attack_move_interruption = AttackMoveInterruption::DormantOpportunity;
                }
                self.retarget_driver(id, order);
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                unit.desired_aim = unit.drive.heading;
                unit.queued.clear();
                unit.next_repath = self.tick + 1;
            } else if !queued
                && order.kind == OrderType::AttackMove
                && (unit.order.kind == OrderType::AttackMove
                    || ((unit.drive.waiting_on_curve() || unit.drive.waiting_to_follow())
                        && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)))
                && unit.order.target != order.target
                && unit.drive.carry > 0.0
                && (!unit.path.is_empty() || unit.drive.waiting_to_retry(self.tick))
            {
                // A replacement issued while the driver is planning keeps
                // the unused distance from the last completed waypoint.
                let cancelling_attack = unit.auto_target.is_some();
                let opportunity = unit
                    .opportunity_target
                    .and_then(|(target, _)| (unit.auto_target == Some(target)).then_some(target));
                self.retarget_driver(id, order);
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                if cancelling_attack {
                    unit.desired_aim = unit.drive.heading;
                    Self::rotate_turret(unit, &self.rules[unit.rule]);
                }
                if let Some(target) = opportunity {
                    // The shared attack state ends with the old move. The
                    // opportunity task can aim again on the next update.
                    unit.opportunity_target = Some((target, self.tick));
                    unit.passive_target_acquired = self.tick;
                }
                unit.queued.clear();
                unit.next_repath = self.tick + 1;
            } else if !queued
                && matches!(order.kind, OrderType::Move | OrderType::ForceMove)
                && unit.drive.stop_in_range
                && unit.pending_movement_order.is_some_and(|(pending, _)| {
                    matches!(
                        pending.kind,
                        OrderType::Deploy | OrderType::Move | OrderType::ForceMove
                    )
                })
            {
                // The movement task is already stopping for a deployment. A new
                // move replaces that deployment and waits for the same waypoint.
                unit.pending_movement_order = Some((order, self.tick));
                unit.queued.clear();
            } else if !queued
                && matches!(unit.order.kind, OrderType::Move | OrderType::ForceMove)
                && matches!(order.kind, OrderType::Move | OrderType::ForceMove)
                && unit.drive.continuing_waypoint()
                && !unit.drive.cancel_for_attack
                && let Some(OrderTarget::Tile(goal)) = order.target
            {
                self.redirect_driver_move(id, order, goal);
            } else if !queued
                && matches!(unit.order.kind, OrderType::Move | OrderType::ForceMove)
                && matches!(order.kind, OrderType::Move | OrderType::ForceMove)
                && self.rules[unit.rule].object_type == INFANTRY
                && self.rules[unit.rule].jumpjet.is_none()
                && let Some(waypoint) = unit.waypoint
                && let Some(OrderTarget::Tile(goal)) = order.target
            {
                // A new move updates the route from the reserved waypoint
                // without interrupting the step already in progress.
                let mut path = self
                    .map
                    .find_route(waypoint, goal, true, |point| self.blocked(point));
                let unit = self.units[id as usize].as_mut().expect("existing infantry");
                if !path.is_empty() || waypoint == goal {
                    path.push_front(waypoint);
                    unit.path = path;
                    unit.order = order;
                    unit.destination = Some(goal);
                }
                unit.auto_target = None;
                unit.queued.clear();
            } else if !queued
                && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                && matches!(
                    order.kind,
                    OrderType::Attack
                        | OrderType::ForceAttack
                        | OrderType::Move
                        | OrderType::ForceMove
                        | OrderType::AttackMove
                )
                && unit.order.target != order.target
                && unit.jumpjet_motion.goal.is_some()
            {
                let stationary_bombing = self.rules[unit.rule].jumpjet.is_some_and(|jet| {
                    jet.balloon_hover
                        && !jet.hover_attack
                        && unit.jumpjet_motion.attack_stop.is_some()
                }) && order
                    .pursuit_at_issue
                    .is_some_and(|target| target.tile == unit.tile());
                unit.order(order, self.tick);
                unit.queued.clear();
                if matches!(order.kind, OrderType::Attack | OrderType::ForceAttack) {
                    unit.next_repath = self.tick + 1 + Tick::from(stationary_bombing);
                    if stationary_bombing {
                        unit.jumpjet_motion.stop();
                    } else {
                        unit.jumpjet_motion.redirect_attack(self.tick);
                    }
                } else {
                    unit.jumpjet_motion.goal = None;
                }
            } else if !queued
                && matches!(
                    unit.order.kind,
                    OrderType::Attack
                        | OrderType::ForceAttack
                        | OrderType::AttackMove
                        | OrderType::Move
                        | OrderType::ForceMove
                )
                && matches!(order.kind, OrderType::Attack | OrderType::ForceAttack)
                && (unit.order.target != order.target
                    || unit.pending_movement_order.is_some_and(|(pending, _)| {
                        pending.kind != order.kind || pending.target != order.target
                    }))
                && (unit.drive.continuing_waypoint()
                    || unit.drive.turning_at_blocked_waypoint(unit.tile()))
            {
                unit.drive.cancel_for_attack = true;
                unit.pending_movement_order = Some((order, self.tick));
                unit.queued.clear();
            } else if !queued
                && unit.order.kind == OrderType::AttackMove
                && matches!(order.kind, OrderType::Attack | OrderType::ForceAttack)
                && unit.jumpjet_motion.goal.is_some()
            {
                unit.jumpjet_motion.cancel_goal.get_or_insert(unit.tile());
                unit.queued.clear();
                unit.queued.push_back(order);
            } else if queued
                && (unit.order.target.is_some()
                    || unit.move_aside.is_some()
                    || unit.survivor_scatter.is_some())
            {
                if unit.queued.len() < 32 {
                    unit.queued.push_back(order);
                }
            } else if finishing_attack
                || unit.move_aside.is_some_and(drive::MoveAside::has_step)
                || matches!(
                    unit.survivor_scatter,
                    Some(crew::SurvivorScatter::Moving(_))
                )
                || finishing_move_for_guard
                || self.rules[unit.rule].object_type == INFANTRY
                    && ((matches!(kind, OrderType::Move | OrderType::ForceMove)
                        && unit.order.kind == OrderType::AttackMove
                        && unit.waypoint.is_some())
                        || (kind == OrderType::AttackMove
                            && (finishing_pursuit
                                || unit.auto_target.is_some()
                                || (matches!(
                                    unit.order.kind,
                                    OrderType::Move | OrderType::ForceMove
                                ) && unit.waypoint.is_some())
                                || (unit.order.kind == OrderType::AttackMove
                                    && (!unit.path.is_empty()
                                        || (unit.pending_movement_order.is_some()
                                            && unit.next_waypoint == self.tick)))))
                        || (matches!(kind, OrderType::Attack | OrderType::ForceAttack)
                            && (finishing_pursuit
                                || matches!(
                                    unit.order.kind,
                                    OrderType::Move | OrderType::AttackMove
                                ) && (unit.waypoint.is_some()
                                    || unit.waiting_for_waypoint.is_some()
                                    || (unit.pending_movement_order.is_some()
                                        && unit.next_waypoint == self.tick)))))
            {
                let plan_from = unit.waypoint.unwrap_or_else(|| unit.tile());
                let plan = match (order.kind, order.target) {
                    (OrderType::AttackMove, Some(OrderTarget::Tile(goal)))
                        if self.rules[unit.rule].object_type == INFANTRY =>
                    {
                        // The new movement task can plan from the waypoint
                        // where the old task is about to stop.
                        let path = self
                            .map
                            .find_route(plan_from, goal, true, |point| self.blocked(point));
                        (!path.is_empty()).then_some((plan_from, path))
                    }
                    _ => None,
                };
                let unit = self.units[id as usize].as_mut().expect("validated unit");
                unit.pending_move_plan = plan;
                unit.pending_movement_order = Some((order, self.tick));
                unit.queued.clear();
            } else if unit.order.kind != order.kind
                || unit.order.target != order.target
                || starts_guard_mode
                || unit.retaliation_pending
                || unit.move_aside.is_some()
                || unit.survivor_scatter.is_some()
            {
                let finishing_infantry_move = self.rules[unit.rule].object_type == INFANTRY
                    && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                    && self.tick <= unit.next_waypoint;
                let replacing_blocked_drive = matches!(
                    unit.order.kind,
                    OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                ) && (unit.drive.waiting_to_follow()
                    || unit.drive.waiting_on_curve());
                if replacing_blocked_drive
                    && matches!(order.kind, OrderType::Attack | OrderType::ForceAttack)
                {
                    // The blocked movement task ends before the replacement
                    // attack can start aiming.
                    unit.pending_movement_order = Some((order, self.tick));
                    unit.queued.clear();
                    continue;
                }
                let replacing_attack_move_child = unit.order.kind == OrderType::AttackMove
                    && unit.auto_target.is_some()
                    && unit.drive.carry > 0.0;
                if self.rules[unit.rule].object_type == VEHICLE
                    && (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                        || unit.auto_target.is_some())
                {
                    unit.desired_aim = unit.drive.heading;
                }
                unit.order(order, self.tick);
                if matches!(order.kind, OrderType::Attack | OrderType::ForceAttack) {
                    // A move at its waypoint still needs its final locomotor tick.
                    unit.next_repath = self.tick
                        + Tick::from(
                            self.rules[unit.rule].drive.is_none() || replacing_attack_move_child,
                        )
                        + Tick::from(finishing_infantry_move);
                }
                unit.queued.clear();
            }
        }
        Ok(())
    }

    pub(super) fn scatter_destination(
        &mut self,
        id: UnitId,
        assigned: &[Point],
        excluded: &[Point],
        no_slopes: bool,
    ) -> Option<Point> {
        let unit = self.unit(id)?;
        let kind = self.rules[unit.rule].object_type;
        if !matches!(kind, INFANTRY | VEHICLE) || self.rules[unit.rule].air || unit.deployed {
            return None;
        }
        let center = unit.tile();
        let elevation = self.map.tile(center).map(|tile| tile.elevation);
        if elevation.is_none() && !no_slopes {
            return None;
        }
        let desired_subcell = unit.desired_subcell();
        let subcell = INFANTRY_SUBCELLS
            .iter()
            .position(|&offset| offset == desired_subcell);
        let mut candidates: Vec<_> = (0..9).collect();
        let mut fallback = None;
        while !candidates.is_empty() {
            let index = if candidates.len() > 1 {
                (self.engine_random.random() * (candidates.len() + 1) as f64) as usize
            } else {
                0
            };
            if index == candidates.len() {
                continue;
            }
            let offset = candidates.remove(index);
            let point = Point::new(center.x + offset % 3 - 1, center.y + offset / 3 - 1);
            if point == center
                || excluded.contains(&point)
                || self.map.tile(point).is_none_or(|tile| {
                    elevation.is_none_or(|height| tile.elevation.abs_diff(height) > 1)
                        || (no_slopes && tile.slope)
                })
            {
                continue;
            }
            fallback = Some(point);
            if assigned.contains(&point) || self.blocked(point) {
                continue;
            }
            let occupied = if kind == INFANTRY {
                self.ground_vehicle_at(point)
                    || subcell.is_some_and(|subcell| {
                        self.occupied_infantry_subcells(point, Some(id))[subcell]
                    })
                    || (no_slopes
                        && subcell.is_none()
                        && self.map_infantry_subcell_occupied(point, id, desired_subcell))
            } else {
                self.drive_obstructed(id, point)
            };
            if !occupied {
                return Some(point);
            }
        }
        fallback
    }

    fn transition_placement(
        &self,
        id: UnitId,
        to: RuleId,
        waypoint: Option<Point>,
    ) -> (Point, bool) {
        let unit = self.unit(id).expect("existing unit");
        let rule = &self.rules[to];
        let tile = waypoint.unwrap_or_else(|| unit.tile());
        if rule.object_type == BUILDING {
            let anchor = Point::new(
                tile.x - (rule.width - 1) / 2,
                tile.y - (rule.height - 1) / 2,
            );
            (anchor, self.can_place(unit.owner, to, anchor, true))
        } else {
            let current = &self.rules[unit.rule];
            (
                Point::new(
                    tile.x + (current.width - 1) / 2,
                    tile.y + (current.height - 1) / 2,
                ),
                true,
            )
        }
    }

    fn deploy(&mut self, id: UnitId) -> Result<(), Rejection> {
        let unit = self.unit(id).expect("validated unit");
        let rule = &self.rules[unit.rule];
        let transition = if !rule.deploys_into.is_empty() {
            self.names.get(&rule.deploys_into)
        } else if !rule.yard || self.mcv_repacks {
            self.names.get(&rule.undeploys_into)
        } else {
            None
        };
        if let Some(&target) = transition {
            if unit.pending_deploy.is_some() {
                return Ok(());
            }
            let waypoint = unit.drive.waypoint();
            if !self.transition_placement(id, target, waypoint).1 {
                return Err(Rejection::InvalidPlacement);
            }
            if waypoint.is_some() && unit.destination.is_some() {
                let unit = self.units[id as usize].as_mut().expect("moving deployer");
                unit.drive.stop_in_range = true;
                unit.queued.clear();
                unit.pending_movement_order = Some((
                    Order {
                        kind: OrderType::Deploy,
                        target: None,
                        pursuit_at_issue: None,
                    },
                    self.tick,
                ));
                return Ok(());
            }
            let delay =
                if rule.object_type == BUILDING && self.rules[target].object_type != BUILDING {
                    // The pack task starts its wait on the following tick.
                    (f64::from(BASE_TICK_RATE) * self.general.build_up * 60.0).floor() as Tick + 1
                } else if rule.drive.is_some() {
                    0
                } else {
                    DEPLOY_TICKS
                };
            let unit = self.units[id as usize].as_mut().expect("validated unit");
            unit.pending_deploy = Some(self.tick + delay);
            unit.order(
                Order {
                    kind: OrderType::Stop,
                    target: None,
                    pursuit_at_issue: None,
                },
                self.tick,
            );
        } else if rule.deployer {
            let order = Order {
                kind: OrderType::Deploy,
                target: None,
                pursuit_at_issue: None,
            };
            if unit.egress.is_some() {
                let unit = self.units[id as usize].as_mut().expect("validated unit");
                unit.queued.clear();
                unit.queued.push_back(order);
                if let Some(egress) = &mut unit.egress {
                    egress.cancel_rally = egress.cleared_factory;
                }
                return Ok(());
            }
            let finishing_waypoint = unit.next_waypoint == self.tick && unit.destination.is_some();
            if self.has_attack_to_finish(unit) || !unit.at_waypoint(self.tick) || finishing_waypoint
            {
                let unit = self.units[id as usize].as_mut().expect("validated unit");
                unit.queued.clear();
                unit.pending_movement_order = Some((order, self.tick));
                return Ok(());
            }
            let idle = Order::idle(rule);
            let unit = self.units[id as usize].as_mut().expect("validated unit");
            unit.order(idle, self.tick);
            unit.queued.clear();
            unit.deployed = !unit.deployed;
        } else {
            return Err(Rejection::InvalidTarget);
        }
        Ok(())
    }

    fn complete_deploy(&mut self, id: UnitId) {
        let unit = self.unit(id).expect("existing unit");
        let owner = unit.owner;
        let rule = &self.rules[unit.rule];
        let from_hp = rule.hp;
        let hp = unit.hp;
        let repacking = rule.object_type == BUILDING;
        let name = if rule.deploys_into.is_empty() {
            &rule.undeploys_into
        } else {
            &rule.deploys_into
        };
        let target = self.names[name];
        let (tile, valid) = self.transition_placement(id, target, None);
        if !valid {
            self.units[id as usize]
                .as_mut()
                .expect("existing unit")
                .pending_deploy = None;
            return;
        }
        let movement = (repacking
            && matches!(unit.order.kind, OrderType::Move | OrderType::ForceMove))
        .then_some(unit.order);
        let queued = if movement.is_some() {
            std::mem::take(
                &mut self.units[id as usize]
                    .as_mut()
                    .expect("packing building")
                    .queued,
            )
        } else {
            VecDeque::new()
        };
        self.remove(id, EventKind::Unspawn);
        let new_id = self.spawn(owner, target, tile);
        let deployed_hp =
            ((i64::from(hp) * i64::from(self.rules[target].hp) / i64::from(from_hp)) as i32).max(1);
        self.set_hit_points(new_id, deployed_hp);
        if repacking {
            let unit = self.units[new_id as usize].as_mut().expect("repacked unit");
            unit.drive.heading = 180.0;
            if let Some(order) = movement {
                unit.order(order, self.tick);
                unit.queued = queued;
            }
        }
    }

    fn advance_deployment(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing unit");
        let Some(ready) = unit.pending_deploy else {
            return false;
        };
        let facing_deploy_direction = if let Some(drive) = &self.rules[unit.rule].drive {
            self.units[id as usize]
                .as_mut()
                .expect("deploying vehicle")
                .drive
                .turn_toward(180.0, drive.turn_rate)
        } else {
            true
        };
        if self.tick >= ready && facing_deploy_direction {
            self.complete_deploy(id);
        }
        true
    }

    fn distance_to(&self, from: &Unit, to: &Unit) -> f64 {
        let source = &self.rules[from.rule];
        let target = &self.rules[to.rule];
        let dx = from.x - to.x + f64::from(source.width - target.width) / 2.0;
        let dy = from.y - to.y + f64::from(source.height - target.height) / 2.0;
        dx * dx + dy * dy
    }

    fn weapon_distance(&self, from: &Unit, to: &Unit, weapon: &WeaponRule) -> f64 {
        if !weapon.cell_rangefinding {
            let altitude = if self.rules[from.rule].jumpjet.is_some() {
                0.0
            } else {
                (self.weapon_altitude(from) - self.weapon_altitude(to)) / 256.0
            };
            return self.distance_to(from, to) + altitude.powi(2);
        }
        let source = from.tile();
        let target_rule = &self.rules[to.rule];
        if target_rule.object_type != BUILDING {
            let dx = f64::from(source.x) - to.x;
            let dy = f64::from(source.y) - to.y;
            return dx * dx + dy * dy;
        }
        self.footprint_distance_squared(from, to)
    }

    fn footprint_distance_squared(&self, from: &Unit, to: &Unit) -> f64 {
        self.footprint_distance_from(from.tile(), from.rule, to)
    }

    fn footprint_distance_from(&self, source: Point, source_rule: RuleId, to: &Unit) -> f64 {
        let target = to.tile();
        let source_rule = &self.rules[source_rule];
        let target_rule = &self.rules[to.rule];
        let dx = (target.x - source.x - source_rule.width + 1)
            .max(source.x - target.x - target_rule.width + 1)
            .max(0);
        let dy = (target.y - source.y - source_rule.height + 1)
            .max(source.y - target.y - target_rule.height + 1)
            .max(0);
        f64::from(dx * dx + dy * dy)
    }

    pub(super) fn weapon_altitude(&self, unit: &Unit) -> f64 {
        if self.is_airborne(unit) {
            return unit.altitude;
        }
        let rule = &self.rules[unit.rule];
        let x = unit.x + f64::from(rule.width - 1) / 2.0;
        let y = unit.y + f64::from(rule.height - 1) / 2.0;
        self.map.elevation_at(unit.tile(), x, y) * advanced::TILE_HEIGHT
    }

    pub(super) fn projectile_position(&self, unit: &Unit) -> [f64; 3] {
        let rule = &self.rules[unit.rule];
        [
            unit.x + f64::from(rule.width - 1) / 2.0,
            unit.y + f64::from(rule.height - 1) / 2.0,
            self.weapon_altitude(unit),
        ]
    }

    fn can_finish_fire_up(&self, attacker: &Unit) -> bool {
        let Some(target) = attacker
            .fire_windup
            .and_then(|(id, _)| self.unit(id))
            .filter(|unit| unit.jump.is_none())
        else {
            return false;
        };
        self.weapon(attacker, target)
            .is_some_and(|weapon| self.in_weapon_range(attacker, target, weapon))
    }

    fn has_attack_to_finish(&self, unit: &Unit) -> bool {
        if unit.retaliation_pending {
            return false;
        }
        unit.fire_windup.is_some()
            || unit.last_fire == self.tick.checked_sub(1)
            || (self.rules[unit.rule].object_type == INFANTRY
                && matches!(unit.order.kind, OrderType::Guard | OrderType::GuardArea)
                && unit.auto_target.is_some())
            || (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                && matches!(unit.order.target, Some(OrderTarget::Unit(_))))
    }

    fn weapon_range(&self, attacker: &Unit, target: &Unit, weapon: &WeaponRule) -> f64 {
        self.weapon_range_at_altitude(self.weapon_altitude(attacker), target, weapon)
    }

    fn weapon_range_at_altitude(&self, altitude: f64, target: &Unit, weapon: &WeaponRule) -> f64 {
        let rule = &self.rules[target.rule];
        let foundation = f64::from(rule.width) + f64::from(rule.height);
        let foundation_bonus = if rule.object_type == BUILDING
            && weapon.foundation_range_bonus
            && (!weapon.ivan_bomb || foundation <= 2.0)
        {
            foundation / 4.0
        } else {
            0.0
        };
        let elevation_bonus = self
            .general
            .elevation_range
            .filter(|rules| weapon.subject_to_elevation && rules.increment > 0.0)
            .map_or(0.0, |rules| {
                let height = (altitude - self.weapon_altitude(target)) / advanced::TILE_HEIGHT;
                (height.max(0.0) / rules.increment)
                    .floor()
                    .min(rules.bonus_cap)
                    * rules.increment_bonus
            });
        weapon.range + foundation_bonus + elevation_bonus
    }

    pub(super) fn in_weapon_range_from_tile(
        &self,
        attacker: &Unit,
        target: &Unit,
        weapon: &WeaponRule,
        point: Point,
    ) -> bool {
        let x = f64::from(point.x);
        let y = f64::from(point.y);
        let altitude = self.map.elevation_at(point, x, y) * advanced::TILE_HEIGHT;
        let range = self.weapon_range_at_altitude(altitude, target, weapon);
        let distance = if weapon.cell_rangefinding {
            self.footprint_distance_from(point, attacker.rule, target)
        } else {
            let [target_x, target_y, target_altitude] = self.projectile_position(target);
            (x - target_x).powi(2)
                + (y - target_y).powi(2)
                + ((altitude - target_altitude) / 256.0).powi(2)
        };
        distance <= range.powi(2) && distance >= weapon.min_range.powi(2)
    }

    pub(super) fn in_weapon_range(
        &self,
        attacker: &Unit,
        target: &Unit,
        weapon: &WeaponRule,
    ) -> bool {
        let range = self.weapon_range(attacker, target, weapon);
        let distance = self.weapon_distance(attacker, target, weapon);
        distance <= range * range && distance >= weapon.min_range * weapon.min_range
    }

    fn approach(&self, from: Point, target: &Unit) -> Point {
        let rule = &self.rules[target.rule];
        let anchor = target.tile();
        if rule.object_type != BUILDING {
            return anchor;
        }
        (-1..=rule.height)
            .flat_map(|y| (-1..=rule.width).map(move |x| (x, y)))
            .filter(|&(x, y)| x == -1 || x == rule.width || y == -1 || y == rule.height)
            .map(|(x, y)| Point::new(anchor.x + x, anchor.y + y))
            .filter(|&point| self.map.walkable(point) && !self.blocked(point))
            .min_by_key(|&point| from.distance_squared(point))
            .unwrap_or(anchor)
    }

    pub(super) fn weapon(&self, attacker: &Unit, target: &Unit) -> Option<&WeaponRule> {
        let rule = &self.rules[attacker.rule];
        if rule.garrisonable {
            return None;
        }
        let target_rule = &self.rules[target.rule];
        let [primary, secondary] = active_weapons(rule, attacker.veteran_level);
        let compatible = |w: &&WeaponRule| {
            !w.never_use
                && !w.bomb_disarm
                && (if self.is_airborne(target) {
                    w.anti_air
                } else {
                    w.anti_ground
                })
                && w.verses
                    .get(target_rule.armor)
                    .is_none_or(|multiplier| *multiplier > 0.0)
        };
        let first = if attacker.deployed {
            secondary.or(primary)
        } else {
            primary
        };
        first.filter(compatible).or_else(|| {
            (!rule.deployer)
                .then_some(secondary)
                .flatten()
                .filter(compatible)
        })
    }

    pub(super) fn acquire_driving_attack_move_target(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("moving attacker");
        if unit.order.kind != OrderType::AttackMove
            || unit
                .destination
                .is_some_and(|goal| unit.order.target != Some(OrderTarget::Tile(goal)))
        {
            return false;
        }
        // The move task checks weapon readiness before the armed trait
        // advances its cooldown and the opportunity task runs.
        let target = (unit.next_fire <= self.tick)
            .then(|| self.auto_scan(id))
            .flatten();
        if let Some(target) = target {
            let unit = self.units[id as usize].as_mut().expect("moving attacker");
            unit.auto_target = Some(target);
            unit.attack_move_fired = false;
            return true;
        }
        false
    }

    fn auto_scan(&self, id: UnitId) -> Option<UnitId> {
        let attacker = self.unit(id)?;
        self.auto_scan_for_order(id, attacker, attacker.order.kind)
    }

    fn auto_scan_for_order(&self, id: UnitId, attacker: &Unit, order: OrderType) -> Option<UnitId> {
        let rule = &self.rules[attacker.rule];
        if (rule.can_passively_attack == Some(false) && order != OrderType::AttackMove)
            || (rule.primary.is_none() && rule.secondary.is_none())
        {
            return None;
        }
        let guard_range = rule
            .primary
            .iter()
            .chain(&rule.secondary)
            .filter(|weapon| weapon.never_use)
            .fold(rule.guard_range, |range, weapon| range.max(weapon.range));
        self.units
            .iter()
            .enumerate()
            .filter_map(|(index, unit)| {
                let target = unit.as_ref()?;
                if target.jump.is_some()
                    || target.crashing.is_some()
                    || target.owner == NEUTRAL_PLAYER
                    || !self.hostile(attacker.owner, target.owner)
                    || self.rules[target.rule].passive_target == Some(false)
                {
                    return None;
                }
                let weapon = self.weapon(attacker, target)?;
                let target_rule = &self.rules[target.rule];
                if order != OrderType::GuardArea
                    && let Some(limit) = rule.guard_scan_radius
                {
                    let from = attacker.tile();
                    let to = target.tile();
                    let dx =
                        (to.x - from.x - rule.width + 1).max(from.x - to.x - target_rule.width + 1);
                    let dy = (to.y - from.y - rule.height + 1)
                        .max(from.y - to.y - target_rule.height + 1);
                    if f64::from(dx.max(dy)) > limit {
                        return None;
                    }
                }
                let distance = self.distance_to(attacker, target);
                let guard_scan_range = (2.0 * weapon.range.max(guard_range) - 1.0).clamp(0.0, 15.0);
                let scan_range = if order == OrderType::GuardArea {
                    guard_scan_range
                } else {
                    self.weapon_range(attacker, target, weapon)
                };
                if let Some(anchor) = attacker.guard_anchor {
                    // A deployed unit still uses the guard radius around its
                    // anchor. It can only engage from its current position.
                    let dx = f64::from(anchor.x) - target.x;
                    let dy = f64::from(anchor.y) - target.y;
                    if dx * dx + dy * dy > guard_scan_range * guard_scan_range {
                        return None;
                    }
                }
                let weapon_distance = self.weapon_distance(attacker, target, weapon);
                (weapon_distance <= scan_range * scan_range
                    && weapon_distance >= weapon.min_range * weapon.min_range)
                    .then(|| {
                        let score = self.general.threat.map_or(-distance, |weights| {
                            self.threat_score(
                                id,
                                attacker,
                                target,
                                weapon,
                                distance.sqrt(),
                                weights,
                            )
                        });
                        (index as UnitId, score)
                    })
            })
            .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(index, _)| index)
    }

    fn threat_score(
        &self,
        attacker_id: UnitId,
        attacker: &Unit,
        target: &Unit,
        weapon: &WeaponRule,
        distance: f64,
        weights: ThreatWeights,
    ) -> f64 {
        let target_rule = &self.rules[target.rule];
        let attacker_armor = self.rules[attacker.rule].armor;
        let counter_effectiveness = active_weapons(target_rule, target.veteran_level)
            .into_iter()
            .flatten()
            .filter_map(|weapon| weapon.verses.get(attacker_armor).copied())
            .fold(0.0, f64::max);
        let retaliation = if (target.order.target == Some(OrderTarget::Unit(attacker_id))
            && !target.pursuing_last_target)
            || target.auto_target == Some(attacker_id)
            || target.attack_move_interruption == AttackMoveInterruption::None
                && target
                    .opportunity_target
                    .is_some_and(|(victim, acquired)| victim == attacker_id && acquired < self.tick)
        {
            -1.0
        } else {
            1.0
        };
        retaliation * counter_effectiveness * weights.target_effectiveness
            + target_rule.special_threat * weights.special
            + weapon.verses.get(target_rule.armor).copied().unwrap_or(0.0)
                * weights.my_effectiveness
            + (f64::from(target.hp) / f64::from(target_rule.hp.max(1))) * weights.strength
            + distance * weights.distance
    }

    fn update_target(&mut self, id: UnitId) -> Option<UnitId> {
        let unit = self.unit(id).expect("existing unit");
        let mut lost_windup_target = None;
        if let Some((target, ready)) = unit.fire_windup {
            let attack_move_rechecks_range = unit.order.kind == OrderType::AttackMove
                && self.rules[unit.rule].object_type == INFANTRY
                && self.rules[unit.rule].jumpjet.is_none()
                && self.tick >= ready;
            if self.visible_pursuit_target(unit, target).is_some()
                && (!attack_move_rechecks_range || self.target_in_weapon_range(unit, target))
            {
                return Some(target);
            }
            // The attack child can end before firing. Its parent can scan
            // again on this update if another target is in range.
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.fire_windup = None;
            unit.finish_projectile_burst(self.tick);
            unit.auto_target = None;
            lost_windup_target = Some(target);
        }
        let unit = self.unit(id).expect("existing unit");
        if let Some(OrderTarget::Unit(target)) = unit.order.target {
            if let Some(victim) = self.visible_pursuit_target(unit, target) {
                if (self.rules[unit.rule].object_type == INFANTRY
                    || self.rules[unit.rule].jumpjet.is_some()
                    || self.rules[unit.rule].drive.is_some())
                    && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && let Some(weapon) = self.weapon(unit, victim)
                {
                    let position = LastPursuitTarget {
                        tile: victim.tile(),
                        checked_at: self.tick,
                        range: weapon.range,
                        cell_rangefinding: weapon.cell_rangefinding,
                    };
                    let unit = self.units[id as usize].as_mut().expect("existing unit");
                    unit.last_pursuit_target = Some(position);
                }
                return Some(target);
            }
            // An attack can retain a target snapshot from an earlier update.
            // A same-tick order cannot start if its target has already gone.
            if (self.rules[unit.rule].object_type == INFANTRY
                || (self.rules[unit.rule].drive.is_some() && unit.drive.carry > 0.0))
                && unit.last_pursuit_target.is_none()
                && let Some(pursuit) = unit
                    .order
                    .pursuit_at_issue
                    .filter(|pursuit| pursuit.checked_at < self.tick)
            {
                let unit = self.units[id as usize].as_mut().expect("existing unit");
                unit.last_pursuit_target = Some(pursuit);
                unit.pursuing_last_target = true;
            }
            let unit = self.unit(id).expect("existing unit");
            if let Some(goal) = unit.destination
                && unit.last_pursuit_target.is_some_and(|last| last.tile == goal)
                && !unit.drive.continuing_waypoint()
                && unit.drive.carry > 0.0
                && (unit.drive.turning_at_blocked_waypoint(unit.tile())
                    || unit.drive.stop_in_range && unit.drive.preparing_waypoint())
                && unit.pending_movement_order.is_none()
                && !unit.pursuing_last_target
                && self.tick >= unit.pursuit_check_at
            {
                // The active turn retains the unused distance from its old
                // waypoint while pursuit switches from a unit to its tile.
                self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .drive
                    .stop_in_range = true;
                if self.drive_unit(id, goal) {
                    self.replan_active_driver(id, goal, None);
                    self.drive_unit(id, goal);
                }
                return None;
            }
            let unit = self.unit(id).expect("existing unit");
            let waiting_at_curve =
                unit.drive.waiting_on_curve() && unit.last_drive_range_check.is_some();
            if let Some(goal) = unit.destination.filter(|_| {
                unit.drive.continuing_waypoint()
                    || waiting_at_curve
                    || unit.drive.pursuit_goal_before_relocation.is_some()
                        && unit.drive.preparing_waypoint()
            }) && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
            {
                // A hit resolved after the last range check can leave the
                // movement task headed toward an older position.
                let target_lost_during_check = unit.last_drive_range_check.is_some_and(|checked| {
                    checked + 1 == self.tick
                        && unit
                            .last_pursuit_target
                            .is_some_and(|last| last.checked_at == checked && last.tile != goal)
                });
                let last_tile = (!unit.pursuing_last_target
                    && (self.tick >= unit.pursuit_check_at || target_lost_during_check))
                    .then(|| unit.last_pursuit_target.map_or(goal, |target| target.tile));
                if let Some(tile) = last_tile
                    && tile != goal
                    && self.replan_lost_pursuit_after_turn(id, tile)
                {
                    self.drive_unit(id, tile);
                    return None;
                }
                if !self.drive_unit(id, goal) {
                    let unit = self.unit(id).expect("existing driver");
                    if unit.pursuing_last_target
                        && unit.pursuit_retarget.is_none()
                        && unit.drive.travelling_to_waypoint()
                        && self.tick >= unit.pursuit_check_at
                        && unit
                            .last_pursuit_target
                            .is_some_and(|last| in_last_target_range(unit, last))
                    {
                        // The attack stops pursuing a lost target once it
                        // reaches firing range of the last known tile.
                        self.units[id as usize]
                            .as_mut()
                            .expect("existing driver")
                            .drive
                            .stop_in_range = true;
                    }
                    if let Some(tile) = last_tile
                        && (waiting_at_curve
                            || self
                                .unit(id)
                                .is_some_and(|unit| unit.drive.continuing_waypoint()))
                    {
                        // The move runs before its parent attack observes
                        // the lost target and updates the remaining route.
                        self.replan_active_driver(id, tile, None);
                    }
                    return None;
                }
                if let Some(tile) = self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .pursuit_retarget
                    .take()
                {
                    self.replan_active_driver(id, tile, None);
                    if !self.drive_unit(id, tile) {
                        return None;
                    }
                }
            }
            let unit = self.unit(id).expect("existing unit");
            if let Some(goal) = unit.jumpjet_motion.goal
                && let Some(jet) = self.rules[unit.rule].jumpjet
                && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
            {
                let stopping_bomb_run = jet.balloon_hover
                    && !jet.hover_attack
                    && unit.last_in_range_target == Some(target)
                    && unit.last_fire.is_some()
                    && self.unit(target).is_none();
                let pursuit = self.unit(target).and_then(|victim| {
                    (victim.last_teleport_at.is_some_and(|at| self.tick > at))
                        .then_some(unit.last_pursuit_target)
                        .flatten()
                });
                let stop = unit.jumpjet_motion.attack_stop;
                let destination = stop.or(pursuit.map(|last| last.tile)).unwrap_or(goal);
                let moving = !self.fly_jumpjet(id, destination, jet);
                if moving {
                    if stopping_bomb_run && stop.is_none() {
                        let unit = self.units[id as usize].as_mut().expect("existing bomber");
                        unit.jumpjet_motion.attack_stop = Some(unit.tile());
                    }
                    return None;
                }
            }
            let unit = self.unit(id).expect("existing unit");
            if unit.pursuing_last_target
                && unit.pending_movement_order.is_none()
                && let Some(goal) = unit.pursuit_retarget
            {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing pursuer")
                    .next_repath = self.tick;
                self.move_unit(id, goal);
                self.units[id as usize]
                    .as_mut()
                    .expect("existing pursuer")
                    .pursuit_retarget = None;
                return None;
            }
            let active_infantry_pursuit = self.rules[unit.rule].object_type == INFANTRY
                && unit.pending_movement_order.is_none()
                && matches!(unit.pursuit_stop, PursuitStop::None);
            let just_lost_target = unit
                .last_pursuit_target
                .filter(|last| last.checked_at + 1 == self.tick);
            if active_infantry_pursuit
                && unit.waiting_for_waypoint.is_some()
                && just_lost_target.is_some_and(|last| in_last_target_range(unit, last))
            {
                // Cancelling the blocked range-closing move leaves its parent
                // active until the movement task has processed the cancellation.
                return None;
            }
            // The range-closing move updates before the attack notices a lost
            // target. On a waypoint boundary it can start the next step first.
            let pursuit_can_step = active_infantry_pursuit
                && unit.next_waypoint == self.tick
                && !unit.path.is_empty()
                && (just_lost_target.is_some() || self.tick < unit.pursuit_check_at);
            if let Some(goal) = unit
                .destination
                .filter(|_| unit.waypoint.is_some() || pursuit_can_step)
            {
                let retarget = just_lost_target.filter(|last| {
                    active_infantry_pursuit
                        && last.tile != goal
                        && self.tick >= unit.pursuit_check_at
                });
                self.move_unit(id, goal);
                let unit = self.units[id as usize].as_mut().expect("existing pursuer");
                if let Some(last) = retarget.filter(|last| !in_last_target_range(unit, *last)) {
                    // The parent schedules its last known tile for the child
                    // to replan toward on the following update.
                    unit.pursuing_last_target = true;
                    unit.pursuit_retarget = Some(last.tile);
                }
                return None;
            }
            if self.tick < unit.next_waypoint {
                return None;
            }
            let pounce = self.rules[unit.rule]
                .primary
                .as_ref()
                .is_some_and(|weapon| weapon.jump_attack);
            if self.approach_last_target(id, lost_windup_target == Some(target)) {
                return None;
            }
            self.finish_order(id);
            if pounce {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing unit")
                    .passive_scan_cooldown = 0;
            }
        }
        let unit = self.unit(id).expect("existing unit");
        if !matches!(
            unit.order.kind,
            OrderType::AttackMove | OrderType::Guard | OrderType::GuardArea | OrderType::Gather
        ) {
            return None;
        }
        let passive = matches!(
            unit.order.kind,
            OrderType::Guard | OrderType::GuardArea | OrderType::Gather
        );
        if passive && unit.attack_move_interruption == AttackMoveInterruption::DormantOpportunity {
            return None;
        }
        if passive && let Some(retaliate) = unit.retaliate_target {
            let retaliation = self.unit(retaliate).filter(|target| target.jump.is_none());
            let rule = &self.rules[unit.rule];
            let can_pursue = rule.speed > 0.0 && rule.jumpjet.is_none() && !unit.deployed;
            let outside_range = retaliation.is_some_and(|target| {
                self.weapon(unit, target)
                    .is_some_and(|weapon| !self.in_weapon_range(unit, target, weapon))
            });
            let can_target = retaliation.is_some();
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.retaliate_target = None;
            if can_target && unit.auto_target.is_none() {
                if can_pursue {
                    // A mobile retaliator can pursue even when the enemy
                    // started within firing range.
                    unit.order(
                        Order {
                            kind: OrderType::Attack,
                            target: Some(OrderTarget::Unit(retaliate)),
                            pursuit_at_issue: None,
                        },
                        self.tick,
                    );
                    unit.next_repath = self.tick + 1 + Tick::from(outside_range);
                } else {
                    unit.auto_target = Some(retaliate);
                    Self::rotate_turret(unit, &self.rules[unit.rule]);
                    unit.passive_target_acquired = self.tick;
                }
                // A retaliation is scheduled by the attack trait after the
                // unit's task runner. New orders can replace it before it starts.
                unit.retaliation_pending = true;
                return None;
            }
        }
        let unit = self.unit(id).expect("existing unit");
        if let Some(target) = unit.auto_target.filter(|&target| {
            self.unit(target).is_some_and(|target| {
                target.jump.is_none()
                    && (passive
                        || self
                            .weapon(unit, target)
                            .is_some_and(|weapon| self.in_weapon_range(unit, target, weapon)))
            })
        }) {
            return Some(target);
        }
        if unit.auto_target.is_some() {
            if unit.order.kind == OrderType::GuardArea
                && unit.drive.continuing_waypoint()
                && unit.drive.preparing_waypoint()
                && let Some(goal) = unit.destination
            {
                // The range-closing task finishes its turn when the guard
                // loses a target. It cancels before entering the waypoint.
                self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .drive
                    .stop_in_range = true;
                if !self.drive_unit(id, goal) {
                    return None;
                }
            }
            let unit = self.unit(id).expect("existing unit");
            if unit.order.kind == OrderType::GuardArea
                && self.rules[unit.rule].object_type == INFANTRY
                && self.rules[unit.rule].jumpjet.is_none()
                && unit.waypoint.is_some()
                && let Some(goal) = unit.destination
            {
                // A passive pursuit that loses its target cancels at the
                // waypoint, like a pursuit started by an explicit order.
                self.move_unit(id, goal);
                return None;
            }
            // Once the attack child loses its target, only a fresh scan at
            // a waypoint can interrupt a moving attack order again.
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.finish_projectile_burst(self.tick);
            unit.auto_target = None;
            if self.rules[unit.rule].object_type == VEHICLE {
                unit.desired_aim = unit.drive.heading;
            }
        }
        let unit = self.unit(id).expect("existing unit");
        // The scan timer counts down only when the unit is free to acquire a target.
        if passive && unit.passive_scan_cooldown != 0 {
            self.units[id as usize]
                .as_mut()
                .expect("existing unit")
                .passive_scan_cooldown -= 1;
            return None;
        }
        let airborne_balloon = self.rules[unit.rule]
            .jumpjet
            .is_some_and(|jet| jet.balloon_hover);
        // A driver waiting behind traffic is already planning its next
        // waypoint, even when it is stationary at the center of a tile.
        let scan = passive
            || !airborne_balloon
                && !unit.drive.continuing_waypoint()
                && !unit.drive.waiting_to_follow()
                && (self.rules[unit.rule].drive.is_none() || self.tick >= unit.next_repath)
                && unit.at_waypoint(self.tick)
                && unit.next_fire <= self.tick;
        if scan {
            let found = self.auto_scan(id);
            let starts_pursuit = unit.order.kind == OrderType::GuardArea
                && unit.auto_target != found
                && found.and_then(|id| self.unit(id)).is_some_and(|target| {
                    self.weapon(unit, target).is_some_and(|weapon| {
                        let range = self.weapon_range(unit, target, weapon);
                        self.weapon_distance(unit, target, weapon) > range * range
                    })
                });
            let rule = &self.rules[unit.rule];
            let next_foot_pursuit =
                if starts_pursuit && rule.object_type == INFANTRY && rule.jumpjet.is_none() {
                    found
                        .and_then(|id| self.unit(id))
                        .filter(|target| self.rules[target.rule].object_type != BUILDING)
                        .map(Unit::tile)
                } else {
                    None
                };
            let delay = self.passive_scan_delay(unit.order.kind);
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            if passive {
                unit.passive_scan_cooldown = delay;
            }
            if unit.auto_target != found {
                unit.attack_move_fired = false;
                if passive && found.is_some() {
                    // The turret has already rotated for the tick when a
                    // passive scan starts a new attack task.
                    Self::rotate_turret(unit, &self.rules[unit.rule]);
                    unit.passive_target_acquired = self.tick;
                }
            }
            unit.auto_target = found;
            if unit.order.kind == OrderType::GuardArea {
                if found.is_some() {
                    unit.guard_anchor = unit.guard_anchor.or_else(|| Some(unit.tile()));
                } else {
                    unit.returning_to_guard = unit
                        .guard_anchor
                        .is_some_and(|anchor| anchor != unit.tile());
                }
            }
            if starts_pursuit {
                if unit.deployed {
                    // Guard scans can prefer a target beyond firing range. A
                    // deployed infantry unit cannot start the approach.
                    unit.auto_target = None;
                } else if let Some(tile) = next_foot_pursuit {
                    // The guard creates its range-closing task now. The
                    // first movement update uses the selected target tile.
                    unit.pursuit_retarget = Some(tile);
                }
                return None;
            }
        }
        self.unit(id)?
            .auto_target
            .filter(|&id| self.unit(id).is_some_and(|unit| unit.jump.is_none()))
    }

    fn visible_pursuit_target(&self, pursuer: &Unit, target: UnitId) -> Option<&Unit> {
        self.unit(target).filter(|victim| {
            victim.jump.is_none()
                && !(pursuer.order.target == Some(OrderTarget::Unit(target))
                    && pursuer.last_pursuit_target.is_some_and(|last| {
                        victim
                            .last_teleport_at
                            .is_some_and(|at| at >= last.checked_at)
                    }))
        })
    }

    pub(super) fn passive_scan_delay(&self, order: OrderType) -> Tick {
        if order == OrderType::GuardArea {
            self.general.guard_area_targeting_delay
        } else {
            self.general.normal_targeting_delay
        }
        .unwrap_or(TARGET_SCAN_TICKS - 1)
    }

    fn approach_last_target(&mut self, id: UnitId, lost_during_windup: bool) -> bool {
        let unit = self.unit(id).expect("existing pursuer");
        let Some(last) = unit.last_pursuit_target else {
            return false;
        };
        if unit.pending_movement_order.is_some()
            || !(lost_during_windup
                || unit.destination.is_some()
                || unit.pursuing_last_target
                || unit.pursuit_retarget.is_some())
        {
            return false;
        }
        if in_last_target_range(unit, last) {
            if let Some(goal) = unit.destination
                && last.checked_at + 1 == self.tick
                && self.tick <= unit.pursuit_check_at
                && unit.drive.carry > 0.0
                && self.drive_turn_blocked(unit)
            {
                // The movement task can select another waypoint before the
                // attack notices the loss. Finish any turn it just started.
                self.drive_unit(id, goal);
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                if unit.drive.turning_to_waypoint() {
                    unit.drive.stop_in_range = true;
                    return true;
                }
            }
            return false;
        }
        if unit.pursuing_last_target {
            return !self.move_unit(id, last.tile);
        }
        if let Some(goal) = unit.destination
            && unit.last_drive_range_check.is_some()
            && self.drive_turn_blocked(unit)
        {
            // Range checks run after movement. A blocked waypoint remains
            // part of the route until the next check requests a replan.
            if self.tick <= unit.pursuit_check_at {
                return !self.drive_unit(id, goal);
            }
            self.units[id as usize]
                .as_mut()
                .expect("existing driver")
                .drive
                .clear_blocked_turn();
            self.replan_active_driver(id, last.tile, None);
            return !self.drive_unit(id, last.tile);
        }
        let restarting = unit.pursuit_retarget.is_none()
            && (unit.destination.is_none() || !matches!(unit.pursuit_stop, PursuitStop::None));
        let replanning_drive = self.rules[unit.rule].drive.is_some()
            && unit.destination.is_some()
            && !unit.path.is_empty();
        let unit = self.units[id as usize].as_mut().expect("existing pursuer");
        if replanning_drive {
            // The existing movement task selects another waypoint when it
            // switches to the last known tile of a lost target.
            unit.drive.speed_penalty = false;
        }
        unit.path.clear();
        unit.destination = None;
        unit.next_repath = self.tick + Tick::from(restarting);
        unit.pursuing_last_target = true;
        unit.pursuit_retarget = None;
        restarting || !self.move_unit(id, last.tile)
    }

    fn advance_pursuit_stop(&mut self, id: UnitId, target_id: UnitId, in_range: bool) -> bool {
        let unit = self.unit(id).expect("existing pursuer");
        let pursues_target = unit.order.kind == OrderType::GuardArea
            || (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                && unit.order.target == Some(OrderTarget::Unit(target_id)));
        if !pursues_target || self.rules[unit.rule].object_type != INFANTRY {
            return false;
        }
        let relocating = matches!(unit.pursuit_stop, PursuitStop::Relocate(_));
        if let PursuitStop::Relocate(goal) = unit.pursuit_stop {
            if !self.move_unit(id, goal) || self.tick < self.unit(id).unwrap().next_waypoint {
                return true;
            }
        } else {
            if matches!(unit.pursuit_stop, PursuitStop::None) && (!in_range || unit.path.is_empty())
            {
                return false;
            }
            if !unit.at_waypoint(self.tick) {
                let goal = unit.destination.expect("active pursuit route");
                self.units[id as usize]
                    .as_mut()
                    .expect("existing pursuer")
                    .pursuit_stop = PursuitStop::AtWaypoint;
                self.move_unit(id, goal);
                return true;
            }
        }
        let unit = self.unit(id).expect("existing pursuer");
        let target = self.unit(target_id).expect("existing target");
        let tile = unit.tile();
        let overlapping = !relocating
            && self.rules[target.rule].object_type == INFANTRY
            && target.tile() == tile
            && target.subcell == unit.subcell
            && target.at_waypoint(self.tick);
        let relocation = if overlapping {
            crate::map::tile_ring(tile, 1).find(|&point| {
                self.map.walkable(point)
                    && !self.blocked(point)
                    && !self
                        .occupied_infantry_subcells(point, Some(id))
                        .iter()
                        .any(|&used| used)
            })
        } else {
            None
        };
        let unit = self.units[id as usize].as_mut().expect("existing pursuer");
        unit.pursuit_stop = relocation.map_or(PursuitStop::None, PursuitStop::Relocate);
        unit.path.clear();
        unit.destination = None;
        unit.waypoint = None;
        unit.waiting_for_waypoint = None;
        unit.repath_around_units = false;
        if in_range && relocation.is_none() {
            // The range-closing task is done. It no longer keeps the unit
            // moving while the attack starts its wind-up.
            unit.next_waypoint = 0;
        }
        unit.next_repath = self.tick;
        relocation.is_some() || !in_range
    }

    fn fire_or_approach(
        &mut self,
        attacker_id: UnitId,
        target_id: UnitId,
        acquired_passive_target: bool,
        damage: &mut Vec<WeaponHit>,
    ) -> bool {
        let attacker = self.unit(attacker_id).expect("existing attacker");
        let target = self.unit(target_id).expect("existing target");
        if attacker.order.kind == OrderType::Capture {
            let rule = &self.rules[target.rule];
            let dx = attacker.x
                - attacker
                    .x
                    .clamp(target.x, target.x + f64::from(rule.width - 1));
            let dy = attacker.y
                - attacker
                    .y
                    .clamp(target.y, target.y + f64::from(rule.height - 1));
            if dx * dx + dy * dy <= 2.0 {
                self.capture(attacker_id, target_id);
            } else {
                let destination = self.approach(attacker.tile(), target);
                self.move_unit(attacker_id, destination);
            }
            return true;
        }
        let Some(weapon) = self.weapon(attacker, target) else {
            return false;
        };
        if target.jump.is_some() || target.crashing.is_some() {
            return false;
        }
        let retarget_range = weapon.range;
        let retarget_distance_squared = retarget_range * retarget_range;
        let omni_fire = weapon.omni_fire;
        let facing_tolerance = if weapon.homing.is_some() { 45.0 } else { 11.25 };
        let min_range = weapon.min_range;
        let inside_min_range =
            min_range > 0.0 && self.weapon_distance(attacker, target, weapon) < min_range.powi(2);
        let jumpjet = self.rules[attacker.rule].jumpjet;
        let bomb_target = jumpjet
            .filter(|jet| jet.balloon_hover && !jet.hover_attack)
            .filter(|_| weapon.falling_bomb.is_some())
            .map(|_| {
                let rule = &self.rules[target.rule];
                let anchor = target.tile();
                Point::new(
                    anchor.x + (rule.width - 1) / 2,
                    anchor.y + (rule.height - 1) / 2,
                )
            });
        if let (Some(tile), Some(rules)) = (bomb_target, jumpjet)
            && matches!(
                attacker.order.kind,
                OrderType::Attack | OrderType::ForceAttack | OrderType::GuardArea
            )
        {
            self.fly_bombing_run(attacker_id, target_id, tile, weapon.range, rules);
        }
        let attacker = self.unit(attacker_id).expect("existing attacker");
        let target = self.unit(target_id).expect("existing target");
        let weapon = self.weapon(attacker, target).expect("compatible weapon");
        if let Some(jet) = jumpjet
            && let Some((goal, ready)) = attacker.jumpjet_motion.attack_retry
        {
            if self.tick >= ready {
                self.units[attacker_id as usize]
                    .as_mut()
                    .expect("existing jumpjet")
                    .jumpjet_motion
                    .attack_retry = None;
                self.fly_jumpjet(attacker_id, goal, jet);
            }
            return true;
        }
        if let Some(jet) = jumpjet.filter(|jet| jet.hover_attack)
            && let Some(goal) = attacker.jumpjet_motion.goal
            && attacker.order.target == Some(OrderTarget::Unit(target_id))
        {
            let stop = attacker.jumpjet_motion.attack_stop;
            let stop_range = weapon.range - 1.0;
            if !self.fly_jumpjet(attacker_id, stop.unwrap_or(goal), jet) {
                let attacker = self.unit(attacker_id).expect("existing attacker");
                let target = self.unit(target_id).expect("existing target");
                let distance = self.distance_to(attacker, target);
                if stop.is_none()
                    && stop_range >= min_range
                    && distance >= min_range.powi(2)
                    && distance <= stop_range.powi(2)
                {
                    self.units[attacker_id as usize]
                        .as_mut()
                        .expect("existing attacker")
                        .jumpjet_motion
                        .attack_stop = Some(attacker.tile());
                }
                return true;
            }
            self.units[attacker_id as usize]
                .as_mut()
                .expect("existing attacker")
                .jumpjet_motion
                .attack_stop = None;
        }
        let attacker = self.unit(attacker_id).expect("existing attacker");
        let rule = &self.rules[attacker.rule];
        let aims_with_hull = rule.rocket_launcher.is_some();
        // The approach can enter weapon range on its first movement step.
        let driven_goal = attacker.destination.filter(|_| {
            (attacker.drive.continuing_waypoint()
                || (rule.drive.is_some()
                    && !attacker.path.is_empty()
                    && self.tick >= attacker.next_repath))
                && (attacker.order.target == Some(OrderTarget::Unit(target_id))
                    || (attacker.order.kind == OrderType::GuardArea
                        && attacker.auto_target == Some(target_id)))
                && (rule.turret_turn_rate.is_some() || aims_with_hull)
        });
        // Reaching the final waypoint can reset the drive before the
        // attack clears the pursuit destination.
        let finishing_pursuit = attacker.drive.stop_in_range;
        if let Some(goal) = driven_goal
            && self.drive_unit(attacker_id, goal)
        {
            let attacker = self.units[attacker_id as usize]
                .as_mut()
                .expect("existing driver");
            if finishing_pursuit || attacker.drive.stop_in_range {
                attacker.drive.stop();
                attacker.path.clear();
                attacker.destination = None;
            }
        }
        let attacker = self.unit(attacker_id).expect("existing attacker");
        if driven_goal.is_some() && attacker.order.kind == OrderType::AttackMove {
            return true;
        }
        if driven_goal.is_some()
            && !attacker.path.is_empty()
            && self.tick < attacker.pursuit_check_at
        {
            // The movement task runs each tick while the attack waits for
            // its next range check.
            return true;
        }
        let Some(target) = self.unit(target_id) else {
            return false;
        };
        let weapon = self.weapon(attacker, target).expect("compatible weapon");
        let pursuing_on_foot = self.rules[attacker.rule].object_type == INFANTRY
            && self.rules[attacker.rule].jumpjet.is_none()
            && matches!(
                attacker.order.kind,
                OrderType::Attack | OrderType::ForceAttack | OrderType::GuardArea
            );
        let infantry_pursuit = pursuing_on_foot && self.rules[target.rule].object_type != BUILDING;
        let checking_pursuit_range = pursuing_on_foot
            && matches!(attacker.pursuit_stop, PursuitStop::None)
            && !attacker.path.is_empty()
            && self.tick < attacker.pursuit_check_at;
        let in_range = !checking_pursuit_range && self.in_weapon_range(attacker, target, weapon);
        let retargeting_drive = driven_goal.is_some()
            && attacker.destination.is_some_and(|goal| {
                let last_target_tile = attacker
                    .drive
                    .pursuit_goal_before_relocation
                    .unwrap_or(goal);
                !in_range
                    && (attacker.drive.continuing_waypoint() || !attacker.path.is_empty())
                    && self.rules[target.rule].object_type != BUILDING
                    && last_target_tile.distance_squared(target.tile()) as f64
                        > retarget_distance_squared
            });
        if retargeting_drive {
            // The attack records the new target tile, then the movement task
            // replans on its next update using the live target footprint.
            self.schedule_driver_retarget(attacker_id, target.tile(), target_id);
        }
        let attacker = self.unit(attacker_id).expect("existing attacker");
        let target = self.unit(target_id).expect("existing target");
        let resume_direct_pursuit = !in_range
            && attacker.last_in_range_target == Some(target_id)
            && attacker.waypoint.is_none()
            && self.rules[attacker.rule].object_type == INFANTRY
            && self.rules[target.rule].object_type != BUILDING
            && matches!(
                attacker.order.kind,
                OrderType::Attack | OrderType::ForceAttack
            )
            && attacker.order.target == Some(OrderTarget::Unit(target_id));
        let restart_drive_pursuit = !in_range
            && attacker.last_in_range_target == Some(target_id)
            && attacker.destination.is_none()
            && self.rules[attacker.rule].drive.is_some()
            && self.rules[target.rule].object_type != BUILDING
            && attacker.order.target == Some(OrderTarget::Unit(target_id));
        let attacker = self.units[attacker_id as usize]
            .as_mut()
            .expect("existing attacker");
        attacker.last_in_range_target = in_range.then_some(target_id);
        if resume_direct_pursuit || restart_drive_pursuit {
            // A new approach starts from the target's current position.
            attacker.order.pursuit_at_issue = None;
        }
        if driven_goal.is_some() {
            attacker.drive.stop_in_range = in_range
                && (attacker.drive.continuing_waypoint()
                    || attacker.drive.turning_at_blocked_waypoint(attacker.tile())
                    || (finishing_pursuit && attacker.drive.preparing_waypoint()));
            if !in_range || (aims_with_hull && attacker.drive.stop_in_range) {
                attacker.fire_windup = None;
                if !in_range && !retargeting_drive {
                    self.schedule_pursuit_range_check(attacker_id, target_id, retarget_range);
                }
                return true;
            }
        } else if in_range
            && attacker.destination.is_none()
            && !attacker.drive.continuing_waypoint()
            && attacker.order.kind != OrderType::AttackMove
        {
            // An attack-move child can pause a route before it has been
            // planned, while the locomotor still holds the previous carry.
            attacker.drive.stop();
        }
        if resume_direct_pursuit {
            attacker.fire_windup = None;
            if matches!(attacker.pursuit_stop, PursuitStop::None) {
                // With no movement child to finish, the attack schedules a
                // new range-closing task for the next tick.
                return true;
            }
        }
        if jumpjet.is_none() && self.advance_pursuit_stop(attacker_id, target_id, in_range) {
            return true;
        }
        let attacker = self.unit(attacker_id).expect("existing attacker");
        let target = self.unit(target_id).expect("existing target");
        let source_rule = &self.rules[attacker.rule];
        if !in_range {
            let directly_ordered = attacker.order.target == Some(OrderTarget::Unit(target_id));
            let drive_pursuit = source_rule.drive.is_some()
                && (directly_ordered || attacker.order.kind == OrderType::GuardArea);
            let retry_from_current_tile = directly_ordered
                && source_rule.jumpjet.is_some_and(|jet| jet.hover_attack)
                && attacker.airborne
                && attacker.jumpjet_motion.goal.is_none()
                && {
                    let target_rule = &self.rules[target.rule];
                    let tile = attacker.tile();
                    let dx = f64::from(tile.x) + attacker.subcell.0
                        - target.x
                        - f64::from(target_rule.width - 1) / 2.0;
                    let dy = f64::from(tile.y) + attacker.subcell.1
                        - target.y
                        - f64::from(target_rule.height - 1) / 2.0;
                    let distance = dx.hypot(dy);
                    distance >= min_range
                        && distance
                            <= self.weapon_range(
                                attacker,
                                target,
                                self.weapon(attacker, target).expect("compatible weapon"),
                            )
                };
            let destination = (!attacker.deployed
                && (directly_ordered || attacker.order.kind == OrderType::GuardArea))
                .then(|| {
                    if let Some(tile) = bomb_target {
                        return tile;
                    }
                    if source_rule.jumpjet.is_some() {
                        let target_rule = &self.rules[target.rule];
                        let tile = target.tile();
                        return Point::new(
                            tile.x + (target_rule.width - 1) / 2,
                            tile.y + (target_rule.height - 1) / 2,
                        );
                    }
                    if source_rule.rocket_launcher.is_some() && inside_min_range {
                        return self.missile_retreat_point(attacker, target, min_range);
                    }
                    let target_rule = &self.rules[target.rule];
                    if (directly_ordered || infantry_pursuit || drive_pursuit)
                        && target_rule.object_type != BUILDING
                    {
                        let tile = target.tile();
                        attacker
                            .destination
                            .or_else(|| {
                                // Infantry creates its approach after the
                                // attack task checks the target's current tile.
                                attacker
                                    .order
                                    .pursuit_at_issue
                                    .filter(|_| !infantry_pursuit)
                                    .map(|target| target.tile)
                            })
                            .filter(|&point| {
                                (point.distance_squared(tile) as f64) <= retarget_distance_squared
                            })
                            .unwrap_or(tile)
                    } else if directly_ordered
                        && (source_rule.object_type == INFANTRY || source_rule.drive.is_some())
                        && retarget_distance_squared > 0.0
                    {
                        let anchor = target.tile();
                        Point::new(
                            anchor.x + (target_rule.width - 1) / 2,
                            anchor.y + (target_rule.height - 1) / 2,
                        )
                    } else {
                        self.approach(attacker.tile(), target)
                    }
                });
            let attacker = self.units[attacker_id as usize]
                .as_mut()
                .expect("existing attacker");
            attacker.fire_windup = None;
            if let Some(destination) = destination {
                if infantry_pursuit {
                    self.advance_infantry_pursuit(
                        attacker_id,
                        target_id,
                        destination,
                        retarget_range,
                    );
                    return true;
                }
                if drive_pursuit && !self.prepare_drive_pursuit(attacker_id) {
                    return true;
                }
                if retry_from_current_tile {
                    // Range planning accepted the current tile, but the unit's
                    // actual position still needs a new approach after a short wait.
                    self.units[attacker_id as usize]
                        .as_mut()
                        .expect("existing jumpjet")
                        .jumpjet_motion
                        .attack_retry = Some((destination, self.tick + BASE_TICK_RATE + 1));
                    return true;
                }
                self.move_unit(attacker_id, destination);
                if drive_pursuit || pursuing_on_foot {
                    self.schedule_pursuit_range_check(attacker_id, target_id, retarget_range);
                }
                return true;
            }
            return false;
        }
        if let Some(rules) = jumpjet
            && !self.prepare_jumpjet_attack(attacker_id, rules)
        {
            return true;
        }
        let attacker = self.unit(attacker_id).expect("existing attacker");
        let source_rule = &self.rules[attacker.rule];
        let turn_rate = if aims_with_hull {
            source_rule.drive.as_ref().map(|drive| drive.turn_rate)
        } else {
            source_rule.turret_turn_rate
        };
        let opportunity_task = attacker.order.kind == OrderType::AttackMove
            && attacker
                .opportunity_target
                .is_some_and(|(id, scanned)| id == target_id && scanned < self.tick);
        let after_cooldown = acquired_passive_target || opportunity_task;
        if let Some(turn_rate) = turn_rate
            && !omni_fire
            && !self.aim_advanced_weapon(
                attacker_id,
                target_id,
                turn_rate,
                aims_with_hull,
                facing_tolerance,
            )
        {
            let attacker = self.units[attacker_id as usize]
                .as_mut()
                .expect("existing attacker");
            if aims_with_hull || !opportunity_task {
                return true;
            }
            // An opportunity task can try the same target after the turret
            // and weapon have updated, even while the attack-move is paused.
            if attacker.passive_target_acquired != self.tick {
                Self::rotate_turret(attacker, &self.rules[attacker.rule]);
                attacker.passive_target_acquired = self.tick;
            }
            if (attacker.aim - attacker.desired_aim).abs() >= facing_tolerance {
                return true;
            }
        }
        if jumpjet.is_some_and(|rules| rules.hover_attack) && !omni_fire {
            self.aim_rocketeer(attacker_id, target_id);
        }
        let attacker = self.unit(attacker_id).expect("existing attacker");
        let target = self.unit(target_id).expect("existing target");
        let source_rule = &self.rules[attacker.rule];
        // Passive scans and ongoing opportunity attacks both run after the
        // armed trait advances its cooldown.
        let readiness_tick = self.tick + Tick::from(after_cooldown);
        if attacker.next_fire > readiness_tick
            || (source_rule.powered && self.is_low_power(attacker.owner))
        {
            return true;
        }
        let fire_up = source_rule.fire_up_ticks;
        if fire_up != 0 && attacker.fire_windup.is_none() {
            let first_attack_move_shot =
                attacker.order.kind == OrderType::AttackMove && !attacker.attack_move_fired;
            let ground_infantry =
                source_rule.object_type == INFANTRY && source_rule.jumpjet.is_none();
            let startup = 1 + Tick::from(first_attack_move_shot && !ground_infantry);
            let animation = if readiness_tick < attacker.suppressed_until {
                0
            } else {
                fire_up
            };
            self.units[attacker_id as usize]
                .as_mut()
                .expect("existing attacker")
                .fire_windup = Some((
                target_id,
                self.tick.saturating_add(animation).saturating_add(startup),
            ));
            return true;
        }
        let weapon = self.weapon(attacker, target).expect("compatible weapon");
        let attack_bonuses = source_rule.bonuses(attacker.veteran_level);
        let delay =
            ((f64::from(weapon.cooldown) * attack_bonuses.rate_of_fire).floor() as Tick).max(1);
        if weapon.jump_attack && self.rules[target.rule].object_type == INFANTRY {
            let mut jump =
                jump::Jump::launch(attacker, target_id, target, self.tick, delay, weapon.pounce);
            if matches!(
                attacker.order.kind,
                OrderType::Attack | OrderType::ForceAttack
            ) && attacker.pending_movement_order.is_none()
                && attacker.queued.is_empty()
            {
                // Ending a limbo-launch attack expires the passive scan
                // cooldown. A new task can be picked before the dog lands.
                let idle = Order::idle(source_rule).kind;
                jump.follow_up = self
                    .auto_scan_for_order(attacker_id, attacker, idle)
                    .and_then(|target| {
                        let victim = self.unit(target)?;
                        let weapon = self.weapon(attacker, victim)?;
                        Some(jump::FollowUp {
                            target,
                            pursuit: LastPursuitTarget {
                                tile: victim.tile(),
                                checked_at: self.tick,
                                range: weapon.range,
                                cell_rangefinding: weapon.cell_rangefinding,
                            },
                            scan_delay: self.passive_scan_delay(idle),
                        })
                    });
            }
            let attacker = self.units[attacker_id as usize]
                .as_mut()
                .expect("existing attacker");
            attacker.jump = Some(jump);
            attacker.last_fire = Some(self.tick);
            attacker.fire_windup = None;
            return true;
        }
        let ground_shell = weapon
            .ballistic
            .filter(|_| source_rule.rocket_launcher.is_none() && weapon.falling_bomb.is_none());
        if weapon.homing.is_some() || ground_shell.is_some() {
            let weapon_slot = weapon_slots(source_rule)
                .iter()
                .position(|slot| slot.is_some_and(|slot| std::ptr::eq(slot, weapon)))
                .expect("selected weapon slot");
            let shot = attacker
                .projectile_burst
                .filter(|burst| burst.target == target_id && burst.weapon_slot == weapon_slot)
                .map_or(0, |burst| burst.shots);
            let shots = shot + 1;
            let burst = (shots < weapon.burst).then_some(ProjectileBurst {
                target: target_id,
                weapon_slot,
                shots,
                recovery: delay,
            });
            let burst_delay = weapon.burst_delays.get(shot as usize).copied().flatten();
            let weapon = weapon.clone();
            if let Some(homing) = weapon.homing {
                self.launch_homing(attacker_id, target_id, &weapon, homing, shot);
            } else if let Some(ballistic) = ground_shell {
                self.launch_ballistic(attacker_id, target_id, &weapon, ballistic, shot);
            }
            self.units[attacker_id as usize]
                .as_mut()
                .expect("existing attacker")
                .projectile_burst = burst;
            let delay = if burst.is_some() {
                burst_delay.unwrap_or_else(|| 3 + (self.engine_random.random() * 3.0) as Tick)
            } else {
                delay
            };
            self.finish_weapon_fire(attacker_id, delay, after_cooldown && fire_up == 0);
            return true;
        }
        let launcher = source_rule.rocket_launcher.clone();
        let advanced_weapon =
            (launcher.is_some() || weapon.falling_bomb.is_some()).then(|| weapon.clone());
        if let Some(weapon) = advanced_weapon {
            let fired = if let Some(launcher) = launcher {
                self.launch_rocket(attacker_id, target_id, launcher)
            } else if let Some(fall) = weapon.falling_bomb {
                self.drop_bomb(attacker_id, &weapon, fall);
                true
            } else {
                false
            };
            if fired {
                self.finish_weapon_fire(attacker_id, delay, after_cooldown && fire_up == 0);
            }
            return true;
        }
        let base_damage =
            f64::from(weapon.damage) * f64::from(weapon.burst) * attack_bonuses.damage;
        let mut damage_to = |unit_id, unit: &Unit, multiplier: f64, direct_impact| {
            let armor = self.rules[unit.rule].armor;
            damage.push(WeaponHit {
                attacker: attacker_id,
                target: unit_id,
                damage: base_damage * multiplier * weapon.verses.get(armor).copied().unwrap_or(1.0),
                prone_damage: weapon.prone_damage.unwrap_or(1.0),
                temporal: weapon.temporal,
                direct_impact,
            });
        };
        // Instant projectiles at low altitude detonate in the ground zone.
        if !self.is_airborne(target)
            || target.altitude == 0.0
            || target.altitude >= advanced::AIR_IMPACT_HEIGHT
        {
            let direct_impact = (weapon.splash == 0.0 && !self.is_airborne(target))
                .then(|| {
                    weapon_slots(source_rule)
                        .iter()
                        .position(|slot| slot.is_some_and(|slot| std::ptr::eq(slot, weapon)))
                        .map(|weapon_slot| DirectImpact {
                            owner: attacker.owner,
                            rule: attacker.rule,
                            weapon_slot,
                            base_damage,
                        })
                })
                .flatten();
            damage_to(target_id, target, 1.0, direct_impact);
        }
        if weapon.splash > 0.0 {
            for (index, object) in self.units.iter().enumerate() {
                let Some(object) = object else { continue };
                if index as UnitId == target_id
                    || (!weapon.affects_allies && !self.hostile(attacker.owner, object.owner))
                {
                    continue;
                }
                let ratio = self.distance_to(target, object).sqrt() / weapon.splash;
                if ratio <= 1.0 {
                    damage_to(
                        index as UnitId,
                        object,
                        1.0 - (1.0 - weapon.splash_edge) * ratio,
                        None,
                    );
                }
            }
        }
        if let Some(shrapnel) = weapon.shrapnel.clone()
            && self.rules[target.rule].object_type != BUILDING
        {
            self.push_shrapnel_hits(
                attacker_id,
                Some(target_id),
                target.tile(),
                &shrapnel,
                attack_bonuses.damage,
                damage,
            );
        }
        self.finish_weapon_fire(attacker_id, delay, after_cooldown && fire_up == 0);
        true
    }

    fn finish_weapon_fire(&mut self, id: UnitId, delay: Tick, after_cooldown: bool) {
        let attacker = self.units[id as usize].as_mut().expect("existing attacker");
        attacker.last_fire = Some(self.tick);
        // A shot fired during the passive scan comes after the weapon's
        // cooldown update. A shot from a running attack task comes before it.
        attacker.next_fire = self.tick + delay + Tick::from(after_cooldown);
        attacker.attack_move_fired = true;
        attacker.fire_windup = None;
    }

    fn push_shrapnel_hits(
        &mut self,
        attacker: UnitId,
        primary: Option<UnitId>,
        origin: Point,
        rule: &ShrapnelRule,
        veteran_damage: f64,
        hits: &mut Vec<WeaponHit>,
    ) {
        let owner = self.unit(attacker).expect("existing attacker").owner;
        let targets = self.shrapnel_targets(owner, primary, origin, rule);
        let remaining = ((rule.count as usize * 2).saturating_sub(3 * targets.len())) / 2;
        let scatter = self.shrapnel_scatter(origin, rule, remaining);
        let mut locations = Vec::new();
        for id in targets {
            let unit = self.unit(id).expect("shrapnel target");
            locations.push((unit.tile(), Some(id)));
            self.push_fragment_hit(attacker, id, rule, veteran_damage, hits);
        }
        for tile in scatter {
            locations.push((tile, None));
            if let Some(building) = self.map.index(tile).and_then(|index| self.occupied[index]) {
                self.push_fragment_hit(attacker, building, rule, veteran_damage, hits);
            }
            for (id, unit) in self.units.iter().enumerate() {
                let Some(unit) = unit else { continue };
                let object_type = self.rules[unit.rule].object_type;
                if object_type != BUILDING
                    && unit.tile() == tile
                    && !self.is_airborne(unit)
                    && (object_type != INFANTRY || self.hostile(owner, unit.owner))
                {
                    self.push_fragment_hit(attacker, id as UnitId, rule, veteran_damage, hits);
                }
            }
        }
        if let Some(next) = &rule.weapon.shrapnel {
            for (tile, target) in locations {
                self.push_shrapnel_hits(attacker, target, tile, next, veteran_damage, hits);
            }
        }
    }

    fn push_fragment_hit(
        &self,
        attacker: UnitId,
        id: UnitId,
        rule: &ShrapnelRule,
        veteran_damage: f64,
        hits: &mut Vec<WeaponHit>,
    ) {
        let armor = self.rules[self.unit(id).expect("shrapnel target").rule].armor;
        hits.push(WeaponHit {
            attacker,
            target: id,
            damage: f64::from(rule.weapon.damage)
                * veteran_damage
                * rule.weapon.verses.get(armor).copied().unwrap_or(1.0),
            prone_damage: rule.weapon.prone_damage.unwrap_or(1.0),
            temporal: rule.weapon.temporal,
            direct_impact: None,
        });
    }

    pub(super) fn destroy_in_combat(&mut self, attacker_id: UnitId, target_id: UnitId) {
        if let Some(settings) = self.general.veterancy
            && let Some(attacker) = self.unit(attacker_id)
            && let Some(target) = self.unit(target_id)
            && self.hostile(attacker.owner, target.owner)
            && self.rules[target.rule].awards_experience
            && self.rules[attacker.rule].veteran_bonuses.is_some()
            && attacker.veteran_level < settings.cap
        {
            let threshold = f64::from(self.rules[attacker.rule].cost) * settings.ratio + 1.0;
            let experience =
                f64::from(self.rules[target.rule].cost) * (f64::from(target.veteran_level) + 1.0);
            let attacker = self.units[attacker_id as usize]
                .as_mut()
                .expect("existing attacker");
            attacker.experience += experience;
            let earned = ((attacker.experience / threshold) as u8)
                .min(settings.cap - attacker.veteran_level);
            attacker.experience -= f64::from(earned) * threshold;
            if attacker.veteran_level < 2 && attacker.veteran_level + earned == 2 {
                // Promotion creates new weapon instances with fresh cooldowns.
                attacker.next_fire = self.tick;
            }
            attacker.veteran_level += earned;
            let bonuses = self.rules[attacker.rule].bonuses(attacker.veteran_level);
            if earned > 0 && bonuses.self_heal {
                attacker.self_heal_cooldown.get_or_insert(0.0);
            }
            if bonuses.fearless {
                attacker.suppressed_until = 0;
            }
        }
        self.remove(target_id, EventKind::Destroy);
    }

    fn inflict_weapon_hit(&mut self, hit: WeaponHit) {
        let Some(unit) = self
            .units
            .get_mut(hit.target as usize)
            .and_then(Option::as_mut)
            .filter(|unit| unit.jump.is_none())
        else {
            return;
        };
        let rule = &self.rules[unit.rule];
        let bonuses = rule.bonuses(unit.veteran_level);
        let prone = !unit.deployed && self.tick < unit.suppressed_until;
        let prone_damage = if prone { hit.prone_damage } else { 1.0 };
        let armor = if hit.damage > 0.0 { bonuses.armor } else { 1.0 };
        let amount = (hit.damage * prone_damage / armor) as i32;
        self.apply_damage(hit.target, Some(hit.attacker), amount, hit.temporal, None);
    }

    pub(super) fn apply_damage(
        &mut self,
        target: UnitId,
        attacker: Option<UnitId>,
        amount: i32,
        temporal: bool,
        update_order: Option<u64>,
    ) {
        let Some(unit) = self.units.get_mut(target as usize).and_then(Option::as_mut) else {
            return;
        };
        let rule = &self.rules[unit.rule];
        if unit.crashing.is_some() || (unit.rocket_flight.is_some() && !unit.airborne) {
            return;
        }
        let before = unit.hp;
        unit.hp = unit.hp.saturating_sub(amount).min(rule.hp);
        let updated = update_order.is_none_or(|order| unit.update_order < order);
        let stationary = unit.path.is_empty()
            && unit.egress.is_none()
            && (unit.next_waypoint < self.tick
                || updated && unit.next_waypoint == self.tick && unit.infantry_step.is_none());
        if amount > 0
            && rule.prone_speed_multiplier.is_some()
            && !rule.bonuses(unit.veteran_level).fearless
            && (stationary || self.tick.saturating_add(Tick::from(updated)) < unit.suppressed_until)
        {
            // The target uses one tick of suppression if it still has its
            // update ahead of it when the hit lands.
            unit.suppressed_until = self
                .tick
                .saturating_add(SUPPRESSION_TICKS + Tick::from(updated));
        }
        let (owner, rule, hp) = (unit.owner, unit.rule, unit.hp);
        self.refresh_power_from_health(owner, rule, before, hp);
        if hp <= 0 {
            if self.try_start_crash(target, attacker, temporal) {
                return;
            }
            if let Some(attacker) = attacker {
                self.destroy_in_combat(attacker, target);
            } else {
                self.remove(target, EventKind::Destroy);
            }
        } else if amount > 0
            && !temporal
            && let Some(attacker) = attacker
            && self.can_retaliate(target, attacker)
        {
            self.units[target as usize]
                .as_mut()
                .expect("hit unit")
                .retaliate_target = Some(attacker);
        }
    }

    fn can_retaliate(&self, id: UnitId, attacker: UnitId) -> bool {
        let (Some(unit), Some(attacker)) = (self.unit(id), self.unit(attacker)) else {
            return false;
        };
        let rule = &self.rules[unit.rule];
        let attacker_rule = &self.rules[attacker.rule];
        if !rule.can_retaliate
            || self.tick < unit.weapons_ready_at
            || (rule.powered && self.is_low_power(unit.owner))
            || !self.hostile(unit.owner, attacker.owner)
            || attacker.jump.is_some()
            || attacker_rule.missile_spawn
            || !matches!(unit.order.kind, OrderType::Guard | OrderType::GuardArea)
            || unit.auto_target.is_some()
            || unit.attack_move_interruption == AttackMoveInterruption::DormantOpportunity
            || unit.move_aside.is_some()
            || unit.survivor_scatter.is_some()
            || unit.retaliate_target.is_some()
            || unit.pending_movement_order.is_some()
            || unit.egress.is_some()
            || !unit.path.is_empty()
            || unit.resource.is_some()
        {
            return false;
        }
        self.weapon(unit, attacker).is_some_and(|weapon| {
            let range = weapon.range.max(f64::from(rule.sight));
            let distance = if rule.object_type == BUILDING || attacker_rule.object_type == BUILDING
            {
                let from = unit.tile();
                let to = attacker.tile();
                let dx = (to.x - from.x - rule.width + 1)
                    .max(from.x - to.x - attacker_rule.width + 1)
                    .max(0);
                let dy = (to.y - from.y - rule.height + 1)
                    .max(from.y - to.y - attacker_rule.height + 1)
                    .max(0);
                f64::from(dx * dx + dy * dy)
            } else {
                self.distance_to(unit, attacker)
            };
            distance <= range * range
        })
    }

    fn capture(&mut self, source: UnitId, target: UnitId) {
        let captured = self.unit(target).expect("existing target");
        let old = captured.owner;
        let (rule, hp) = (captured.rule, captured.hp);
        let old_key = (old == NEUTRAL_PLAYER).then(|| captured.key.clone());
        let owner = self.unit(source).expect("existing source").owner;
        self.remove(source, EventKind::Unspawn);
        self.change_inventory(old, rule, hp, false);
        self.change_inventory(owner, rule, hp, true);
        let captured = self.units[target as usize]
            .as_mut()
            .expect("existing target");
        captured.owner = owner;
        if let Some(key) = old_key {
            self.unit_ids.remove(&key);
            self.ordinals[owner as usize][rule] += 1;
            captured.key.player = owner;
            captured.key.ordinal = self.ordinals[owner as usize][rule];
            self.unit_ids.insert(captured.key.clone(), target);
        }
        captured.repair = false;
        captured.revealed_from = None;
        captured.order(
            Order {
                kind: OrderType::Guard,
                target: None,
                pursuit_at_issue: None,
            },
            self.tick,
        );
        self.events.push(GameEvent {
            tick: self.tick,
            unit: target,
            key: captured.key.clone(),
            tile: captured.tile(),
            kind: EventKind::OwnerChange { old, new: owner },
        });
    }

    pub(super) fn finish_factory_departure(&mut self, id: UnitId) {
        self.finish_order(id);
    }

    fn schedule_pursuit_range_check(&mut self, id: UnitId, target_id: UnitId, range: f64) {
        let attacker = self.unit(id).expect("existing pursuer");
        // The attack checks range when scheduling its movement task. The
        // task can begin planning the route on the next tick.
        let starting_pursuit =
            attacker.destination.is_none() && attacker.next_repath == self.tick + 1;
        if (!starting_pursuit && attacker.path.is_empty()) || self.tick < attacker.pursuit_check_at
        {
            return;
        }
        let target = self.unit(target_id).expect("existing target");
        let speed = |unit: &Unit| {
            let rule = &self.rules[unit.rule];
            let damaged_vehicle = rule.object_type == VEHICLE && unit.hp <= rule.hp / 2;
            let reduced_speed = unit.drive.speed_penalty || unit.drive.cancel_for_attack;
            rule.speed
                * rule.bonuses(unit.veteran_level).speed
                * if damaged_vehicle { 0.75 } else { 1.0 }
                * if reduced_speed { 0.5 } else { 1.0 }
        };
        let relative_speed = (speed(attacker) + speed(target)) / 256.0;
        let distance = self.footprint_distance_squared(attacker, target).sqrt();
        let cooldown = ((distance - (range + 1.0)) / relative_speed).ceil() as Tick;
        let is_driver = self.rules[attacker.rule].drive.is_some();
        let attacker = self.units[id as usize].as_mut().expect("existing pursuer");
        attacker.pursuit_check_at = self.tick + cooldown.min(BASE_TICK_RATE) + 1;
        if is_driver {
            attacker.last_drive_range_check = Some(self.tick);
        }
    }

    fn advance_infantry_pursuit(&mut self, id: UnitId, target_id: UnitId, goal: Point, range: f64) {
        let attacker = self.unit(id).expect("existing pursuer");
        let target = self.unit(target_id).expect("existing target");
        if attacker.destination.is_none() && self.tick < attacker.next_repath {
            self.units[id as usize]
                .as_mut()
                .expect("existing pursuer")
                .pursuit_retarget = Some(goal);
            return;
        }
        let speed = |unit: &Unit| {
            let rule = &self.rules[unit.rule];
            rule.speed * rule.bonuses(unit.veteran_level).speed
        };
        let relative_speed = (speed(attacker) + speed(target)) / 256.0;
        let target_tile = target.tile();
        let from = attacker.tile();
        let previous = attacker.destination.filter(|_| !attacker.path.is_empty());
        let pending = attacker.pursuit_retarget;
        let moving_to = pending.or(previous).unwrap_or(goal);
        let check_at = attacker.pursuit_check_at;
        if pending.is_some() {
            self.units[id as usize]
                .as_mut()
                .expect("existing pursuer")
                .next_repath = self.tick;
        }
        self.move_unit(id, moving_to);
        let attacker = self.units[id as usize].as_mut().expect("existing pursuer");
        attacker.pursuit_retarget = None;
        if previous.is_some() && self.tick < check_at {
            return;
        }
        if previous.is_some() && moving_to.distance_squared(target_tile) as f64 > range * range {
            // The attack task checks range after the move and updates the
            // movement task's destination on the following tick.
            attacker.pursuit_retarget = Some(target_tile);
            attacker.pursuit_check_at = self.tick + 1;
            return;
        }
        let from = if previous.is_none() {
            from
        } else {
            attacker.tile()
        };
        let distance = (from.distance_squared(target_tile) as f64).sqrt();
        let delay = ((distance - (range + 1.0)) / relative_speed).ceil() as Tick;
        attacker.pursuit_check_at =
            self.tick + delay.min(BASE_TICK_RATE) + Tick::from(previous.is_some());
    }

    fn finish_order(&mut self, id: UnitId) {
        let (next, idle) = loop {
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            let Some(next) = unit.queued.pop_front() else {
                break (Order::idle(&self.rules[unit.rule]), true);
            };
            if let Some(OrderTarget::Unit(target)) = next.target
                && self
                    .unit(target)
                    .is_none_or(|unit| unit.jump.is_some() || unit.crashing.is_some())
            {
                continue;
            }
            break (next, false);
        };
        let unit = self.units[id as usize].as_mut().expect("existing unit");
        if !matches!(next.kind, OrderType::Attack | OrderType::ForceAttack) {
            unit.jumpjet_motion.stop();
        }
        if self.rules[unit.rule].object_type == VEHICLE {
            unit.desired_aim = unit.drive.heading;
        }
        let dormant =
            idle && unit.attack_move_interruption == AttackMoveInterruption::DormantOpportunity;
        let opportunity = unit.opportunity_target;
        unit.order(next, self.tick);
        if dormant {
            // The opportunity task belongs to the attack trait. Finishing
            // the movement task does not release its passive attack slot.
            unit.attack_move_interruption = AttackMoveInterruption::DormantOpportunity;
            unit.opportunity_target = opportunity;
        }
    }

    fn return_to_guard_area(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing unit");
        if !unit.returning_to_guard {
            return false;
        }
        let anchor = unit.guard_anchor.expect("guard return destination");
        if self.move_unit(id, anchor) && self.tick >= self.unit(id).unwrap().next_waypoint {
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.guard_anchor = None;
            unit.returning_to_guard = false;
            unit.passive_scan_cooldown = self
                .general
                .guard_area_targeting_delay
                .unwrap_or(TARGET_SCAN_TICKS)
                .saturating_sub(1);
        }
        true
    }

    pub(super) fn move_unit(&mut self, id: UnitId, goal: Point) -> bool {
        let unit = self.unit(id).expect("existing unit");
        let rule = &self.rules[unit.rule];
        if unit.deployed {
            return true;
        }
        if let Some(rules) = rule.jumpjet {
            return self.fly_jumpjet(id, goal, rules);
        }
        if rule.speed <= 0.0 {
            return true;
        }
        if rule.drive.is_some() {
            return self.tick >= unit.next_repath && self.drive_unit(id, goal);
        }
        let infantry = rule.object_type == INFANTRY;
        let base_speed = rule.speed * rule.bonuses(unit.veteran_level).speed;
        let speed = if infantry && base_speed >= 1.0 {
            if self.tick < unit.suppressed_until {
                (base_speed * rule.prone_speed_multiplier.unwrap_or(1.0)).trunc()
            } else {
                base_speed.trunc()
            }
        } else {
            base_speed
        } / 256.0;
        let harvesting = rule.harvester
            && matches!(unit.order.kind, OrderType::Guard | OrderType::Gather)
            && (unit.returning_cargo
                || unit
                    .resource
                    .is_some_and(|index| self.map.resources[index].point == goal));
        let current = unit.tile();
        let repath_around_units = unit.repath_around_units;
        let blocked_waypoint = unit.path.front().is_some_and(|&point| self.blocked(point));
        let pursuit_waypoint = if infantry && !blocked_waypoint {
            let explicit_attack =
                matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack);
            let guard_pursuit =
                unit.order.kind == OrderType::GuardArea && unit.auto_target.is_some();
            if unit.pursuit_retarget.is_some() && (explicit_attack || guard_pursuit) {
                unit.waypoint
            } else if explicit_attack {
                unit.path.front().copied()
            } else {
                None
            }
        } else {
            None
        };
        let needs_path = repath_around_units
            || (unit.next_repath <= self.tick
                && (blocked_waypoint || unit.destination != Some(goal)));
        if needs_path {
            let path = if repath_around_units {
                let ignored = match unit.order.target {
                    Some(OrderTarget::Unit(target)) if !unit.pursuing_last_target => Some(target),
                    _ => None,
                };
                let mut blocked = std::collections::HashSet::new();
                for (other_id, other) in self.units.iter().enumerate() {
                    let other_id = other_id as UnitId;
                    let Some(other) = other.as_ref() else {
                        continue;
                    };
                    if other_id != id
                        && Some(other_id) != ignored
                        && other.jump.is_none()
                        && !self.is_airborne(other)
                        && match self.rules[other.rule].object_type {
                            INFANTRY => other.desired_subcell() == unit.desired_subcell(),
                            VEHICLE => true,
                            _ => false,
                        }
                    {
                        blocked.insert(other.tile());
                        blocked.extend(other.reserved_waypoint());
                        blocked.extend(other.drive.waypoint());
                    }
                }
                let detour = self.map.find_infantry_path_with_limit(
                    current,
                    goal,
                    300,
                    |point| self.blocked(point),
                    |point| blocked.contains(&point),
                );
                if detour.is_empty() {
                    unit.path.clone()
                } else {
                    detour
                }
            } else if rule.air {
                VecDeque::from([goal])
            } else {
                // Finish the next step on the current pursuit before joining the
                // route to the new target position.
                let origin = pursuit_waypoint.unwrap_or(current);
                let mut ignored = None;
                if infantry
                    && !unit.pursuing_last_target
                    && matches!(
                        unit.order.kind,
                        OrderType::Attack | OrderType::ForceAttack | OrderType::GuardArea
                    )
                {
                    let target_id = match unit.order.target {
                        Some(OrderTarget::Unit(target)) => Some(target),
                        _ => unit.auto_target,
                    };
                    if let Some(target) = target_id.and_then(|id| self.unit(id)) {
                        if self.rules[target.rule].object_type != BUILDING {
                            self.reconnect_infantry_tiles(&[target.tile()], None);
                        } else if self
                            .map
                            .index(goal)
                            .is_some_and(|index| self.occupied[index] == target_id)
                        {
                            ignored = target_id;
                            self.reconnect_infantry_foundation(target.rule, target.tile(), ignored);
                        }
                    }
                }
                let mut path = self.map.find_route(origin, goal, infantry, |point| {
                    self.map
                        .index(point)
                        .and_then(|index| self.occupied[index])
                        .is_some_and(|blocker| Some(blocker) != ignored)
                });
                if let Some(waypoint) = pursuit_waypoint {
                    path.push_front(waypoint);
                }
                path
            };
            let unit = self.unit(id).expect("existing unit");
            let retry_from_current = infantry
                && unit.order.kind == OrderType::AttackMove
                && unit.destination.is_none()
                && path.is_empty()
                && self.general.close_enough.is_some_and(|distance| {
                    current.distance_squared(goal) as f64 > distance * distance
                })
                && self.infantry_relocation_tile(id, current, goal) == Some(current);
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.path = path;
            unit.destination = Some(goal);
            unit.next_repath = self.tick + RETRY_PATH_TICKS;
            unit.retaining_infantry_move = false;
            if repath_around_units {
                unit.repath_around_units = false;
                unit.waiting_for_waypoint = None;
            }
            if retry_from_current {
                // The first plan failed and selected the current tile as
                // its fallback. The movement task ends on the next update.
                return false;
            }
        }
        let unit = self.unit(id).expect("existing unit");
        let Some(&point) = unit.path.front() else {
            return unit.destination == Some(goal);
        };
        if self.tick < unit.next_waypoint {
            return false;
        }
        if infantry
            && unit.waypoint != Some(point)
            && self.units.iter().flatten().any(|vehicle| {
                self.rules[vehicle.rule].object_type == VEHICLE
                    && !self.is_airborne(vehicle)
                    && (vehicle.tile() == point || vehicle.drive.reserves_while_moving(point))
                    && !self.infantry_can_follow_vehicle(unit, vehicle, point)
            })
        {
            if unit.waiting_for_waypoint.is_some_and(|(tile, since)| {
                tile == point && self.tick - since > INFANTRY_PLANNING_BAILOUT_TICKS
            }) {
                self.units[id as usize]
                    .as_mut()
                    .expect("waiting infantry")
                    .repath_around_units = true;
                return self.move_unit(id, goal);
            }
            let infantry_heading = drive::heading_to(
                f64::from(point.x) + unit.subcell.0 - unit.x,
                f64::from(point.y) + unit.subcell.1 - unit.y,
            );
            let passing = unit.infantry_step.is_some_and(|step| {
                self.tick.saturating_sub(step.tick) <= INFANTRY_WAYPOINT_SETTLE_TICKS + 1
            }) && self.units.iter().flatten().any(|blocker| {
                self.rules[blocker.rule].object_type == VEHICLE
                    && blocker.owner == unit.owner
                    && blocker.tile() == point
                    && !self.is_airborne(blocker)
                    && blocker.drive.preparing_waypoint()
                    && (blocker.drive.heading - infantry_heading).abs() <= 45.0
            });
            if passing
                && let Some(detour) =
                    self.find_infantry_detour(id, unit, &unit.path, INFANTRY_OVERTAKE_REJOIN)
            {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing infantry")
                    .path = detour;
                return self.move_unit(id, goal);
            }
            let mut vehicles = self.units.iter().enumerate().filter_map(|(id, other)| {
                let blocker = other.as_ref()?;
                (self.rules[blocker.rule].object_type == VEHICLE
                    && !self.is_airborne(blocker)
                    && blocker.tile() == point)
                    .then_some((id as UnitId, blocker))
            });
            let parked_vehicle = vehicles.find(|(_, blocker)| {
                blocker.path.is_empty() && !blocker.drive.continuing_waypoint()
            });
            if parked_vehicle.is_some() && self.can_end_blocked_move(id, unit, goal) {
                let unit = self.units[id as usize].as_mut().expect("existing infantry");
                unit.path.clear();
                unit.waiting_for_waypoint = None;
                return true;
            }
            if parked_vehicle.is_some_and(|(_, blocker)| blocker.move_aside.is_some()) {
                return false;
            }
            let parked = parked_vehicle.is_some();
            let can_detour = parked
                || (unit.waiting_for_waypoint.is_none()
                    && self.units.iter().flatten().any(|blocker| {
                        let angle = (blocker.drive.heading - infantry_heading).rem_euclid(360.0);
                        let oncoming_vehicle =
                            angle == 180.0 && blocker.path.front() == Some(&current);
                        let meeting_oncoming_vehicle =
                            self.tick == unit.next_waypoint && oncoming_vehicle;
                        let stationary_oncoming_vehicle = oncoming_vehicle
                            && needs_path
                            && blocker.drive.waiting_for_planning_retry(current, self.tick);
                        // Yield around an oncoming vehicle that has been
                        // waiting since this infantry leg began.
                        let vehicle_was_already_waiting = meeting_oncoming_vehicle
                            && blocker.owner == unit.owner
                            && blocker
                                .drive
                                .blocked_since(current)
                                .is_some_and(|since| since <= unit.waypoint_claim_since);
                        let turning_away = angle > 90.0
                            && angle < 270.0
                            && blocker.path.front().is_some_and(|&tile| tile != current);
                        self.rules[blocker.rule].object_type == VEHICLE
                            && !self.is_airborne(blocker)
                            && blocker.tile() == point
                            && (stationary_oncoming_vehicle
                                || vehicle_was_already_waiting
                                || blocker.drive.turning_after_traffic_wait()
                                || !blocker.drive.continuing_waypoint()
                                    && (blocker.drive.waiting_to_follow()
                                        && !meeting_oncoming_vehicle
                                        || blocker.drive.waiting_on_curve() && turning_away
                                        || blocker.drive.pushing_blocker()))
                    }));
            let pushable_vehicle = parked_vehicle
                .filter(|(_, blocker)| {
                    blocker.owner == unit.owner && drive::can_step_aside(blocker)
                })
                .filter(|_| {
                    self.units
                        .iter()
                        .flatten()
                        .filter(|other| {
                            other.tile() == point
                                && !self.is_airborne(other)
                                && matches!(self.rules[other.rule].object_type, VEHICLE | INFANTRY)
                        })
                        .nth(1)
                        .is_none()
                })
                .map(|(blocker_id, _)| blocker_id);
            if can_detour && self.detour_infantry(id, point, true) {
                return self.move_unit(id, goal);
            }
            if parked && self.relocate_blocked_move(id, goal) {
                return false;
            }
            if let Some(blocker_id) = pushable_vehicle {
                let direction = Point::new(point.x - current.x, point.y - current.y);
                self.request_move_aside(
                    blocker_id,
                    direction,
                    self.tick + Tick::from(blocker_id < id),
                );
            }
            let unit = self.units[id as usize].as_mut().expect("existing infantry");
            if unit
                .waiting_for_waypoint
                .is_none_or(|(tile, _)| tile != point)
            {
                unit.waiting_for_waypoint = Some((point, self.tick));
            }
            return false;
        }
        let (subcell, relocates) = if infantry && unit.waypoint != Some(point) {
            let (occupied, blocker) = self.infantry_subcells_at(point, Some(id), Some(unit));
            let uses_map_subcell = unit.desired_subcell() == MAP_INFANTRY_SUBCELL;
            let map_subcell_occupied = uses_map_subcell
                && self.map_infantry_subcell_occupied(point, id, MAP_INFANTRY_SUBCELL);
            let blocked_subcells =
                occupied.iter().all(|&taken| taken) && (!uses_map_subcell || map_subcell_occupied);
            let blocker_is_waiting = blocker.is_some_and(|unit| {
                unit.waiting_for_waypoint.is_some()
                    || (unit.order.kind == OrderType::AttackMove
                        && unit.auto_target.is_some()
                        && unit.waypoint.is_none())
            });
            let shares_pursuit = blocker.is_some_and(|blocker| {
                matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    && matches!(
                        blocker.order.kind,
                        OrderType::Attack | OrderType::ForceAttack
                    )
                    && unit.order.target == blocker.order.target
                    && !unit.pursuing_last_target
                    && !blocker.pursuing_last_target
            });
            let blocker_stalled = self.general.close_enough.is_some()
                && blocker.is_some_and(|blocker| {
                    blocker.waypoint.is_none()
                        && self.tick > blocker.next_waypoint
                        && blocker.path.front().is_some_and(|&next| {
                            self.occupied_infantry_subcells(
                                next,
                                self.unit_ids.get(&blocker.key).copied(),
                            )
                            .iter()
                            .all(|&taken| taken)
                        })
                });
            let blocker_is_idle = blocker.is_some_and(|blocker| {
                blocker.tile() == point
                    && blocker.at_waypoint(self.tick)
                    && blocker.path.is_empty()
                    && (blocker.destination.is_none() || blocker.next_waypoint < self.tick)
            });
            let blocker_has_order_but_has_not_started_moving = blocker_is_idle
                && blocker.is_some_and(|blocker| {
                    blocker.destination.is_none()
                        && !blocker.retaining_infantry_move
                        && matches!(
                            blocker.order.kind,
                            OrderType::Attack
                                | OrderType::ForceAttack
                                | OrderType::AttackMove
                                | OrderType::Move
                                | OrderType::ForceMove
                        )
                });
            let waiting_for_stopped_column = unit.waiting_for_waypoint.is_some()
                && blocker.is_some_and(|blocker| {
                    blocker
                        .waiting_for_waypoint
                        .zip(blocker.infantry_step)
                        .is_some_and(|((_, since), step)| {
                            since.saturating_sub(step.tick) <= INFANTRY_WAYPOINT_SETTLE_TICKS
                        })
                });
            if ((blocked_subcells && blocker_is_idle) || blocker_is_waiting || blocker_stalled)
                && !waiting_for_stopped_column
                && self.can_end_blocked_move(id, unit, goal)
            {
                let unit = self.units[id as usize].as_mut().expect("existing infantry");
                unit.path.clear();
                unit.waiting_for_waypoint = None;
                return true;
            }
            if unit.waiting_for_waypoint.is_some_and(|(blocked, since)| {
                blocked == point && self.tick - since < INFANTRY_WAIT_TIMEOUT
            }) && blocker_is_waiting
            {
                return false;
            }
            let blocker_has_unstarted_group_order = blocker_has_order_but_has_not_started_moving
                && blocker.is_some_and(|blocker| {
                    blocker.move_aside.is_none()
                        && unit.order.kind == OrderType::AttackMove
                        && blocker.order.kind == unit.order.kind
                        && blocker.order.target == unit.order.target
                        && blocker.update_order > unit.update_order
                });
            let blocker_to_push = blocker
                .filter(|blocker| {
                    blocked_subcells
                        && blocker.owner == unit.owner
                        && blocker.tile() == point
                        && (drive::can_step_aside(blocker) || blocker_has_unstarted_group_order)
                })
                .and_then(|blocker| self.unit_ids.get(&blocker.key).copied());
            let passing = blocked_subcells
                && blocker.is_some_and(|blocker| {
                    let Some((following, leading)) = unit.infantry_step.zip(blocker.infantry_step)
                    else {
                        return false;
                    };
                    let (leading_heading, leading_speed) = match blocker.waiting_for_waypoint {
                        Some((next, since))
                            if blocker.tile() == point
                                && blocker.waypoint.is_none()
                                && since.saturating_sub(leading.tick)
                                    > INFANTRY_WAYPOINT_SETTLE_TICKS
                                && self.tick - since <= INFANTRY_PLANNING_WAIT_TICKS =>
                        {
                            // A path planned from rest stays eligible for passing
                            // until its first wait expires. A blocked moving unit
                            // goes through collision recovery instead.
                            let dx = f64::from(next.x) + blocker.subcell.0 - blocker.x;
                            let dy = f64::from(next.y) + blocker.subcell.1 - blocker.y;
                            (drive::heading_to(dx, dy) as i16, 0.0)
                        }
                        _ if self.tick.saturating_sub(leading.tick) <= 1 => {
                            (leading.heading, leading.speed)
                        }
                        _ => return false,
                    };
                    let dx = f64::from(point.x) + unit.subcell.0 - unit.x;
                    let dy = f64::from(point.y) + unit.subcell.1 - unit.y;
                    self.tick.saturating_sub(following.tick) <= 3
                        && (drive::heading_to(dx, dy) as i16 - leading_heading).abs() <= 45
                        && following.speed > leading_speed * INFANTRY_OVERTAKE_SPEED_RATIO
                });
            if passing
                && let Some(detour) =
                    self.find_infantry_detour(id, unit, &unit.path, INFANTRY_OVERTAKE_REJOIN)
            {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing infantry")
                    .path = detour;
                return self.move_unit(id, goal);
            }
            if blocker_is_waiting
                && (blocked_subcells || !shares_pursuit)
                && self.detour_infantry(id, point, true)
            {
                return self.move_unit(id, goal);
            }
            if (blocker_is_waiting || (blocked_subcells && blocker_is_idle))
                && self.replan_blocked_infantry_approach(id, goal)
            {
                return false;
            }
            if blocked_subcells {
                if self.detour_infantry(id, point, false) {
                    return self.move_unit(id, goal);
                }
                if blocker_is_idle && self.relocate_blocked_move(id, goal) {
                    return false;
                }
                if needs_path
                    && !repath_around_units
                    && blocker_has_order_but_has_not_started_moving
                    && !blocker_has_unstarted_group_order
                {
                    self.units[id as usize]
                        .as_mut()
                        .expect("waiting infantry")
                        .repath_around_units = true;
                    return false;
                }
                if let Some(blocker_id) = blocker_to_push {
                    let direction = Point::new(point.x - current.x, point.y - current.y);
                    self.request_move_aside(
                        blocker_id,
                        direction,
                        self.tick + Tick::from(blocker_id < id),
                    );
                }
                let unit = self.units[id as usize].as_mut().expect("waiting infantry");
                if unit
                    .waiting_for_waypoint
                    .is_none_or(|(blocked, _)| blocked != point)
                {
                    unit.waiting_for_waypoint = Some((point, self.tick));
                }
                return false;
            }
            let unit = self.unit(id).expect("existing unit");
            let desired = unit.desired_subcell();
            let next = if map_subcell_occupied {
                occupied
                    .iter()
                    .position(|&taken| !taken)
                    .map_or(desired, |index| INFANTRY_SUBCELLS[index])
            } else {
                next_infantry_subcell(desired, occupied)
            };
            if next == desired {
                (unit.subcell, false)
            } else {
                (next, true)
            }
        } else {
            (unit.subcell, false)
        };
        let unit = self.units[id as usize].as_mut().expect("existing unit");
        if infantry && unit.waypoint != Some(point) {
            unit.waypoint_claim_since = self.tick;
            unit.waiting_for_waypoint = None;
        }
        if relocates {
            unit.desired_subcell = None;
        }
        unit.subcell = subcell;
        let x = f64::from(point.x) + unit.subcell.0;
        let y = f64::from(point.y) + unit.subcell.1;
        let world_x = unit.x + 0.5;
        let world_y = unit.y + 0.5;
        let (dx, dy) = if infantry {
            ((x + 0.5) - world_x, (y + 0.5) - world_y)
        } else {
            (x - unit.x, y - unit.y)
        };
        let distance = if infantry {
            infantry_length(dx, dy)
        } else {
            (dx * dx + dy * dy).sqrt()
        };
        let mut infantry_velocity = None;
        if infantry && distance > 0.0 {
            let inverse_distance = 1.0 / distance;
            let vx = (dx * inverse_distance) * speed;
            let vy = (dy * inverse_distance) * speed;
            infantry_velocity = Some((vx, vy));
            let heading = if unit.waypoint == Some(point) {
                unit.infantry_step.map(|step| step.heading)
            } else {
                None
            };
            unit.infantry_step = Some(InfantryStep {
                tick: self.tick,
                heading: heading.unwrap_or_else(|| drive::heading_to(dx, dy) as i16),
                speed: infantry_length(vx, vy),
                velocity: [vx, vy],
            });
        }
        let speed = if harvesting && unit.path.len() == 1 {
            // Approximate the observed braking on the final harvesting waypoint.
            // The miner keeps creeping until it reaches the tile center.
            let world_step = (distance * 256.0 * 0.05).max(0.7).min(speed * 256.0);
            let world_step = if world_step >= 1.0 {
                world_step.floor()
            } else {
                world_step
            };
            world_step / 256.0
        } else {
            speed
        };
        if distance <= speed {
            unit.x = x;
            unit.y = y;
            unit.path.pop_front();
            if infantry {
                unit.waypoint = None;
                unit.next_waypoint = self.tick + INFANTRY_WAYPOINT_SETTLE_TICKS;
            }
        } else {
            if let Some((vx, vy)) = infantry_velocity {
                unit.waypoint = Some(point);
                // Advance the offset inside the current tile, then combine it
                // with the tile coordinates as the reference engine does.
                unit.x = world_x.floor() + (world_x.fract() + vx) - 0.5;
                unit.y = world_y.floor() + (world_y.fract() + vy) - 0.5;
            } else {
                unit.x += dx * speed / distance;
                unit.y += dy * speed / distance;
            }
        }
        if infantry {
            unit.remember_tile_entry(current, point, self.tick);
        }
        unit.path.is_empty() && unit.destination == Some(goal)
    }

    fn can_end_blocked_move(&self, id: UnitId, unit: &Unit, goal: Point) -> bool {
        let Some(close_enough) = self.general.close_enough else {
            return false;
        };
        let tile = unit.tile();
        if !matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
            || tile.distance_squared(goal) as f64 > close_enough * close_enough
            || self.units.iter().enumerate().any(|(i, other)| {
                i != id as usize
                    && other.as_ref().is_some_and(|other| {
                        self.rules[other.rule].object_type == INFANTRY
                            && other.jump.is_none()
                            && !self.is_airborne(other)
                            && other.tile() == tile
                            && other.waypoint.is_none()
                            && other.subcell == unit.subcell
                    })
            })
        {
            return false;
        }
        let Some(subcell) = INFANTRY_SUBCELLS
            .iter()
            .position(|&subcell| subcell == unit.desired_subcell())
        else {
            return false;
        };
        unit.path.iter().all(|&point| {
            self.blocked(point)
                || self.ground_vehicle_at(point)
                || self.units.iter().flatten().any(|other| {
                    !self.is_airborne(other) && other.drive.reserves_while_moving(point)
                })
                || self.occupied_infantry_subcells(point, Some(id))[subcell]
        })
    }

    fn replan_blocked_infantry_approach(&mut self, id: UnitId, goal: Point) -> bool {
        let unit = self.unit(id).expect("existing infantry");
        let from = unit.tile();
        if !matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
            || unit.path.back() == Some(&goal)
            || ((from.x - goal.x).abs() <= 1 && (from.y - goal.y).abs() <= 1)
        {
            return false;
        }
        let Some(subcell) = INFANTRY_SUBCELLS
            .iter()
            .position(|&offset| offset == unit.desired_subcell())
        else {
            return false;
        };
        if !unit.path.iter().copied().all(|point| {
            self.ground_vehicle_at(point)
                || self.occupied_infantry_subcells(point, Some(id))[subcell]
        }) {
            return false;
        }
        let path = self.map.find_infantry_route_avoiding(
            from,
            goal,
            |point| self.blocked(point),
            |point| unit.path.contains(&point),
        );
        if path.is_empty() {
            return false;
        }
        let unit = self.units[id as usize].as_mut().expect("existing infantry");
        unit.path = path;
        unit.next_waypoint = self.tick + 1;
        unit.waiting_for_waypoint = None;
        true
    }

    fn relocate_blocked_move(&mut self, id: UnitId, goal: Point) -> bool {
        let unit = self.unit(id).expect("existing infantry");
        let Some(close_enough) = self.general.close_enough else {
            return false;
        };
        let from = unit.tile();
        if !matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
            || unit.path.back() != Some(&goal)
            || from.distance_squared(goal) as f64 <= close_enough * close_enough
        {
            return false;
        }
        let Some(subcell) = INFANTRY_SUBCELLS
            .iter()
            .position(|&offset| offset == unit.desired_subcell())
        else {
            return false;
        };
        let occupied = |point| {
            self.ground_vehicle_at(point)
                || self.occupied_infantry_subcells(point, Some(id))[subcell]
        };
        if !unit.path.iter().copied().all(occupied) || occupied(from) {
            return false;
        }
        let elevation = self.map.tile(goal).map_or(0, |tile| tile.elevation);
        let destination = (1..=5)
            .flat_map(|distance| crate::map::tile_ring(goal, distance))
            .find(|&point| {
                point != from
                    && self.map.tile(point).is_some_and(|tile| {
                        tile.infantry_passable.unwrap_or(tile.passable)
                            && tile.elevation.abs_diff(elevation) < 2
                    })
                    && !self.blocked(point)
                    && !occupied(point)
            });
        let Some(destination) = destination else {
            return false;
        };
        let path = self.map.find_infantry_path_with_limit(
            from,
            destination,
            usize::MAX,
            |point| self.blocked(point),
            |point| unit.path.contains(&point),
        );
        if path.is_empty() {
            return false;
        }
        let unit = self.units[id as usize].as_mut().expect("existing infantry");
        unit.order.target = Some(OrderTarget::Tile(destination));
        unit.destination = Some(destination);
        unit.path = path;
        unit.next_waypoint = self.tick + 2;
        unit.waiting_for_waypoint = None;
        true
    }

    fn detour_infantry(&mut self, id: UnitId, waypoint: Point, blocker_is_waiting: bool) -> bool {
        let unit = self.unit(id).expect("existing infantry");
        let stopped_blocker = self.units.iter().flatten().any(|other| {
            self.rules[other.rule].object_type == INFANTRY
                && other.tile() == waypoint
                && other.desired_subcell() == unit.desired_subcell()
                && other.reserved_waypoint().is_none()
                && (other.fire_windup.is_some()
                    || (other.deployed && other.at_waypoint(self.tick))
                    || other
                        .infantry_step
                        .is_none_or(|step| self.tick.saturating_sub(step.tick) > 3))
        });
        if !stopped_blocker && !blocker_is_waiting {
            return false;
        }
        let Some(detour) = self.find_infantry_detour(id, unit, &unit.path, 1) else {
            return false;
        };
        self.units[id as usize]
            .as_mut()
            .expect("existing infantry")
            .path = detour;
        true
    }

    fn find_infantry_detour(
        &self,
        id: UnitId,
        unit: &Unit,
        path: &VecDeque<Point>,
        first_rejoin: usize,
    ) -> Option<VecDeque<Point>> {
        let subcell = INFANTRY_SUBCELLS
            .iter()
            .position(|&offset| offset == unit.desired_subcell())?;
        let occupied = |point| {
            self.ground_vehicle_at(point)
                || self.occupied_infantry_subcells(point, Some(id))[subcell]
        };
        let (index, &rejoin) = path
            .iter()
            .enumerate()
            .skip(first_rejoin)
            .find(|&(_, &point)| !self.blocked(point) && !occupied(point))?;
        let mut detour = self.map.find_infantry_path_with_limit(
            unit.tile(),
            rejoin,
            15,
            |point| self.blocked(point),
            |point| {
                occupied(point)
                    || (first_rejoin > 1 && path.iter().take(index).any(|&old| point == old))
            },
        );
        if detour.is_empty() {
            return None;
        }
        detour.extend(path.iter().skip(index + 1));
        Some(detour)
    }

    pub(super) fn occupied_infantry_subcells(
        &self,
        tile: Point,
        exclude: Option<UnitId>,
    ) -> [bool; 3] {
        self.infantry_subcells_at(tile, exclude, None).0
    }

    pub(super) fn map_infantry_subcell_occupied(
        &self,
        tile: Point,
        id: UnitId,
        subcell: (f64, f64),
    ) -> bool {
        (subcell == MAP_INFANTRY_SUBCELL
            && self
                .map
                .tile(tile)
                .and_then(|tile| tile.terrain_occupied_subcells)
                .is_some_and(|mask| mask & (1 << 3) != 0))
            || self.units.iter().enumerate().any(|(index, other)| {
                index as UnitId != id
                    && other.as_ref().is_some_and(|other| {
                        self.rules[other.rule].object_type == INFANTRY
                            && other.jump.is_none()
                            && !self.is_airborne(other)
                            && other.desired_subcell() == subcell
                            && (other.tile() == tile || other.reserved_waypoint() == Some(tile))
                    })
            })
    }

    fn infantry_subcells_at(
        &self,
        tile: Point,
        exclude: Option<UnitId>,
        mover: Option<&Unit>,
    ) -> ([bool; 3], Option<&Unit>) {
        let terrain = self
            .map
            .tile(tile)
            .and_then(|tile| tile.terrain_occupied_subcells)
            .unwrap_or(0);
        let mut occupied = std::array::from_fn(|index| terrain & (1 << index) != 0);
        let mut first_matching = None;
        for (id, unit) in self.units.iter().enumerate() {
            let Some(unit) = unit.as_ref() else { continue };
            if Some(id as UnitId) == exclude
                || self.rules[unit.rule].object_type != INFANTRY
                || unit.jump.is_some()
                || self.is_airborne(unit)
                || (unit.tile() != tile && unit.reserved_waypoint() != Some(tile))
            {
                continue;
            }
            if let Some(index) = INFANTRY_SUBCELLS
                .iter()
                .position(|offset| *offset == unit.desired_subcell())
            {
                occupied[index] = true;
                if mover.is_some_and(|mover| mover.desired_subcell() == unit.desired_subcell()) {
                    let since = if unit.tile() == tile {
                        unit.tile_claim_since
                    } else {
                        unit.waypoint_claim_since
                    };
                    if first_matching.is_none_or(|(first_since, _, _)| since < first_since) {
                        first_matching = Some((since, index, unit));
                    }
                }
            }
        }
        // A moving infantry unit can follow the first occupant out of its
        // subcell when their heading and speed match.
        if let (Some(mover), Some((_, index, leader))) = (mover, first_matching)
            && self.can_follow_infantry(mover, leader, tile)
        {
            occupied[index] = terrain & (1 << index) != 0;
        }
        (occupied, first_matching.map(|(_, _, unit)| unit))
    }

    fn can_follow_infantry(&self, mover: &Unit, leader: &Unit, tile: Point) -> bool {
        let Some((following, leading)) = mover.infantry_step.zip(leader.infantry_step) else {
            return false;
        };
        let dx = f64::from(tile.x) + mover.subcell.0 - mover.x;
        let dy = f64::from(tile.y) + mover.subcell.1 - mover.y;
        mover.desired_subcell() == leader.desired_subcell()
            && mover.waiting_for_waypoint.is_none()
            && leader.waiting_for_waypoint.is_none()
            && self.tick.saturating_sub(following.tick) <= 3
            && self.tick.saturating_sub(leading.tick) <= 1
            && drive::heading_to(dx, dy) as i16 == leading.heading
            && following.speed <= leading.speed
            && leader.tile() == tile
            && leader.waypoint.is_some_and(|waypoint| waypoint != tile)
    }

    pub(super) fn start_factory_egress(&mut self, id: UnitId, path: VecDeque<Point>) {
        let unit = self.units[id as usize].as_mut().expect("spawned infantry");
        unit.subcell = INFANTRY_SUBCELLS[0];
        unit.x += unit.subcell.0;
        unit.y += unit.subcell.1;
        unit.egress = Some(FactoryEgress {
            rally_after_exit: path.back().copied().filter(|_| path.len() > 1),
            path,
            resume_at: self.tick + 1,
            moving: false,
            cleared_factory: false,
            cancel_rally: false,
            order_received_at_waypoint: false,
        });
    }

    fn advance_factory_egress(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing unit");
        let Some(egress) = &unit.egress else {
            return false;
        };
        if self.tick < egress.resume_at {
            return true;
        }
        let cancelled = egress.cancel_rally && !egress.moving;
        let order_received_at_waypoint = egress.order_received_at_waypoint;
        if !cancelled
            && egress.cleared_factory
            && let Some(rally) = egress.rally_after_exit
        {
            // Once clear of the foundation, the rally move treats the factory as a blocker.
            let route = self
                .map
                .find_path(unit.tile(), rally, true, |point| self.blocked(point));
            let unit = self.units[id as usize].as_mut().expect("existing infantry");
            let egress = unit.egress.as_mut().expect("exiting infantry");
            egress.rally_after_exit = None;
            if !route.is_empty() {
                egress.path = route;
            }
            return self.advance_factory_egress(id);
        }
        let Some(&waypoint) = egress.path.front().filter(|_| !cancelled) else {
            let finished_exit_at_waypoint = order_received_at_waypoint && egress.path.is_empty();
            let finished_exit_before_attack_move = finished_exit_at_waypoint
                && unit
                    .queued
                    .front()
                    .is_some_and(|order| order.kind == OrderType::AttackMove);
            let exit_reached = egress.path.is_empty();
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.egress = None;
            if exit_reached {
                // The completed exit stops before the next order starts.
                unit.infantry_step = None;
            }
            if cancelled {
                if finished_exit_before_attack_move {
                    // A completed exit leaves a tick for passive targeting
                    // before the queued movement starts.
                    return false;
                }
                self.finish_order(id);
                let unit = self.units[id as usize].as_mut().expect("exiting infantry");
                let order = unit.order.kind;
                let starts_move_next_tick = matches!(order, OrderType::Move | OrderType::ForceMove)
                    && finished_exit_at_waypoint;
                if starts_move_next_tick {
                    // The exit ends before the next move task starts. The
                    // idle trait observes the gap during this update.
                    unit.queued_order_released = self.tick;
                }
                return matches!(
                    order,
                    OrderType::Attack | OrderType::ForceAttack | OrderType::Deploy
                ) || (order == OrderType::AttackMove && order_received_at_waypoint)
                    || starts_move_next_tick;
            }
            return false;
        };
        if !egress.moving && self.ground_vehicle_at(waypoint) {
            if !egress.cleared_factory {
                return true;
            }
            // The protected factory exit is complete. A vehicle occupying
            // the remaining rally tile can cancel the infantry's route.
            self.units[id as usize]
                .as_mut()
                .expect("existing unit")
                .egress = None;
            return false;
        }
        if !egress.moving
            && self
                .infantry_subcells_at(waypoint, Some(id), Some(unit))
                .1
                .is_some_and(|blocker| blocker.waiting_for_waypoint.is_some())
            && let Some(detour) = self.find_infantry_detour(id, unit, &egress.path, 1)
        {
            let unit = self.units[id as usize].as_mut().expect("existing infantry");
            unit.egress.as_mut().expect("exiting infantry").path = detour;
            return self.advance_factory_egress(id);
        }
        let subcell = if egress.moving {
            unit.subcell
        } else {
            next_infantry_subcell(
                unit.subcell,
                self.occupied_infantry_subcells(waypoint, Some(id)),
            )
        };
        let exits_factory = !self.blocked(waypoint);
        let unit = self.units[id as usize].as_mut().expect("existing unit");
        let current = unit.tile();
        let egress = unit.egress.as_mut().expect("exiting factory");
        if !egress.moving {
            unit.waypoint_claim_since = self.tick;
        }
        unit.subcell = subcell;
        let x = f64::from(waypoint.x) + subcell.0;
        let y = f64::from(waypoint.y) + subcell.1;
        let dx = x - unit.x;
        let dy = y - unit.y;
        let distance = dx.hypot(dy);
        let speed = self.rules[unit.rule].speed.trunc() / 256.0;
        if distance > 0.0 {
            let inverse_distance = 1.0 / infantry_length(dx, dy);
            let vx = dx * inverse_distance * speed;
            let vy = dy * inverse_distance * speed;
            unit.infantry_step = Some(InfantryStep {
                tick: self.tick,
                heading: drive::heading_to(dx, dy) as i16,
                speed: infantry_length(vx, vy),
                velocity: [vx, vy],
            });
        }
        if distance <= speed {
            unit.x = x;
            unit.y = y;
            egress.path.pop_front();
            egress.moving = false;
            egress.cleared_factory |= exits_factory;
            egress.resume_at = self.tick + INFANTRY_WAYPOINT_SETTLE_TICKS;
        } else {
            egress.moving = true;
            unit.x += dx * speed / distance;
            unit.y += dy * speed / distance;
        }
        unit.remember_tile_entry(current, waypoint, self.tick);
        true
    }

    fn harvest(&mut self, id: UnitId) {
        const ADJACENT_ORE_PRIORITY: [[i32; 3]; 3] = [[8, 5, 6], [3, 0, 2], [7, 4, 1]];

        let unit = self.unit(id).expect("existing unit");
        if unit.next_harvest > self.tick {
            return;
        }
        let owner = unit.owner;
        let current = unit.tile();
        let spec = &self.rules[unit.rule];
        let limit = if spec.storage > 0 {
            spec.storage
        } else if spec.primary.is_some() {
            40
        } else {
            20
        };
        if let Some(job) = unit.docking.as_ref().filter(|job| {
            !spec.teleporter.unwrap_or_else(|| spec.primary.is_none())
                && self.unit(job.refinery).is_none()
        }) {
            let destination = match job.ground_phase {
                Some(GroundDockPhase::Queueing) => Some(job.entrance),
                Some(GroundDockPhase::Approaching) => Some(job.dock),
                _ => None,
            };
            // The return task lets its current move finish before choosing another refinery.
            if let Some(goal) = destination.filter(|goal| unit.destination == Some(*goal)) {
                if !self.drive_unit(id, goal) {
                    return;
                }
                self.units[id as usize]
                    .as_mut()
                    .expect("existing unit")
                    .docking = None;
                return;
            }
        }
        let refinery = self
            .units
            .iter()
            .enumerate()
            .filter_map(|(id, unit)| unit.as_ref().map(|unit| (id as UnitId, unit)))
            .filter(|(_, other)| other.owner == owner && self.rules[other.rule].refinery)
            .min_by_key(|(id, other)| {
                let different_dock = unit.docking.as_ref().is_none_or(|job| job.refinery != *id);
                (different_dock, current.distance_squared(other.tile()))
            });
        let has_refinery = refinery.is_some();
        if !has_refinery && unit.resource.is_none() && unit.order.kind != OrderType::Gather {
            return;
        }
        if unit.bails >= limit || unit.returning_cargo {
            let Some((refinery_id, refinery)) = refinery else {
                return;
            };
            let refinery_rule = &self.rules[refinery.rule];
            let anchor = refinery.tile();
            let queueing_cell = refinery_rule.queueing_cell.or_else(|| {
                // Older scenario exports only recorded the refinery foundation.
                (refinery_rule.width > 1)
                    .then(|| Point::new(refinery_rule.width, refinery_rule.height / 2))
            });
            let (entrance, dock) = if let Some(offset) = queueing_cell {
                let entrance = Point::new(anchor.x + offset.x, anchor.y + offset.y);
                let dock = Point::new(
                    anchor.x + refinery_rule.width - 1,
                    anchor.y + refinery_rule.height / 2,
                );
                (entrance, dock)
            } else {
                let exit = self.open_near(anchor, 6).unwrap_or(anchor);
                (exit, exit)
            };
            let teleports = spec.teleporter.unwrap_or_else(|| spec.primary.is_none());
            let timed_teleport = teleports && spec.drive.is_some();
            let ground_distance = (!teleports && queueing_cell.is_some() && spec.drive.is_some())
                .then_some(self.general.harvester_too_far_distance)
                .flatten();
            self.units[id as usize]
                .as_mut()
                .expect("existing unit")
                .returning_cargo = true;
            let ready = if timed_teleport {
                self.dock_chrono_miner(id, refinery_id, entrance, dock)
            } else if teleports {
                true
            } else if let Some(distance) = ground_distance {
                self.drive_to_refinery_dock(id, refinery_id, entrance, dock, distance)
            } else if queueing_cell.is_some() {
                self.dock_harvester(id, refinery_id, entrance, dock)
            } else {
                self.move_unit(id, entrance)
            };
            if ready {
                let unit = self.units[id as usize].as_mut().expect("existing unit");
                if queueing_cell.is_none()
                    && !teleports
                    && (unit.x != f64::from(entrance.x) || unit.y != f64::from(entrance.y))
                {
                    return;
                }
                unit.x = f64::from(dock.x);
                unit.y = f64::from(dock.y);
                self.events.push(GameEvent {
                    tick: self.tick,
                    unit: id,
                    key: unit.key.clone(),
                    tile: dock,
                    kind: EventKind::Income {
                        player: owner,
                        amount: unit.cargo,
                    },
                });
                self.players[owner as usize].credits = self.players[owner as usize]
                    .credits
                    .saturating_add(unit.cargo);
                unit.cargo = 0;
                unit.bails = 0;
                unit.returning_cargo = false;
                unit.docking = None;
                if !timed_teleport && ground_distance.is_none() {
                    unit.resource = None;
                }
                unit.path.clear();
                unit.destination = None;
                unit.next_repath = 0;
                // Unloading completes the return task and starts the next
                // gather task in the same update.
                if (timed_teleport || ground_distance.is_some())
                    && let Some(ore) = unit.resource.map(|index| self.map.resources[index])
                    && ore.ore + ore.gems > 0
                {
                    self.drive_unit(id, ore.point);
                }
            }
            return;
        }
        let requested = match unit.order.target {
            Some(OrderTarget::Tile(point)) if unit.order.kind == OrderType::Gather => Some(point),
            _ => None,
        };
        let can_harvest = |res: &ResourceSpec| {
            res.ore + res.gems > 0 && !self.blocked(res.point) && self.map.walkable(res.point)
        };
        let pick = unit
            .resource
            .filter(|&index| can_harvest(&self.map.resources[index]))
            .or_else(|| {
                let center = requested.unwrap_or(current);
                if let Some(radius) = self.general.ore_search_radius {
                    let region = self.map.index(current).map(|index| self.map.regions[index]);
                    let replacing_depleted_ore = unit.resource.is_some() && center == current;
                    return self
                        .map
                        .resources
                        .iter()
                        .enumerate()
                        .filter(|(_, res)| can_harvest(res))
                        .filter(|(_, res)| {
                            self.map
                                .index(res.point)
                                .is_some_and(|index| Some(self.map.regions[index]) == region)
                        })
                        .filter(|(_, res)| {
                            crate::map::tile_ring_rank(center, res.point).0 <= radius
                        })
                        .min_by_key(|(_, res)| {
                            let (ring, offset) = crate::map::tile_ring_rank(center, res.point);
                            let occupied =
                                replacing_depleted_ore && self.drive_obstructed(id, res.point);
                            if replacing_depleted_ore && ring == 1 {
                                let x = (1 + res.point.x - center.x) as usize;
                                let y = (1 + res.point.y - center.y) as usize;
                                (
                                    occupied,
                                    ring,
                                    std::cmp::Reverse(res.gems > 0),
                                    std::cmp::Reverse(res.ore + res.gems),
                                    -ADJACENT_ORE_PRIORITY[y][x],
                                )
                            } else {
                                (
                                    occupied,
                                    ring,
                                    std::cmp::Reverse(false),
                                    std::cmp::Reverse(0),
                                    offset,
                                )
                            }
                        })
                        .map(|(index, _)| index);
                }
                self.map
                    .resources
                    .iter()
                    .enumerate()
                    .filter(|(_, res)| can_harvest(res))
                    .min_by_key(|(_, res)| center.distance_squared(res.point))
                    .map(|(index, _)| index)
            });
        let Some(index) = pick else {
            if unit.bails > 0 {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing unit")
                    .returning_cargo = true;
            }
            return;
        };
        let point = self.map.resources[index].point;
        self.units[id as usize]
            .as_mut()
            .expect("existing unit")
            .resource = Some(index);
        if self.move_unit(id, point) {
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            if unit.x != f64::from(point.x) || unit.y != f64::from(point.y) {
                return;
            }
            let res = &mut self.map.resources[index];
            let value = if res.gems > 0 {
                res.gems -= 1;
                50
            } else {
                res.ore -= 1;
                // The last visible ore clears the overlay without adding a bail.
                if res.ore > 0 { 25 } else { 0 }
            };
            unit.cargo += value;
            unit.bails += u32::from(value > 0);
            unit.next_harvest = self.tick + 16;
            if !has_refinery && requested.is_none() {
                unit.resource = None;
            }
        }
    }

    fn dock_chrono_miner(
        &mut self,
        id: UnitId,
        refinery: UnitId,
        entrance: Point,
        dock: Point,
    ) -> bool {
        const UNLOAD_DELAY: Tick = 2 * BASE_TICK_RATE + 1;
        let unit = self.unit(id).expect("existing miner");
        let busy = unit.tile() != dock
            && self.units.iter().enumerate().any(|(other_id, other)| {
                other_id as UnitId != id
                    && other.as_ref().is_some_and(|other| {
                        (other.tile() == dock && self.rules[other.rule].object_type != BUILDING)
                            || other.docking.as_ref().is_some_and(|job| {
                                job.refinery == refinery
                                    && !matches!(
                                        job.ground_phase,
                                        Some(
                                            GroundDockPhase::Queueing | GroundDockPhase::Waiting(_)
                                        )
                                    )
                            })
                    })
            });
        if unit
            .docking
            .as_ref()
            .is_none_or(|job| job.refinery != refinery)
        {
            let unit = self.units[id as usize].as_mut().expect("existing miner");
            unit.docking = Some(RefineryDocking {
                refinery,
                entrance,
                dock,
                started_at: self.tick,
                unload_at: None,
                ground_phase: busy.then_some(GroundDockPhase::Queueing),
            });
            if busy {
                self.drive_unit(id, entrance);
            }
            return false;
        }
        let turn_rate = self.rules[unit.rule]
            .drive
            .as_ref()
            .expect("drive rules")
            .turn_rate;
        if unit.tile() != dock {
            let phase = unit.docking.as_ref().and_then(|job| job.ground_phase);
            if matches!(phase, Some(GroundDockPhase::Waiting(until)) if self.tick < until) {
                return false;
            }
            if busy {
                if !matches!(phase, Some(GroundDockPhase::Waiting(_))) {
                    let phase = if self.drive_unit(id, entrance) {
                        GroundDockPhase::Waiting(self.tick + 2 * BASE_TICK_RATE)
                    } else {
                        GroundDockPhase::Queueing
                    };
                    self.units[id as usize]
                        .as_mut()
                        .expect("existing miner")
                        .docking
                        .as_mut()
                        .expect("active docking")
                        .ground_phase = Some(phase);
                }
                return false;
            }
            // The miner can teleport once its current movement step reaches
            // a waypoint after the refinery frees its dock.
            if matches!(phase, Some(GroundDockPhase::Queueing))
                && unit.drive.continuing_waypoint()
                && !self.drive_to_waypoint(id, entrance)
            {
                return false;
            }
            let unit = self.units[id as usize].as_mut().expect("existing miner");
            unit.x = f64::from(dock.x);
            unit.y = f64::from(dock.y);
            unit.last_teleport_at = Some(self.tick);
            unit.drive.stop();
            unit.path.clear();
            unit.destination = None;
            let job = unit.docking.as_mut().expect("active docking");
            job.ground_phase = None;
            if unit.drive.heading == 270.0 {
                // An aligned miner starts unloading on the teleport tick.
                job.unload_at = Some(self.tick + UNLOAD_DELAY);
            }
            return false;
        }
        let unit = self.units[id as usize].as_mut().expect("existing miner");
        if !unit.drive.turn_toward(270.0, turn_rate) {
            return false;
        }
        let job = unit.docking.as_mut().expect("active docking");
        self.tick >= *job.unload_at.get_or_insert(self.tick + UNLOAD_DELAY)
    }

    fn dock_harvester(
        &mut self,
        id: UnitId,
        refinery: UnitId,
        entrance: Point,
        dock: Point,
    ) -> bool {
        // Ground miners wait at the queueing cell, pull into the refinery, then
        // unload. These phase durations approximate observed replay timings.
        const ALIGN_TICKS: Tick = 45;
        const ENTER_TICKS: Tick = 36;
        const UNLOAD_TICKS: Tick = 58;
        let unit = self.units[id as usize].as_mut().expect("existing miner");
        if let Some(job) = unit.docking.as_ref().filter(|job| job.refinery == refinery) {
            let elapsed = self.tick - job.started_at;
            let progress = f64::from(elapsed.saturating_sub(ALIGN_TICKS).min(ENTER_TICKS))
                / f64::from(ENTER_TICKS);
            unit.x = f64::from(job.entrance.x) + f64::from(job.dock.x - job.entrance.x) * progress;
            unit.y = f64::from(job.entrance.y) + f64::from(job.dock.y - job.entrance.y) * progress;
            return elapsed >= ALIGN_TICKS + ENTER_TICKS + UNLOAD_TICKS;
        }
        unit.docking = None;
        if self.blocked(entrance) || !self.map.walkable(entrance) || !self.map.walkable(dock) {
            return false;
        }
        self.move_unit(id, entrance);
        let busy = self.units.iter().flatten().any(|other| {
            other
                .docking
                .as_ref()
                .is_some_and(|job| job.refinery == refinery)
        });
        let unit = self.units[id as usize].as_mut().expect("existing miner");
        if !busy && unit.x == f64::from(entrance.x) && unit.y == f64::from(entrance.y) {
            unit.docking = Some(RefineryDocking {
                refinery,
                entrance,
                dock,
                started_at: self.tick,
                unload_at: None,
                ground_phase: None,
            });
        }
        false
    }

    fn drive_to_refinery_dock(
        &mut self,
        id: UnitId,
        refinery: UnitId,
        entrance: Point,
        dock: Point,
        queue_distance: f64,
    ) -> bool {
        const PAUSE: Tick = 2 * BASE_TICK_RATE + 1;
        let unit = self.unit(id).expect("existing harvester");
        let busy = self.units.iter().enumerate().any(|(other_id, other)| {
            other_id as UnitId != id
                && other
                    .as_ref()
                    .and_then(|other| other.docking.as_ref())
                    .is_some_and(|job| {
                        job.refinery == refinery
                            && !matches!(
                                job.ground_phase,
                                Some(GroundDockPhase::Queueing | GroundDockPhase::Waiting(_))
                            )
                    })
        });
        let phase = unit
            .docking
            .as_ref()
            .filter(|job| job.refinery == refinery)
            .and_then(|job| job.ground_phase)
            .unwrap_or_else(|| {
                if busy
                    || unit.tile().distance_squared(dock) as f64 > queue_distance * queue_distance
                {
                    GroundDockPhase::Queueing
                } else {
                    GroundDockPhase::Approaching
                }
            });
        let next = match phase {
            GroundDockPhase::Queueing => {
                if self.drive_unit(id, entrance) {
                    GroundDockPhase::Waiting(self.tick + 2 * BASE_TICK_RATE)
                } else {
                    phase
                }
            }
            GroundDockPhase::Waiting(until) => {
                if self.tick < until || busy {
                    phase
                } else {
                    self.drive_unit(id, dock);
                    GroundDockPhase::Approaching
                }
            }
            GroundDockPhase::Approaching => {
                if self.drive_unit(id, dock) {
                    GroundDockPhase::Turning
                } else {
                    phase
                }
            }
            GroundDockPhase::Turning => {
                let turn_rate = self.rules[unit.rule]
                    .drive
                    .as_ref()
                    .expect("harvester drive")
                    .turn_rate;
                let unit = self.units[id as usize]
                    .as_mut()
                    .expect("existing harvester");
                if unit.drive.turn_toward(270.0, turn_rate) {
                    GroundDockPhase::Unloading(self.tick + PAUSE)
                } else {
                    phase
                }
            }
            GroundDockPhase::Unloading(until) => return self.tick >= until,
        };
        self.units[id as usize]
            .as_mut()
            .expect("existing harvester")
            .docking = Some(RefineryDocking {
            refinery,
            entrance,
            dock,
            started_at: self.tick,
            unload_at: None,
            ground_phase: Some(next),
        });
        false
    }

    fn target_in_weapon_range(&self, source: &Unit, target: UnitId) -> bool {
        self.visible_pursuit_target(source, target)
            .and_then(|target| self.weapon(source, target).map(|weapon| (target, weapon)))
            .is_some_and(|(target, weapon)| self.in_weapon_range(source, target, weapon))
    }

    fn advance_attack_tick(&mut self, id: UnitId, damage: &mut Vec<WeaponHit>) -> bool {
        let unit = self.units[id as usize].as_mut().expect("existing unit");
        unit.retaliation_pending = false;
        let starting_attack_move = std::mem::take(&mut unit.attack_move_pending);
        let unit = self.unit(id).expect("existing unit");
        if unit.deployed
            && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
            && let Some(OrderTarget::Unit(target)) = unit.order.target
            && !self.target_in_weapon_range(unit, target)
        {
            // When a wind-up ends, a deployed unit drops a target that
            // left its range before the idle cooldown updates.
            self.finish_order(id);
        }
        let unit = self.unit(id).expect("existing unit");
        let previous_target = unit.auto_target;
        let previous_order = unit.order.target;
        let rule = &self.rules[unit.rule];
        let attack_move = unit.order.kind == OrderType::AttackMove;
        let infantry_attack_move =
            attack_move && rule.object_type == INFANTRY && rule.jumpjet.is_none();
        let driving_attack_move = attack_move && rule.drive.is_some();
        let starting_drive_route =
            driving_attack_move && unit.destination.is_none() && self.tick == unit.next_repath;
        if driving_attack_move {
            match unit.attack_move_interruption {
                AttackMoveInterruption::DormantChild => return true,
                AttackMoveInterruption::DormantOpportunity
                    if previous_target.is_some()
                        && unit.opportunity_target.is_none_or(|(target, _)| {
                            previous_target == Some(target)
                                || !self.target_in_weapon_range(unit, target)
                        }) =>
                {
                    // The new attack child starts first. The old opportunity
                    // task then ends and clears the shared attack state.
                    let unit = self.units[id as usize].as_mut().expect("existing driver");
                    unit.attack_move_interruption = AttackMoveInterruption::DormantChild;
                    unit.opportunity_target = None;
                    unit.desired_aim = unit.drive.heading;
                    return true;
                }
                _ => {}
            }
        }
        let Some(target) = self.update_target(id) else {
            if starting_attack_move
                || ((infantry_attack_move || driving_attack_move)
                    && previous_target.is_some()
                    && self.unit(id).is_some_and(|unit| {
                        unit.at_waypoint(self.tick) && !unit.drive.continuing_waypoint()
                    }))
            {
                // Review the route from this tile when the movement task
                // resumes after its attack child ends.
                let unit = self.units[id as usize].as_mut().expect("existing unit");
                if driving_attack_move
                    && unit.opportunity_target.map(|(target, _)| target) == previous_target
                    && previous_target.is_some()
                {
                    // Ending the attack child clears its state, while the
                    // separate opportunity task still occupies the scan slot.
                    unit.attack_move_interruption = AttackMoveInterruption::DormantOpportunity;
                }
                unit.path.clear();
                unit.destination = None;
                unit.next_repath = self.tick;
            }
            return matches!(previous_order, Some(OrderTarget::Unit(_)))
                && self.unit(id).is_some_and(|unit| {
                    unit.order.kind == OrderType::AttackMove && unit.destination.is_some()
                });
        };
        if previous_target != Some(target) && starting_drive_route {
            // Starting the replacement move can schedule an attack child.
            // It starts aiming on the next task update.
            return true;
        }
        if infantry_attack_move && previous_target != Some(target) {
            // The attack child checks range on the next task update, before
            // it commits to firing.
            self.units[id as usize]
                .as_mut()
                .expect("existing infantry")
                .attack_move_pending = true;
            return true;
        }
        // Target selection can finish an explicit attack and start a passive
        // one after the weapon cooldown updates on the same tick.
        let passive = self.unit(id).is_some_and(|unit| {
            matches!(
                unit.order.kind,
                OrderType::Guard | OrderType::GuardArea | OrderType::Gather
            )
        });
        let engaged = self.fire_or_approach(
            id,
            target,
            passive && previous_target != Some(target),
            damage,
        );
        if passive && !engaged {
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.finish_projectile_burst(self.tick);
            unit.auto_target = None;
            unit.passive_scan_cooldown = unit.passive_scan_cooldown.saturating_sub(1);
        }
        engaged
    }

    fn advance_neutral_infantry(&mut self, id: UnitId) -> bool {
        let unit = self.unit(id).expect("existing infantry");
        let rule = &self.rules[unit.rule];
        if unit.owner != NEUTRAL_PLAYER || rule.object_type != INFANTRY || !rule.fraidycat {
            return false;
        }
        let Some(frequency) = self
            .general
            .debris
            .as_ref()
            .map(|debris| debris.idle_action_frequency)
        else {
            return false;
        };
        if unit.order.kind == OrderType::Scatter {
            let starting = unit.order.target.is_none();
            let had_route = !unit.path.is_empty();
            let destination = match unit.order.target {
                Some(OrderTarget::Tile(point)) => Some(point),
                _ => self.scatter_destination(id, &[], &[], true),
            };
            if let Some(point) = destination {
                self.units[id as usize].as_mut().unwrap().order.target =
                    Some(OrderTarget::Tile(point));
                let done = self.move_unit(id, point);
                let unit = self.units[id as usize].as_mut().expect("existing infantry");
                if done {
                    if had_route && unit.tile() != point {
                        // A scatter move tries the destination once more after reaching a fallback tile.
                        unit.next_waypoint += 1;
                    } else if starting && unit.next_waypoint <= self.tick {
                        unit.next_waypoint = self.tick + 1;
                    }
                }
                if !done || self.tick < unit.next_waypoint {
                    unit.idle_action_cooldown = None;
                    return true;
                }
            }
            self.finish_order(id);
        }
        let unit = self.units[id as usize].as_mut().expect("existing infantry");
        if !matches!(
            unit.order.kind,
            OrderType::Guard | OrderType::GuardArea | OrderType::Stop
        ) || unit.auto_target.is_some()
            || unit.move_aside.is_some()
        {
            unit.idle_action_cooldown = None;
            return false;
        }
        match unit.idle_action_cooldown {
            Some(left) if left > 0 => unit.idle_action_cooldown = Some(left - 1),
            elapsed => {
                if elapsed.is_some() && self.engine_random.random() > 0.5 {
                    unit.order(
                        Order {
                            kind: OrderType::Scatter,
                            target: None,
                            pursuit_at_issue: None,
                        },
                        self.tick,
                    );
                }
                let cooldown = frequency - self.engine_random.random() * frequency * 0.5;
                unit.idle_action_cooldown = Some((cooldown * f64::from(BASE_TICK_RATE)) as Tick);
            }
        }
        false
    }

    pub(super) fn update_units(&mut self) -> Vec<WeaponHit> {
        let mut damage = Vec::new();
        let mut airborne = Vec::new();
        for unit in self.units.iter_mut().flatten() {
            unit.motion_origin = [unit.x, unit.y, unit.altitude];
        }
        // Existing projectiles and falling effects update alongside units in
        // world insertion order. New shells prepare their aim after this pass.
        let mut shells = std::mem::take(&mut self.ballistic_flights)
            .into_iter()
            .peekable();
        let mut missiles = std::mem::take(&mut self.homing_flights)
            .into_iter()
            .peekable();
        let mut effects = std::mem::take(&mut self.falling_effects)
            .into_iter()
            .peekable();
        let mut surviving_shells = Vec::with_capacity(shells.len());
        let mut surviving_missiles = Vec::with_capacity(missiles.len());
        let mut surviving_effects = Vec::with_capacity(effects.len());
        for next_unit in self
            .unit_update_order
            .clone()
            .into_iter()
            .map(Some)
            .chain([None])
        {
            let order = match next_unit {
                Some(id) => {
                    let Some(unit) = self.unit(id) else { continue };
                    unit.update_order
                }
                None => u64::MAX,
            };
            loop {
                let shell_order = shells.peek().map_or(u64::MAX, |shell| shell.update_order);
                let missile_order = missiles
                    .peek()
                    .map_or(u64::MAX, |missile| missile.update_order);
                let effect_order = effects
                    .peek()
                    .map_or(u64::MAX, advanced::FallingEffect::update_order);
                let next = shell_order.min(missile_order).min(effect_order);
                if next >= order {
                    break;
                }
                if next == shell_order {
                    let shell = shells.next().expect("shell before unit");
                    surviving_shells.extend(self.advance_ballistic(shell));
                } else if next == missile_order {
                    let missile = missiles.next().expect("missile before unit");
                    surviving_missiles.extend(self.advance_homing(missile));
                } else {
                    let effect = effects.next().expect("falling effect before unit");
                    surviving_effects.extend(self.advance_falling_effect(effect));
                }
            }
            if let Some(id) = next_unit {
                self.update_unit(id, &mut damage, &mut airborne);
                self.fire_driving_opportunity(id, &mut damage);
                // Idle cooldowns and weapon bursts share the engine's random
                // stream, so draw in world update order.
                self.update_idle_action(id);
            }
        }
        self.update_moving_scan_clocks();
        self.advance_advanced_delivery();
        let new_shells = std::mem::take(&mut self.ballistic_flights);
        surviving_shells.extend(
            new_shells
                .into_iter()
                .filter_map(|shell| self.advance_ballistic(shell)),
        );
        self.ballistic_flights = surviving_shells;
        let mut new_missiles = std::mem::take(&mut self.homing_flights);
        self.prepare_homing_launches(&mut new_missiles);
        surviving_missiles.append(&mut new_missiles);
        self.homing_flights = surviving_missiles;
        if self.general.crew.is_some() {
            for id in 1..self.units.len() as UnitId {
                if self.unit(id).is_some_and(|unit| {
                    matches!(unit.survivor_scatter, Some(crew::SurvivorScatter::Pending(at)) if self.tick >= at)
                }) {
                    self.start_survivor_scatter(id);
                }
            }
        }
        surviving_effects.append(&mut self.falling_effects);
        self.falling_effects = surviving_effects;
        for id in airborne {
            self.advance_jump(id);
        }
        damage
    }

    fn fire_driving_opportunity(&mut self, id: UnitId, damage: &mut Vec<WeaponHit>) {
        let Some(unit) = self.unit(id) else { return };
        let Some((target, acquired)) = unit.opportunity_target else {
            return;
        };
        let attack_child_pending = unit.attack_move_pending && unit.auto_target == Some(target);
        let dormant_child = unit.attack_move_interruption == AttackMoveInterruption::DormantChild;
        if unit.order.kind != OrderType::AttackMove
            || unit.auto_target.is_some() && !attack_child_pending && !dormant_child
            || unit.attack_move_interruption == AttackMoveInterruption::DormantOpportunity
            || unit.next_fire > self.tick + 1
            || acquired >= self.tick
            || !unit.drive.continuing_waypoint() && !attack_child_pending && !dormant_child
            || self.rules[unit.rule].turret_turn_rate.is_none()
            || !self.target_in_weapon_range(unit, target)
        {
            return;
        }
        // The firing task still updates before a newly scheduled attack child starts.
        let unit = self.units[id as usize].as_mut().expect("existing driver");
        Self::rotate_turret(unit, &self.rules[unit.rule]);
        unit.passive_target_acquired = self.tick;
        self.fire_or_approach(id, target, false, damage);
        if dormant_child {
            // Starting a separate opportunity task sets the attack state
            // shared with the stalled attack child.
            self.units[id as usize]
                .as_mut()
                .expect("existing driver")
                .attack_move_interruption = AttackMoveInterruption::None;
        }
    }

    fn update_unit(&mut self, id: UnitId, damage: &mut Vec<WeaponHit>, airborne: &mut Vec<UnitId>) {
        let Some(unit) = self.unit(id) else {
            return;
        };
        if unit.free_unit_at.is_some_and(|at| self.tick >= at) {
            self.release_free_unit(id);
        }
        let unit = self.unit(id).expect("existing unit");
        if unit.rocket_flight.is_some() || unit.crashing.is_some() {
            return;
        }
        if unit.jump.is_some() {
            airborne.push(id);
            return;
        }
        if unit.self_heal_cooldown.is_some() {
            self.advance_self_healing(id);
        }
        if self.advance_deployment(id)
            || self.advance_factory_egress(id)
            || self.advance_factory_departure(id)
            || self.advance_move_aside(id)
            || self.advance_survivor_scatter(id)
            || self.advance_neutral_infantry(id)
        {
            return;
        }
        let unit = self.unit(id).expect("existing unit");
        if unit.order.kind == OrderType::Deploy {
            let _ = self.deploy(id);
            let unit = self.unit(id).expect("existing deployer");
            if unit.pending_deploy.is_some() || unit.order.kind == OrderType::Deploy {
                return;
            }
            // A deploy callback can leave an infantry unit idle. Its
            // passive targeting trait still updates on the same tick.
        }
        let unit = self.unit(id).expect("existing unit");
        if unit.drive.stop_in_range
            && let (Some(goal), Some((order, requested_at))) =
                (unit.destination, unit.pending_movement_order)
            && matches!(
                order.kind,
                OrderType::Deploy
                    | OrderType::Move
                    | OrderType::ForceMove
                    | OrderType::AttackMove
                    | OrderType::Guard
                    | OrderType::GuardArea
            )
        {
            if !self.drive_unit(id, goal) {
                return;
            }
            if order.kind == OrderType::Deploy {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .order(order, self.tick);
                let _ = self.deploy(id);
                if requested_at < self.tick {
                    self.advance_deployment(id);
                }
                return;
            }
            if matches!(order.kind, OrderType::Guard | OrderType::GuardArea) {
                self.units[id as usize]
                    .as_mut()
                    .expect("existing driver")
                    .order(order, self.tick);
            } else {
                // The new move picks up the fraction left over from the
                // cancelled movement's last step.
                self.retarget_driver(id, order);
            }
            if matches!(
                order.kind,
                OrderType::AttackMove | OrderType::Guard | OrderType::GuardArea
            ) && requested_at == self.tick
            {
                return;
            }
        }
        let unit = self.unit(id).expect("existing unit");
        if unit.drive.cancel_for_attack
            && let (Some(goal), Some((mut order, requested_at))) =
                (unit.destination, unit.pending_movement_order)
        {
            let ending_attack_move = unit.order.kind == OrderType::AttackMove;
            if !self.drive_unit(id, goal) {
                return;
            }
            if let Some(pursuit) = &mut order.pursuit_at_issue
                && let Some(OrderTarget::Unit(target)) = order.target
                && let Some(target) = self.unit(target)
            {
                pursuit.tile = target.tile();
            }
            self.retarget_driver(id, order);
            let unit = self.units[id as usize].as_mut().expect("existing driver");
            if requested_at == self.tick {
                // The new attack has no movement task yet. The locomotor
                // goes idle when the cancelled movement finishes.
                unit.drive.stop();
            }
            unit.next_repath = self.tick + 1;
            if ending_attack_move && requested_at == self.tick {
                // The attack-move finishes before the replacement attack
                // starts updating its turret and checking weapon range.
                return;
            }
        }
        let unit = self.unit(id).expect("existing unit");
        if let Some(goal) = unit.jumpjet_motion.cancel_goal {
            if !self.move_unit(id, goal) {
                return;
            }
            let relocation = self.jumpjet_stop_tile(id);
            let motion = &mut self.units[id as usize]
                .as_mut()
                .expect("existing jumpjet")
                .jumpjet_motion;
            motion.cancel_goal = relocation;
            if relocation.is_some() {
                return;
            }
            self.finish_order(id);
        }
        let unit = self.unit(id).expect("existing unit");
        if unit.fire_windup.is_some_and(|(_, ready)| self.tick < ready) {
            return;
        }
        if unit.pending_movement_order.is_some()
            && unit.order.kind == OrderType::GuardArea
            && self.rules[unit.rule].object_type == INFANTRY
            && (unit.auto_target.is_some() || unit.returning_to_guard)
            && !unit.at_waypoint(self.tick)
            && let Some(goal) = unit.destination
        {
            // The previous pursuit is cancelling. Its movement task keeps
            // the existing waypoint until it reaches a place to stop.
            self.move_unit(id, goal);
            return;
        }
        if let Some((mut order, requested_at)) = unit.pending_movement_order.filter(|_| {
            self.tick > unit.rocket_launching_until
                && (unit.at_waypoint(self.tick)
                    || (self.rules[unit.rule].jumpjet.is_some()
                        && unit.jumpjet_motion.goal.is_none()))
                && !self.can_finish_fire_up(unit)
        }) {
            if requested_at == self.tick && unit.next_waypoint == self.tick {
                return;
            }
            let starting_after_attack =
                requested_at == self.tick && self.has_attack_to_finish(unit);
            let starting_after_blocked_move = requested_at == self.tick
                && matches!(unit.order.kind, OrderType::Move | OrderType::AttackMove)
                && unit.waiting_for_waypoint.is_some();
            let replacing_stationary_guard_attack = requested_at == self.tick
                && order.kind == OrderType::AttackMove
                && self.rules[unit.rule].drive.is_some()
                && matches!(unit.order.kind, OrderType::Guard | OrderType::GuardArea)
                && unit.auto_target.is_some()
                && unit.destination.is_none();
            if order.kind == OrderType::Deploy && starting_after_attack {
                return;
            }
            if let Some(pursuit) = &mut order.pursuit_at_issue
                && let Some(OrderTarget::Unit(target)) = order.target
                && let Some(unit) = self.unit(target).filter(|unit| unit.jump.is_none())
            {
                pursuit.tile = unit.tile();
            }
            let can_reuse_plan = unit.pending_move_plan.as_ref().is_some_and(|(from, path)| {
                unit.tile() == *from && path.front().is_some_and(|&point| !self.blocked(point))
            });
            // If the replacement task is already waiting, it starts as the
            // old movement task ends and keeps the waypoint state for its child.
            let retaining_infantry_move = requested_at < self.tick
                && unit.destination.is_some()
                && self.rules[unit.rule].object_type == INFANTRY
                && matches!(order.kind, OrderType::Attack | OrderType::ForceAttack);
            let ending_pounce =
                (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    || unit.auto_target.is_some())
                    && self.rules[unit.rule]
                        .primary
                        .as_ref()
                        .is_some_and(|weapon| weapon.jump_attack);
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            if self.rules[unit.rule].object_type == VEHICLE
                && (matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
                    || unit.auto_target.is_some())
            {
                unit.desired_aim = unit.drive.heading;
            }
            if order.kind == OrderType::Deploy {
                unit.order(Order::idle(&self.rules[unit.rule]), self.tick);
                unit.deployed = !unit.deployed;
            } else {
                let plan = unit.pending_move_plan.take();
                unit.order(order, self.tick);
                unit.retaining_infantry_move = retaining_infantry_move;
                if can_reuse_plan
                    && order.kind == OrderType::AttackMove
                    && let (Some((_, path)), Some(OrderTarget::Tile(goal))) = (plan, order.target)
                {
                    unit.path = path;
                    unit.destination = Some(goal);
                    unit.next_repath = self.tick + RETRY_PATH_TICKS;
                }
            }
            if ending_pounce {
                // Ending a limbo-launch attack expires the passive scan
                // timer even when an order interrupts the approach.
                unit.passive_scan_cooldown = 0;
            }
            if matches!(order.kind, OrderType::Attack | OrderType::ForceAttack) {
                // A range-closing move starts on the next tick. A unit
                // already in range can begin its firing animation now.
                unit.next_repath = self.tick
                    + 1
                    + Tick::from(
                        self.rules[unit.rule].drive.is_none()
                            && (starting_after_attack || starting_after_blocked_move),
                    );
            }
            if replacing_stationary_guard_attack {
                // The attack-move schedules its own attack child one tick
                // after the old guard attack ends.
                unit.next_repath = self.tick + 1;
            }
            if requested_at == self.tick
                && !self.rules[unit.rule]
                    .jumpjet
                    .is_some_and(|jet| jet.hover_attack)
            {
                return;
            }
        }
        let unit = self.unit(id).expect("existing unit");
        if unit.repair {
            self.repair(id);
        }
        let unit = self.unit(id).expect("existing unit");
        if self.tick < unit.weapons_ready_at {
            return;
        }
        if unit.owner != NEUTRAL_PLAYER
            && self.rules[unit.rule].harvester
            && matches!(unit.order.kind, OrderType::Guard | OrderType::Gather)
        {
            let armed = self.rules[unit.rule].opportunity_fire;
            self.harvest(id);
            let unloading = self.unit(id).is_some_and(|unit| {
                unit.docking.as_ref().is_some_and(|dock| {
                    matches!(dock.ground_phase, Some(GroundDockPhase::Unloading(_)))
                })
            });
            if armed && !unloading {
                self.advance_attack_tick(id, damage);
            }
            return;
        }
        if self.return_to_guard_area(id) {
            return;
        }
        if self.advance_attack_tick(id, damage) {
            return;
        }
        let unit = self.unit(id).expect("existing unit");
        // The passive attack and its return to the guard tile can both
        // run while an explicit order is still waiting in the queue.
        if matches!(unit.order.kind, OrderType::Guard | OrderType::GuardArea)
            && unit.auto_target.is_none()
            && !unit.returning_to_guard
            && !unit.queued.is_empty()
        {
            self.finish_order(id);
            let unit = self.units[id as usize].as_mut().expect("existing unit");
            unit.queued_order_released = self.tick;
            if self.rules[unit.rule].object_type == INFANTRY
                && matches!(unit.order.kind, OrderType::Attack | OrderType::ForceAttack)
            {
                // Starting an attack and starting its range-closing move take separate ticks.
                unit.next_repath = self.tick + 2;
            }
            return;
        }
        if let Some(OrderTarget::Tile(goal)) = unit.order.target
            && self.move_unit(id, goal)
            && self.unit(id).is_some_and(|unit| {
                if unit.pending_movement_order.is_some() || self.tick < unit.next_waypoint {
                    return false;
                }
                if self.tick != unit.next_waypoint
                    || self.rules[unit.rule].object_type != INFANTRY
                    || self.general.close_enough.is_none_or(|distance| {
                        unit.tile().distance_squared(goal) as f64 <= distance * distance
                    })
                {
                    return true;
                }
                // A fallback endpoint leaves another planning tick only
                // when an available tile near the goal could replace it.
                self.infantry_relocation_tile(id, unit.tile(), goal)
                    .is_none()
            })
        {
            self.finish_order(id);
            let unit = self.unit(id).expect("existing unit");
            let rule = &self.rules[unit.rule];
            if (rule.object_type == INFANTRY || rule.drive.is_some())
                && matches!(unit.order.kind, OrderType::Guard | OrderType::GuardArea)
                && unit.attack_move_interruption != AttackMoveInterruption::DormantOpportunity
            {
                // The passive attack trait runs after the move task ends.
                self.advance_attack_tick(id, damage);
            }
        }
    }

    fn infantry_relocation_tile(&self, id: UnitId, from: Point, goal: Point) -> Option<Point> {
        let elevation = self.map.tile(goal).map_or(0, |tile| tile.elevation);
        (0..=5)
            .flat_map(|distance| crate::map::tile_ring(goal, distance))
            .find(|&point| {
                self.map.shares_infantry_region(from, point)
                    && self
                        .map
                        .tile(point)
                        .is_some_and(|tile| tile.elevation.abs_diff(elevation) < 2)
                    && !self.blocked(point)
                    && !self.ground_vehicle_at(point)
                    && self
                        .occupied_infantry_subcells(point, Some(id))
                        .into_iter()
                        .any(|occupied| !occupied)
            })
    }

    fn update_moving_scan_clocks(&mut self) {
        let normal_delay = self.passive_scan_delay(OrderType::Guard);
        for id in 1..self.units.len() as UnitId {
            let Some(unit) = self.unit(id) else { continue };
            let rule = &self.rules[unit.rule];
            // An attack-move child can keep firing while the attack trait
            // scans for its separate opportunity attack.
            if rule.drive.is_none()
                || !rule.opportunity_fire
                || rule.can_passively_attack == Some(false)
                || rule.primary.is_none()
                || unit.attack_move_interruption == AttackMoveInterruption::DormantOpportunity
                || unit.auto_target.is_some_and(|target| {
                    unit.order.kind != OrderType::AttackMove
                        || unit.opportunity_target.is_some_and(|(id, _)| id == target)
                })
            {
                continue;
            }
            let allows_opportunity_fire = if let Some(departure) = unit.factory_departure {
                departure.ramp.is_none() && self.tick >= departure.ready_at
            } else {
                matches!(
                    unit.order.kind,
                    OrderType::Move | OrderType::ForceMove | OrderType::AttackMove
                )
            };
            if allows_opportunity_fire {
                if unit
                    .opportunity_target
                    .is_some_and(|(target, _)| self.target_in_weapon_range(unit, target))
                {
                    // While the attack trait has an opportunity task, it
                    // leaves its scan cooldown paused.
                    continue;
                }
                let refresh_target =
                    unit.passive_scan_cooldown == 0 && unit.order.kind == OrderType::AttackMove;
                let detected = refresh_target.then(|| self.auto_scan(id)).flatten();
                // Opportunity scans share their cooldown with idle scans.
                let unit = self.units[id as usize].as_mut().expect("existing driver");
                if refresh_target {
                    unit.opportunity_target = detected.map(|target| (target, self.tick));
                } else {
                    unit.opportunity_target = None;
                }
                unit.passive_scan_cooldown = unit
                    .passive_scan_cooldown
                    .checked_sub(1)
                    .unwrap_or(normal_delay);
            }
        }
    }

    pub(super) fn apply_weapon_hits(&mut self, damage: Vec<WeaponHit>) {
        for hit in damage {
            // Instant shots settle after the units have moved. A building
            // covering the impact tile takes damage along with the target.
            if let Some(impact) = &hit.direct_impact
                && let Some(target) = self.unit(hit.target)
                && !self.is_airborne(target)
                && let Some(building_id) = self
                    .map
                    .index(target.tile())
                    .and_then(|index| self.occupied[index])
                    .filter(|&id| id != hit.target && id != hit.attacker)
                && let Some(building) = self.unit(building_id)
                && let Some(weapon) = weapon_slots(&self.rules[impact.rule])[impact.weapon_slot]
                && (weapon.affects_allies || self.hostile(impact.owner, building.owner))
            {
                let armor = self.rules[building.rule].armor;
                self.inflict_weapon_hit(WeaponHit {
                    attacker: hit.attacker,
                    target: building_id,
                    damage: impact.base_damage * weapon.verses.get(armor).copied().unwrap_or(1.0),
                    prone_damage: 1.0,
                    temporal: hit.temporal,
                    direct_impact: None,
                });
            }
            self.inflict_weapon_hit(hit);
        }
    }
}

fn in_last_target_range(unit: &Unit, last: LastPursuitTarget) -> bool {
    let (x, y) = if last.cell_rangefinding {
        let tile = unit.tile();
        (f64::from(tile.x), f64::from(tile.y))
    } else {
        (unit.x, unit.y)
    };
    (x - f64::from(last.tile.x)).hypot(y - f64::from(last.tile.y)) <= last.range
}

fn infantry_length(x: f64, y: f64) -> f64 {
    // The reference engine normalizes vectors in leptons using Newton's method.
    // Its final rounding affects whether two infantry speeds compare equal.
    let x = x * 256.0;
    let y = y * 256.0;
    let squared = x * x + y * y;
    if squared == 0.0 {
        return 0.0;
    }
    let mut length = squared / 3.0;
    let mut previous = f64::INFINITY;
    loop {
        let next = (squared / length + length) / 2.0;
        if (next - length).abs() <= 5e-15 || next == previous {
            return next / 256.0;
        }
        previous = length;
        length = next;
    }
}

fn next_infantry_subcell(current: (f64, f64), occupied: [bool; 3]) -> (f64, f64) {
    if INFANTRY_SUBCELLS
        .iter()
        .zip(occupied)
        .any(|(offset, used)| *offset == current && used)
    {
        occupied
            .iter()
            .position(|&used| !used)
            .map_or(current, |index| INFANTRY_SUBCELLS[index])
    } else {
        current
    }
}
