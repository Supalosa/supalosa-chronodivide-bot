use super::{Frame, ScriptedPersona, Threat, towards};
use crate::{BUILDING, BotContext, ObjectRule, Point, QUEUE_COUNT, QueueStatus, Tick, UnitData};
use std::collections::{BTreeMap, HashSet};

pub(super) struct Request {
    item: String,
    priority: f64,
    placement: Option<Point>,
}

impl Request {
    pub(super) fn unit(item: &str, priority: f64) -> Self {
        Self {
            item: item.into(),
            priority,
            placement: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Production {
    requests: BTreeMap<String, Request>,
    last_repair: Tick,
}

impl Production {
    pub(super) fn plan_structures(
        &self,
        frame: &Frame<'_>,
        threat: Option<Threat>,
        context: &mut BotContext<'_>,
        persona: Option<ScriptedPersona>,
    ) -> Vec<Request> {
        if let Some(persona) = persona {
            return plan_persona_structures(frame, threat, context, persona);
        }
        let mut requests = Vec::new();
        for lane in 0..=1 {
            let mut best = None;
            let production = context.player.production();
            for rule in production.get_available_objects(Some(lane)) {
                let weight = priority(rule, frame, threat);
                if weight > 0.0 && best.is_none_or(|(_, previous)| weight > previous) {
                    best = Some((rule, weight));
                }
            }
            let Some((rule, weight)) = best else {
                continue;
            };
            if let Some(tile) = placement(rule, frame, context) {
                requests.push(Request {
                    item: rule.name.clone(),
                    priority: weight,
                    placement: Some(tile),
                });
            }
        }
        requests
    }

    pub(super) fn refresh(
        &mut self,
        requests: impl IntoIterator<Item = Request>,
        strict_structures: bool,
    ) {
        self.requests.retain(|_, request| {
            request.priority = request.priority * 0.75 - 1.0;
            request.priority > 0.5 && !(strict_structures && request.placement.is_some())
        });
        for request in requests {
            if self
                .requests
                .get(&request.item)
                .is_none_or(|previous| request.priority > previous.priority)
            {
                self.requests.insert(request.item.clone(), request);
            }
        }
    }

    pub(super) fn update(&mut self, frame: &Frame<'_>, context: &mut BotContext<'_>) {
        let production = context.player.production();
        let next: [Option<(&ObjectRule, f64)>; QUEUE_COUNT] = std::array::from_fn(|lane| {
            production
                .get_available_objects(Some(lane))
                .filter_map(|rule| {
                    self.requests
                        .get(&rule.name)
                        .map(|request| (rule, request.priority))
                })
                .max_by(|(_, a), (_, b)| a.total_cmp(b))
        });
        // The TypeScript controller's cross-queue sums are defined when every lane has a request.
        let weights = next.iter().try_fold((0.0, 0u64), |(weight, cost), entry| {
            entry.map(|(rule, priority)| (weight + priority, cost + u64::from(rule.cost)))
        });
        for (lane, decision) in next.into_iter().enumerate() {
            let Some(queue) = production.get_queue_data(lane) else {
                continue;
            };
            match (queue.status, queue.items.first(), decision) {
                (QueueStatus::Idle, _, Some((rule, _))) => {
                    context.actions.queue_for_production(lane, &rule.name, 1)
                }
                (QueueStatus::Ready, Some(item), _) if lane < 2 => {
                    let name = &item.rules.name;
                    if let Some(tile) = self
                        .requests
                        .get(name)
                        .and_then(|request| request.placement)
                    {
                        context.actions.place_building(name, tile);
                    } else {
                        context.actions.unqueue_from_production(lane, name, 1);
                    }
                }
                (QueueStatus::Active, Some(item), Some((rule, weight))) => {
                    let current = &item.rules.name;
                    if *current != rule.name {
                        let previous = self
                            .requests
                            .get(current)
                            .map_or(0.0, |request| request.priority);
                        if weight > 2.0 * previous {
                            context.actions.unqueue_from_production(lane, current, 1);
                        }
                    } else if weights.is_some_and(|(total, cost)| {
                        cost > u64::from(frame.player.credits) && weight < total * 0.25
                    }) {
                        context.actions.pause_production(lane);
                    }
                }
                (QueueStatus::OnHold, _, _)
                    if weights.is_some_and(|(total, cost)| {
                        u64::from(frame.player.credits) >= cost
                            || decision.is_some_and(|(_, weight)| weight >= total * 0.25)
                    }) =>
                {
                    context.actions.resume_production(lane)
                }
                _ => {}
            }
        }
        if frame.player.credits > 0 && frame.tick > self.last_repair + 30 {
            self.last_repair = frame.tick;
            for unit in &frame.own {
                if unit.rules.repairable
                    && unit.hit_points < unit.max_hit_points
                    && !unit.has_wrench_repair
                {
                    context.actions.toggle_repair_wrench(unit.id);
                }
            }
        }
    }
}

fn plan_persona_structures(
    frame: &Frame<'_>,
    threat: Option<Threat>,
    context: &mut BotContext<'_>,
    persona: ScriptedPersona,
) -> Vec<Request> {
    let production = context.player.production();
    let mut request = |rule: &ObjectRule, priority| {
        placement(rule, frame, context).map(|tile| Request {
            item: rule.name.clone(),
            priority,
            placement: Some(tile),
        })
    };

    // Keep an already completed item placeable even when an urgent power request takes priority.
    let mut requests: Vec<_> = (0..=1)
        .filter_map(|lane| {
            let queue = production.get_queue_data(lane)?;
            if queue.status != QueueStatus::Ready {
                return None;
            }
            queue.items.first().map(|item| item.rules)
        })
        .filter_map(|rule| request(rule, 1.0))
        .collect();
    let rules = frame.game.rules();
    let power = ["GAPOWR", "NAPOWR", "NANRCT"]
        .into_iter()
        .filter(|name| production.is_available_for_production(name))
        .filter_map(|name| rules.get_building(name))
        .find(|rule| priority(rule, frame, threat) >= 100.0);
    let opening = persona.plan().opening.iter().filter(|(count, names)| {
        frame
            .own
            .iter()
            .filter(|unit| names.contains(&unit.rules.name))
            .count()
            < *count
    });
    let preferred = power.and_then(|rule| request(rule, 120.0)).or_else(|| {
        opening
            .flat_map(|(_, names)| names)
            .filter(|name| production.is_available_for_production(name))
            .filter_map(|name| rules.get_building(name))
            .find_map(|rule| request(rule, 100.0))
    });
    if let Some(preferred) = preferred {
        requests.push(preferred);
        return requests;
    }
    // With the plan complete, leave credits for army production and reinforce only as needed.
    for lane in 0..=1 {
        let best = production
            .get_available_objects(Some(lane))
            .filter(|rule| {
                lane == 1 || matches!(rule.name.as_str(), "GAPOWR" | "NAPOWR" | "NANRCT")
            })
            .map(|rule| (rule, priority(rule, frame, threat)))
            .filter(|(_, score)| *score > 0.0)
            .max_by(|(_, a), (_, b)| a.total_cmp(b));
        if let Some((rule, score)) = best {
            requests.extend(request(rule, score));
        }
    }
    requests
}

fn priority(rule: &ObjectRule, frame: &Frame<'_>, threat: Option<Threat>) -> f64 {
    let count = frame
        .own
        .iter()
        .filter(|unit| unit.rules.name == rule.name)
        .count();
    match rule.name.as_str() {
        "GAPOWR" | "NAPOWR" | "NANRCT" => {
            let power = frame.player.power;
            if power.total < power.drain {
                100.0
            } else if power.total * 2 < power.drain * 2 + rule.power {
                20.0
            } else {
                0.0
            }
        }
        "GAREFN" | "NAREFN" => {
            let harvesters = frame.own.iter().filter(|unit| unit.rules.harvester).count();
            let unserved_yards = frame
                .own
                .iter()
                .filter(|unit| unit.rules.yard)
                .filter(|yard| {
                    !frame.own.iter().any(|unit| {
                        unit.rules.refinery
                            && (unit.tile.x - yard.tile.x).abs() <= 10
                            && (unit.tile.y - yard.tile.y).abs() <= 10
                    })
                })
                .count();
            basic(
                10.0,
                (2 * harvesters * (unserved_yards + 1)).clamp(1, 6),
                count,
                0,
                frame,
            )
        }
        "GAWEAP" | "NAWEAP" => basic(15.0, 3, count, 0, frame),
        "GAPILE" | "NAHAND" => basic(12.0, 1, count, 0, frame),
        "GADEPT" | "NADEPT" => basic(1.0, 1, count, 10_000, frame),
        "GAAIRC" | "AMRADR" | "NARADR" => basic(10.0, 1, count, 500, frame),
        "GATECH" | "NATECH" => basic(20.0, 1, count, 4000, frame),
        "GAPILL" | "NALASR" => static_defence(rule, count, threat, 7.5, 5, false),
        "ATESLA" | "TESLA" => static_defence(rule, count, threat, 10.0, 3, false),
        "NASAM" | "NAFLAK" => static_defence(rule, count, threat, 7.5, usize::MAX, true),
        _ => 0.0,
    }
}

fn basic(base: f64, goal: usize, count: usize, float: u32, frame: &Frame<'_>) -> f64 {
    if count >= goal {
        return 0.0;
    }
    let credits = if float == 0 {
        1.0
    } else {
        (f64::from(frame.player.credits) / f64::from(float)).min(1.0)
    };
    base * (1.0 - count as f64 / goal as f64) * credits
}

fn static_defence(
    rule: &ObjectRule,
    count: usize,
    threat: Option<Threat>,
    strength: f64,
    limit: usize,
    air: bool,
) -> f64 {
    if count >= limit {
        return 0.0;
    }
    let base = if air { 1.0 } else { 2.0 };
    if let Some(threat) = threat {
        let (enemy, ours) = if air {
            (threat.air, threat.friendly_anti_air)
        } else {
            (threat.land, threat.friendly_land + threat.friendly_defence)
        };
        let denominator = ours + strength;
        if enemy > denominator * 1.1 {
            base * enemy / denominator.max(1.0)
        } else {
            0.0
        }
    } else {
        base * (1.0 - count as f64) * strength * 1000.0 / f64::from(rule.cost.max(1))
    }
}

pub(super) fn placement(
    rule: &ObjectRule,
    frame: &Frame<'_>,
    context: &mut BotContext<'_>,
) -> Option<Point> {
    let mut clearance = 1;
    let home = frame.player.start_location;
    let aim = match rule.name.as_str() {
        "GAPOWR" | "NAPOWR" | "NANRCT" => home,
        "GAPILL" | "NALASR" | "ATESLA" | "TESLA" | "NASAM" | "NAFLAK" => {
            clearance = if matches!(rule.name.as_str(), "NASAM" | "NAFLAK") {
                0
            } else {
                2
            };
            let point = towards(home, frame.enemy_start?, 4, 16, 1.5, context);
            context.generate_random(); // The original chooses from one eligible enemy in a 1v1.
            point
        }
        _ => frame.own.iter().find(|unit| unit.rules.yard)?.tile,
    };
    find_site(rule, frame, aim, clearance)
}

pub(super) fn find_site(
    rule: &ObjectRule,
    frame: &Frame<'_>,
    aim: Point,
    clearance: i32,
) -> Option<Point> {
    let map = frame.game.map();
    let mut visited = HashSet::new();
    let mut best = None;
    let structures: Vec<&UnitData<'_>> = frame
        .own
        .iter()
        .filter(|unit| unit.rules.object_type == BUILDING && unit.rules.base_normal)
        .collect();
    let adjacency = rule.adjacent.max(0);
    for building in &structures {
        let from = Point::new(
            building.tile.x - adjacency - rule.width,
            building.tile.y - adjacency - rule.height,
        );
        let width = building.rules.width + 2 * adjacency + rule.width;
        let height = building.rules.height + 2 * adjacency + rule.height;
        // Chrono Divide enumerates placement candidates down each column before advancing x.
        let candidates = (from.x..from.x + width)
            .flat_map(|x| (from.y..from.y + height).map(move |y| Point::new(x, y)));
        for point in candidates.filter(|&point| map.is_passable_tile(point, false)) {
            let distance = point.distance_squared(aim);
            if best.is_some_and(|(_, best)| distance >= best) || !visited.insert(point) {
                continue;
            }
            let blocked = structures.iter().any(|base| {
                let left = base.tile.x - (rule.width - 1) - clearance;
                let top = base.tile.y - (rule.height - 1) - clearance;
                point.x >= left
                    && point.y >= top
                    && point.x < base.tile.x + base.rules.width + clearance
                    && point.y < base.tile.y + base.rules.height + clearance
            });
            if !blocked && frame.game.can_place_building(frame.slot, &rule.name, point) {
                best = Some((point, distance));
            }
        }
    }
    best.map(|(point, _)| point)
}
