use super::*;

const LEPTONS_PER_TILE: f64 = 256.0;
const SIN_SAMPLES: f64 = 1296.0;

pub(super) struct Fragment {
    pub(super) update_order: u64,
    rule: String,
    spawned_at: Tick,
    x: f64,
    y: f64,
    height: f64,
    dx: f64,
    dy: f64,
    dz: f64,
}

impl Fragment {
    fn launch(
        rule: String,
        (x, y): (f64, f64),
        tick: Tick,
        update_order: u64,
        direction: f64,
        speed: f64,
        dz: f64,
    ) -> Self {
        let radians = -(direction + 90.0).to_radians();
        let dx = (sampled_sine(radians + std::f64::consts::FRAC_PI_2) * 1000.0).round();
        let dy = (sampled_sine(radians) * 1000.0).round();
        let scale = speed / dx.hypot(dy);
        Self {
            update_order,
            rule,
            spawned_at: tick,
            x,
            y,
            height: 0.0,
            dx: dx * scale,
            dy: dy * scale,
            dz,
        }
    }

    fn tile(&self) -> Point {
        Point::new(
            (self.x / LEPTONS_PER_TILE).floor() as i32,
            (self.y / LEPTONS_PER_TILE).floor() as i32,
        )
    }

    fn advance(&mut self) {
        self.dz -= 1.0;
        self.x += self.dx;
        self.y += self.dy;
        self.height += self.dz;
    }
}

// The engine samples its sine table down to the previous index before
// rounding and normalizing the horizontal travel direction.
fn sampled_sine(radians: f64) -> f64 {
    let turns = radians / std::f64::consts::TAU;
    let index = ((turns - turns.floor()) * SIN_SAMPLES).floor();
    (index * std::f64::consts::TAU / SIN_SAMPLES).sin()
}

impl State {
    pub(super) fn update_idle_action(&mut self, id: UnitId) {
        let frequency = self
            .general
            .debris
            .as_ref()
            .map(|debris| debris.idle_action_frequency);
        let (Some(frequency), Some(unit)) = (frequency, self.units[id as usize].as_mut()) else {
            return;
        };
        let rule = &self.rules[unit.rule];
        if rule.object_type != INFANTRY || (unit.owner == NEUTRAL_PLAYER && rule.fraidycat) {
            return;
        }
        let just_launched = unit.jump.is_some() && unit.last_fire == Some(self.tick);
        if unit.jump.is_some() && !just_launched {
            return;
        }
        let was_idle_before_autotarget = matches!(
            unit.order.kind,
            OrderType::Stop | OrderType::Guard | OrderType::GuardArea
        ) && (unit.auto_target.is_none()
            || unit.passive_target_acquired == self.tick)
            // The attack trait schedules the return after the idle
            // trait has already run. Only a started return is busy here.
            && !(unit.returning_to_guard && unit.destination == unit.guard_anchor)
            && unit.move_aside.is_none()
            && unit.survivor_scatter.is_none()
            && unit.egress.is_none()
            && unit.factory_departure.is_none()
            && unit.jump.is_none()
            && unit.pending_movement_order.is_none();
        let idle = was_idle_before_autotarget
            || unit.queued_order_released == self.tick
            || (just_launched
                && unit.order.kind != OrderType::AttackMove
                && unit.pending_movement_order.is_none());
        if !idle {
            unit.idle_action_cooldown = None;
        } else if let Some(left) = unit.idle_action_cooldown.filter(|&left| left > 0) {
            unit.idle_action_cooldown = Some(left - 1);
        } else {
            let cooldown = frequency - self.engine_random.random() * frequency * 0.5;
            unit.idle_action_cooldown = Some((cooldown * f64::from(BASE_TICK_RATE)) as Tick);
        }
    }

    pub(super) fn spawn_debris(&mut self, unit: &Unit) {
        let Some(rules) = &self.general.debris else {
            return;
        };
        let rule = &self.rules[unit.rule];
        let Some(source) = rules.sources.get(&rule.name) else {
            return;
        };
        let count = source.min
            + (self.engine_random.random() * (f64::from(source.max) - f64::from(source.min) + 1.0))
                as u32;
        if source.fragments.is_empty() {
            return;
        }
        // All fragment types are selected before any fragment receives motion.
        let selected = (0..count)
            .map(|_| {
                let index = (self.engine_random.random() * source.fragments.len() as f64) as usize;
                source.fragments[index].clone()
            })
            .collect::<Vec<_>>();
        let origin = if rule.object_type == BUILDING {
            (
                (f64::from(unit.tile().x) + f64::from(rule.width) / 2.0) * LEPTONS_PER_TILE,
                (f64::from(unit.tile().y) + f64::from(rule.height) / 2.0) * LEPTONS_PER_TILE,
            )
        } else {
            (
                (unit.x + 0.5) * LEPTONS_PER_TILE,
                (unit.y + 0.5) * LEPTONS_PER_TILE,
            )
        };
        for name in selected {
            let fragment = &self
                .general
                .debris
                .as_ref()
                .expect("debris rules")
                .fragments[&name];
            let direction = (360.0 * self.engine_random.random()).floor();
            let speed = fragment.max_xy_speed * self.engine_random.random();
            let max_z = if fragment.max_z_speed == 0.0 {
                1.5 * fragment.min_z_speed
            } else {
                fragment.max_z_speed
            };
            let dz =
                fragment.min_z_speed + (max_z - fragment.min_z_speed) * self.engine_random.random();
            for _ in 0..4 {
                // The visual spin consumes the same stream as the trajectory.
                self.engine_random.random();
            }
            let order = self.reserve_update_order();
            self.falling_effects
                .push(advanced::FallingEffect::Debris(Fragment::launch(
                    name, origin, self.tick, order, direction, speed, dz,
                )));
        }
    }

    pub(super) fn advance_debris(&mut self, mut fragment: Fragment) -> Option<Fragment> {
        if self.tick == fragment.spawned_at {
            return Some(fragment);
        }
        let rule = &self
            .general
            .debris
            .as_ref()
            .expect("debris rules")
            .fragments[&fragment.rule];
        if rule.duration == 0 || self.tick - fragment.spawned_at <= rule.duration {
            fragment.advance();
            self.map.tile(fragment.tile())?;
            if fragment.height > 0.0 {
                return Some(fragment);
            }
            if rule.elasticity > 0.0 && fragment.dz.abs() >= 1.0 {
                fragment.dz *= -rule.elasticity;
                return Some(fragment);
            }
        }
        self.detonate_debris(fragment);
        None
    }

    pub(super) fn place_smudge(&mut self, tile: Point, dimensions: &[[i32; 2]], legacy: usize) {
        if self.map.land_type(tile) != Some(0)
            || !self
                .map
                .tile(tile)
                .is_some_and(|tile| tile.passable && !tile.slope)
            || self.blocked(tile)
            || self.debris_smudges.contains(&tile)
        {
            return;
        }
        let fits_large_smudge = [(0, 1), (1, 0), (1, 1)]
            .into_iter()
            .all(|(x, y)| self.map.tile(Point::new(tile.x + x, tile.y + y)).is_some());
        let mut options = dimensions
            .iter()
            .copied()
            .filter(|&[width, height]| fits_large_smudge || (width <= 1 && height <= 1));
        let count = if dimensions.is_empty() {
            legacy
        } else {
            options.clone().count()
        };
        if count > 0 {
            let choice = (self.engine_random.random() * count as f64) as usize;
            let [width, height] = options.nth(choice).unwrap_or([1, 1]);
            for dx in 0..width {
                for dy in 0..height {
                    self.debris_smudges
                        .insert(Point::new(tile.x + dx, tile.y + dy));
                }
            }
        }
    }

    fn detonate_debris(&mut self, fragment: Fragment) {
        let tile = fragment.tile();
        let rule = &self
            .general
            .debris
            .as_ref()
            .expect("debris rules")
            .fragments[&fragment.rule];
        if rule.smudge_choices != 0 {
            let dimensions = rule.smudge_dimensions.clone();
            self.place_smudge(tile, &dimensions, rule.smudge_choices);
        }
        let rule = &self
            .general
            .debris
            .as_ref()
            .expect("debris rules")
            .fragments[&fragment.rule];
        if rule.damage <= 0.0 {
            return;
        }
        let distance = |x: f64, y: f64| {
            (x * LEPTONS_PER_TILE - fragment.x)
                .hypot(y * LEPTONS_PER_TILE - fragment.y)
                .hypot(fragment.height)
        };
        let hits = self
            .units
            .iter()
            .enumerate()
            .flat_map(|(id, unit)| {
                let Some(unit) = unit.as_ref().filter(|unit| unit.jump.is_none()) else {
                    return Vec::new();
                };
                let target = &self.rules[unit.rule];
                if self.is_airborne(unit) {
                    return Vec::new();
                }
                let (distances, prone) = if target.object_type == BUILDING {
                    (
                        footprint(target, unit.tile())
                            .map(|point| {
                                if point == tile {
                                    0.0
                                } else {
                                    distance(f64::from(point.x) + 0.5, f64::from(point.y) + 0.5)
                                }
                            })
                            .collect::<Vec<_>>(),
                        1.0,
                    )
                } else {
                    (
                        vec![distance(unit.x + 0.5, unit.y + 0.5)],
                        if !unit.deployed
                            && self.tick.saturating_add(Tick::from(
                                unit.update_order < fragment.update_order,
                            )) < unit.suppressed_until
                        {
                            rule.prone_damage
                        } else {
                            1.0
                        },
                    )
                };
                let armor = target.bonuses(unit.veteran_level).armor;
                let verses = rule.verses.get(target.armor).copied().unwrap_or_default();
                let base = (rule.damage * prone * verses / armor).floor();
                if base <= 0.0 {
                    return Vec::new();
                }
                distances
                    .into_iter()
                    .filter(|&distance| distance <= rule.radius)
                    .filter_map(|distance| {
                        let scale = if rule.radius > 0.0 {
                            1.0 + (rule.splash_edge - 1.0) * distance / rule.radius
                        } else {
                            1.0
                        };
                        let scaled = base * scale;
                        let damage = if scaled < 1.0 && scale >= 0.25 {
                            1
                        } else {
                            scaled as i32
                        };
                        (damage > 0).then_some((id as UnitId, damage))
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (id, amount) in hits {
            self.apply_damage(id, None, amount, false, Some(fragment.update_order));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_first_damaging_debris_flight() {
        let mut fragment = Fragment::launch(
            "DBRIS4SM".into(),
            (9856.0, 14464.0),
            3322,
            0,
            321.0,
            9.817400376778096,
            29.624880726914853,
        );
        for _ in 0..58 {
            fragment.advance();
            assert!(fragment.height > 0.0);
        }
        fragment.advance();
        assert!(fragment.height < 0.0);
        assert_eq!(fragment.tile(), Point::new(39, 54));
        assert!((fragment.x - 10219.814717016929).abs() < 1e-7);
        assert!((fragment.y - 14013.28686331347).abs() < 1e-7);
    }
}
