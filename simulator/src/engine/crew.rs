use super::*;

#[derive(Clone, Copy)]
pub(super) enum SurvivorScatter {
    Pending(Tick),
    Moving(Point),
}

impl State {
    pub(super) fn spawn_crew(&mut self, unit: &Unit) {
        let source = &self.rules[unit.rule];
        let building = source.object_type == BUILDING;
        if !source.crewed || (!building && (source.object_type != VEHICLE || !unit.path.is_empty()))
        {
            return;
        }
        let Some(crew) = &self.general.crew else {
            return;
        };
        let Some(player) = self.players.get(unit.owner as usize) else {
            return;
        };
        let country = &player.spec.country;
        let Some(country) = crew
            .countries
            .get(country)
            .filter(|country| country.divisor > 0.0)
        else {
            return;
        };
        let refund = if source.soylent > 0 {
            source.soylent
        } else {
            (f64::from(source.cost) * crew.refund_percent).floor() as u32
        };
        let count = if refund == 0 {
            0
        } else {
            ((f64::from(refund) / country.divisor) as usize).clamp(1, if building { 5 } else { 1 })
        };
        let Some(&infantry) = self.names.get(&country.infantry) else {
            return;
        };
        let engineer = source
            .yard
            .then(|| self.names.get(&crew.engineer).copied())
            .flatten();
        let anchor = unit.tile();
        if !self.map.walkable(anchor) {
            return;
        }
        // The engine enumerates each column of the foundation before the next.
        let tiles = (0..source.width)
            .flat_map(|x| (0..source.height).map(move |y| Point::new(anchor.x + x, anchor.y + y)))
            .filter(|&point| self.map.tile(point).is_some())
            .collect::<Vec<_>>();
        let mut available = tiles.clone();
        for index in 0..count {
            let tile = if available.is_empty() {
                tiles[(self.engine_random.random() * tiles.len() as f64) as usize]
            } else {
                let index = (self.engine_random.random() * available.len() as f64) as usize;
                available.remove(index)
            };
            let rule = if index + 1 == count {
                engineer.unwrap_or(infantry)
            } else {
                infantry
            };
            let id = self.spawn(unit.owner, rule, tile);
            let survivor = self.units[id as usize].as_mut().expect("surviving crew");
            survivor.subcell = INFANTRY_SUBCELLS[0];
            survivor.x += survivor.subcell.0;
            survivor.y += survivor.subcell.1;
            if building {
                survivor.survivor_scatter = Some(SurvivorScatter::Pending(self.tick + 1));
            }
        }
    }

    pub(super) fn start_survivor_scatter(&mut self, id: UnitId) {
        let origin = self.unit(id).expect("existing survivor").tile();
        let mut choices: Vec<_> = (0..9).collect();
        let mut goal = None;
        while !choices.is_empty() {
            let index = if choices.len() == 1 {
                0
            } else {
                (self.engine_random.random() * (choices.len() + 1) as f64) as usize
            };
            if index == choices.len() {
                continue;
            }
            let offset = choices.remove(index);
            let tile = Point::new(origin.x + offset % 3 - 1, origin.y + offset / 3 - 1);
            if tile == origin || !self.map.walkable(tile) {
                continue;
            }
            goal = Some(tile);
            if !self.drive_obstructed(id, tile) {
                break;
            }
        }
        self.units[id as usize]
            .as_mut()
            .expect("existing survivor")
            .survivor_scatter = goal.map(SurvivorScatter::Moving);
        if let Some(goal) = goal {
            self.move_unit(id, goal);
        }
    }

    pub(super) fn advance_survivor_scatter(&mut self, id: UnitId) -> bool {
        match self.unit(id).expect("existing survivor").survivor_scatter {
            None => false,
            Some(SurvivorScatter::Pending(_)) => true,
            Some(SurvivorScatter::Moving(goal)) => {
                if !self.move_unit(id, goal)
                    || self.tick < self.unit(id).expect("existing survivor").next_waypoint
                {
                    return true;
                }
                let unit = self.units[id as usize].as_mut().expect("existing survivor");
                unit.survivor_scatter = None;
                unit.infantry_step = None;
                false
            }
        }
    }
}
