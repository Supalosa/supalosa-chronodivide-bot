mod frontier;

use crate::model::{MapSpec, Point, ResourceSpec, Tick, TileSpec, UnitId};
use frontier::Frontier;
use std::collections::{HashSet, VecDeque};

pub(crate) const NEIGHBORS: [(i32, i32); 8] = [
    (0, -1),
    (-1, 0),
    (1, 0),
    (0, 1),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

const ISOMETRIC_DIRECTIONS: [(i32, i32); 8] = [
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
    (0, 1),
    (1, 1),
    (1, 0),
];
const ODD_DISPLAY_ROW_NEIGHBORS: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
const EVEN_DISPLAY_ROW_NEIGHBORS: [u8; 8] = [5, 0, 1, 2, 3, 7, 4, 6];
const OPPOSITE_DIRECTION: [u8; 8] = [4, 7, 6, 5, 0, 3, 2, 1];
const WALL: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Routing {
    Basic,
    Infantry,
    Drive,
    Wheel,
}

impl Routing {
    fn vehicle(wheeled: bool) -> Self {
        if wheeled { Self::Wheel } else { Self::Drive }
    }
}

#[derive(Clone, Copy)]
enum PathSearch {
    Exact(usize),
    BestEffort(usize),
}

impl PathSearch {
    const UNLIMITED: Self = Self::Exact(usize::MAX);
}

fn initial_neighbor_order(point: Point, isometric_row_offset: i32) -> [u8; 8] {
    if (point.x + point.y - (isometric_row_offset & 1)) % 2 != 0 {
        ODD_DISPLAY_ROW_NEIGHBORS
    } else {
        EVEN_DISPLAY_ROW_NEIGHBORS
    }
}

pub(crate) struct MapState {
    pub spec: MapSpec,
    pub tiles: Vec<Option<TileSpec>>,
    pub resources: Vec<ResourceSpec>,
    resource_by_tile: Vec<Option<usize>>,
    pub regions: Vec<u32>,
    infantry_regions: Vec<u32>,
    wheel_regions: Vec<u32>,
    infantry_neighbor_order: Vec<[u8; 8]>,
    drive_neighbor_order: Vec<[u8; 8]>,
    wheel_neighbor_order: Vec<[u8; 8]>,
    ore_spawners: Vec<OreSpawner>,
}

struct OreSpawner {
    interval_ticks: Tick,
    rings: [Vec<(usize, Point)>; 2],
}

impl MapState {
    pub fn new(spec: MapSpec) -> Result<Self, String> {
        if !(1..=512).contains(&spec.width) || !(1..=512).contains(&spec.height) {
            return Err("map dimensions must be between 1 and 512".into());
        }
        let size = (spec.width * spec.height) as usize;
        let isometric_row_offset = spec.isometric_row_offset.unwrap_or(1);
        let infantry_neighbor_order: Vec<_> = (0..spec.height)
            .flat_map(|y| {
                (0..spec.width)
                    .map(move |x| initial_neighbor_order(Point::new(x, y), isometric_row_offset))
            })
            .collect();
        let mut map = Self {
            spec,
            tiles: vec![None; size],
            resources: Vec::new(),
            resource_by_tile: vec![None; size],
            regions: Vec::new(),
            infantry_regions: Vec::new(),
            wheel_regions: Vec::new(),
            drive_neighbor_order: infantry_neighbor_order.clone(),
            wheel_neighbor_order: infantry_neighbor_order.clone(),
            infantry_neighbor_order,
            ore_spawners: Vec::new(),
        };
        for tile in &map.spec.tiles {
            let index = map
                .index(tile.point)
                .ok_or_else(|| "map tile outside bounds".to_owned())?;
            if map.tiles[index].replace(*tile).is_some() {
                return Err("duplicate map tile".into());
            }
        }
        for &resource in &map.spec.resources {
            let tile = map
                .index(resource.point)
                .filter(|&tile| map.tiles[tile].is_some())
                .ok_or_else(|| "map resource outside playable tiles".to_owned())?;
            map.resource_by_tile[tile].get_or_insert(map.resources.len());
            map.resources.push(resource);
        }
        let mut spawner_tiles = HashSet::new();
        for spawner in &map.spec.ore_spawners {
            let tile = map
                .index(spawner.point)
                .and_then(|index| map.tiles[index].as_mut());
            let Some(tile) =
                tile.filter(|_| spawner.interval_ticks != 0 && spawner_tiles.insert(spawner.point))
            else {
                return Err("invalid map ore spawner".into());
            };
            tile.passable = false;
            tile.infantry_passable = Some(false);
        }
        for spawner in &map.spec.ore_spawners {
            let rings = std::array::from_fn(|i| {
                let radius = i as i32 + 1;
                let center = spawner.point;
                let mut tiles: Vec<_> = (-radius..=radius)
                    .flat_map(|x| {
                        (-radius..=radius).map(move |y| Point::new(center.x + x, center.y + y))
                    })
                    .filter(|&point| tile_ring_rank(center, point).0 == radius)
                    .filter(|&point| {
                        map.tile(point)
                            .is_some_and(|tile| tile.passable && matches!(tile.land, 0 | 1 | 4 | 9))
                    })
                    .map(|point| (map.index(point).expect("playable ore tile"), point))
                    .collect();
                tiles.sort_unstable_by_key(|&(_, point)| tile_ring_rank(center, point).1);
                tiles
            });
            map.ore_spawners.push(OreSpawner {
                interval_ticks: spawner.interval_ticks,
                rings,
            });
        }
        for &start in &map.spec.starts {
            if !map.walkable(start) {
                return Err("map start outside passable terrain".into());
            }
        }
        map.regions = map.index_regions(Routing::Drive);
        map.infantry_regions = map.index_regions(Routing::Infantry);
        map.wheel_regions = map.index_regions(Routing::Wheel);
        Ok(map)
    }

    pub fn regrow_ore(&mut self, tick: Tick, occupied: &[Option<UnitId>]) {
        const NEW_ORE: u32 = 4;
        const MAX_ORE: u32 = 11;

        for spawner in &self.ore_spawners {
            if tick % spawner.interval_ticks != 0 {
                continue;
            }
            for ring in &spawner.rings {
                let mut existing = None;
                let mut spawned = false;
                for &(tile_index, point) in ring {
                    if occupied[tile_index].is_some() {
                        continue;
                    }
                    match self.resource_by_tile[tile_index] {
                        None => {
                            self.resource_by_tile[tile_index] = Some(self.resources.len());
                            self.resources.push(ResourceSpec {
                                point,
                                ore: NEW_ORE,
                                gems: 0,
                            });
                            spawned = true;
                            break;
                        }
                        Some(index) if self.resources[index].gems == 0 => {
                            let ore = &mut self.resources[index].ore;
                            if *ore == 0 {
                                *ore = NEW_ORE;
                                spawned = true;
                                break;
                            }
                            if *ore < MAX_ORE {
                                existing.get_or_insert(index);
                            }
                        }
                        _ => {}
                    }
                }
                if spawned {
                    break;
                }
                if let Some(index) = existing {
                    self.resources[index].ore += 1;
                    break;
                }
            }
        }
    }

    pub fn index(&self, point: Point) -> Option<usize> {
        (point.x >= 0 && point.y >= 0 && point.x < self.spec.width && point.y < self.spec.height)
            .then(|| (point.y * self.spec.width + point.x) as usize)
    }

    pub fn point(&self, index: usize) -> Point {
        Point::new(
            index as i32 % self.spec.width,
            index as i32 / self.spec.width,
        )
    }

    pub fn tile(&self, point: Point) -> Option<TileSpec> {
        self.index(point).and_then(|idx| self.tiles[idx])
    }

    pub(crate) fn elevation_at(&self, point: Point, x: f64, y: f64) -> f64 {
        // Height at the north-west, north-east, south-west and south-east
        // corners of each ramp type, in terrain levels above the base tile.
        const RAMP_CORNERS: [[f64; 4]; 21] = [
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 1.0, 1.0, 1.0],
            [1.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 0.0],
            [1.0, 1.0, 0.0, 1.0],
            [0.0, 1.0, 1.0, 2.0],
            [1.0, 0.0, 2.0, 1.0],
            [2.0, 1.0, 1.0, 0.0],
            [1.0, 2.0, 0.0, 1.0],
            [0.0, 1.0, 1.0, 0.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 1.0, 0.0],
            [1.0, 0.0, 0.0, 1.0],
        ];
        let Some(tile) = self.tile(point) else {
            return 0.0;
        };
        let base = f64::from(tile.elevation);
        let Some([nw, ne, sw, se]) = tile
            .ramp_type
            .and_then(|id| RAMP_CORNERS.get(usize::from(id)))
        else {
            return base;
        };
        let x = x - f64::from(point.x) + 0.5;
        let y = y - f64::from(point.y) + 0.5;
        let rise =
            nw * (1.0 - x) * (1.0 - y) + ne * x * (1.0 - y) + sw * (1.0 - x) * y + se * x * y;
        base + rise
    }

    pub fn land_type(&self, point: Point) -> Option<u8> {
        const TIBERIUM: u8 = 9;
        let tile = self.index(point)?;
        let land = self.tiles[tile]?.land;
        let has_resource = self.resource_by_tile[tile].is_some_and(|index| {
            let resource = &self.resources[index];
            resource.ore > 0 || resource.gems > 0
        });
        if has_resource {
            Some(TIBERIUM)
        } else {
            Some(if land == TIBERIUM { 0 } else { land })
        }
    }

    pub fn walkable(&self, point: Point) -> bool {
        self.tile(point).is_some_and(|tile| tile.passable)
    }

    pub fn is_wall(&self, point: Point) -> bool {
        self.tile(point).is_some_and(|tile| tile.land == WALL)
    }

    pub fn crush_wall(&mut self, point: Point) -> bool {
        let Some(tile) = self
            .index(point)
            .and_then(|index| self.tiles[index].as_mut())
        else {
            return false;
        };
        let Some(ground) = tile.crushable_wall.take() else {
            return false;
        };
        tile.land = ground.land;
        tile.infantry_passable = Some(ground.infantry_passable);
        self.infantry_regions = self.index_regions(Routing::Infantry);
        self.wheel_regions = self.index_regions(Routing::Wheel);
        true
    }

    fn passable(&self, index: usize, routing: Routing) -> bool {
        self.tiles[index].is_some_and(|tile| match routing {
            Routing::Infantry => tile.infantry_passable.unwrap_or(tile.passable),
            Routing::Wheel => tile.passable && tile.land != WALL,
            Routing::Basic | Routing::Drive => tile.passable,
        })
    }

    fn ground_edge(&self, from: usize, to: usize) -> bool {
        match (self.tiles[from], self.tiles[to]) {
            (Some(from), Some(to)) => from.elevation.abs_diff(to.elevation) <= 1,
            _ => false,
        }
    }

    pub fn reconnect_infantry_tiles(&mut self, tiles: &[Point], blocked: impl Fn(Point) -> bool) {
        self.reconnect_tiles(tiles, Routing::Infantry, blocked);
    }

    pub fn reconnect_drive_tiles(
        &mut self,
        tiles: &[Point],
        wheeled: bool,
        blocked: impl Fn(Point) -> bool,
    ) {
        self.reconnect_tiles(tiles, Routing::vehicle(wheeled), blocked);
    }

    fn reconnect_tiles(
        &mut self,
        tiles: &[Point],
        routing: Routing,
        blocked: impl Fn(Point) -> bool,
    ) {
        let reconnected: HashSet<_> = tiles.iter().copied().collect();
        let mut affected = Vec::new();
        let mut seen = HashSet::new();
        for &tile in tiles {
            for (dx, dy) in [(0, 0), (1, -1), (1, 0), (1, 1), (0, 1)] {
                let node = Point::new(tile.x + dx, tile.y + dy);
                if seen.insert(node) {
                    affected.push(node);
                }
            }
        }
        // Only links touching the removed tiles were deleted. Rebuilt links
        // are appended as the engine visits each tile's left and upper edges.
        for node in affected {
            let Some(i) = self.index(node).filter(|&i| self.passable(i, routing)) else {
                continue;
            };
            if blocked(node) {
                continue;
            }
            for (direction, &(dx, dy)) in ISOMETRIC_DIRECTIONS[..4].iter().enumerate() {
                let neighbor = Point::new(node.x + dx, node.y + dy);
                if !(reconnected.contains(&node) || reconnected.contains(&neighbor))
                    || blocked(neighbor)
                {
                    continue;
                }
                let Some(j) = self.index(neighbor).filter(|&j| self.passable(j, routing)) else {
                    continue;
                };
                if !self.ground_edge(i, j) {
                    continue;
                }
                for (index, edge) in [(i, direction as u8), (j, OPPOSITE_DIRECTION[direction])] {
                    let order = match routing {
                        Routing::Infantry => &mut self.infantry_neighbor_order[index],
                        Routing::Wheel => &mut self.wheel_neighbor_order[index],
                        Routing::Basic | Routing::Drive => &mut self.drive_neighbor_order[index],
                    };
                    let old = order
                        .iter()
                        .position(|&candidate| candidate == edge)
                        .expect("neighbor direction");
                    order[old..].rotate_left(1);
                }
            }
        }
    }

    fn index_regions(&self, routing: Routing) -> Vec<u32> {
        let mut regions = vec![0; self.tiles.len()];
        let mut queue = VecDeque::new();
        let mut region = 0;
        for index in 0..self.tiles.len() {
            if regions[index] != 0 || !self.passable(index, routing) {
                continue;
            }
            region += 1;
            regions[index] = region;
            queue.push_back(index);
            while let Some(current) = queue.pop_front() {
                let from = self.point(current);
                for (dx, dy) in NEIGHBORS {
                    if let Some(next) = self.index(Point::new(from.x + dx, from.y + dy)) {
                        if regions[next] == 0
                            && self.passable(next, routing)
                            && self.ground_edge(current, next)
                        {
                            regions[next] = region;
                            queue.push_back(next);
                        }
                    }
                }
            }
        }
        regions
    }

    fn routing_regions(&self, routing: Routing) -> &[u32] {
        match routing {
            Routing::Infantry => &self.infantry_regions,
            Routing::Wheel => &self.wheel_regions,
            Routing::Basic | Routing::Drive => &self.regions,
        }
    }

    pub fn find_route(
        &self,
        from: Point,
        destination: Point,
        infantry: bool,
        blocked: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        let routing = if infantry {
            Routing::Infantry
        } else {
            Routing::Basic
        };
        self.search_route(
            from,
            destination,
            routing,
            blocked,
            None::<fn(Point) -> bool>,
            PathSearch::UNLIMITED,
        )
    }

    pub fn find_drive_route(
        &self,
        from: Point,
        destination: Point,
        wheeled: bool,
        blocked: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        self.search_route(
            from,
            destination,
            Routing::vehicle(wheeled),
            blocked,
            None::<fn(Point) -> bool>,
            PathSearch::UNLIMITED,
        )
    }

    pub(crate) fn find_drive_route_after_wait(
        &self,
        from: Point,
        destination: Point,
        wheeled: bool,
        blocked: impl Fn(Point) -> bool,
        excluded: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        self.search_route(
            from,
            destination,
            Routing::vehicle(wheeled),
            blocked,
            Some(excluded),
            PathSearch::BestEffort(300),
        )
    }

    pub fn find_infantry_route_avoiding(
        &self,
        from: Point,
        destination: Point,
        blocked: impl Fn(Point) -> bool,
        excluded: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        self.search_route(
            from,
            destination,
            Routing::Infantry,
            blocked,
            Some(excluded),
            PathSearch::UNLIMITED,
        )
    }

    pub(crate) fn shares_infantry_region(&self, from: Point, to: Point) -> bool {
        let regions = self.routing_regions(Routing::Infantry);
        self.index(from)
            .zip(self.index(to))
            .is_some_and(|(from, to)| regions[from] != 0 && regions[from] == regions[to])
    }

    fn search_route(
        &self,
        from: Point,
        destination: Point,
        routing: Routing,
        blocked: impl Fn(Point) -> bool,
        excluded: Option<impl Fn(Point) -> bool>,
        mode: PathSearch,
    ) -> VecDeque<Point> {
        let regions = self.routing_regions(routing);
        let Some(region) = self.index(from).map(|i| regions[i]).filter(|&i| i != 0) else {
            return VecDeque::new();
        };
        let available =
            |point| self.index(point).is_some_and(|i| regions[i] == region) && !blocked(point);
        let search = |point| {
            self.search_path_with_exclusions(
                from,
                point,
                routing,
                &blocked,
                mode,
                excluded.as_ref(),
            )
        };
        if available(destination) {
            return search(destination);
        }
        let elevation = self.tile(destination).map_or(0, |tile| tile.elevation);
        (1..=15)
            .flat_map(|distance| tile_ring(destination, distance))
            .filter(|&point| {
                available(point)
                    && !excluded.as_ref().is_some_and(|excluded| excluded(point))
                    && (routing == Routing::Basic
                        || self.tile(point).unwrap().elevation.abs_diff(elevation) < 2)
            })
            .find_map(|point| {
                let path = search(point);
                (point == from || !path.is_empty()).then_some(path)
            })
            .unwrap_or_default()
    }

    pub fn find_path(
        &self,
        from: Point,
        to: Point,
        infantry: bool,
        blocked: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        let routing = if infantry {
            Routing::Infantry
        } else {
            Routing::Basic
        };
        self.search_path(from, to, routing, blocked, usize::MAX)
    }

    pub fn find_drive_path(
        &self,
        from: Point,
        to: Point,
        wheeled: bool,
        blocked: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        self.search_path(from, to, Routing::vehicle(wheeled), blocked, usize::MAX)
    }

    pub(crate) fn find_drive_path_avoiding(
        &self,
        from: Point,
        to: Point,
        wheeled: bool,
        blocked: impl Fn(Point) -> bool,
        excluded: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        self.search_path_with_exclusions(
            from,
            to,
            Routing::vehicle(wheeled),
            blocked,
            PathSearch::UNLIMITED,
            Some(excluded),
        )
    }

    pub fn find_infantry_path_with_limit(
        &self,
        from: Point,
        to: Point,
        max_expanded: usize,
        blocked: impl Fn(Point) -> bool,
        excluded: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        self.search_path_with_exclusions(
            from,
            to,
            Routing::Infantry,
            blocked,
            PathSearch::Exact(max_expanded),
            Some(excluded),
        )
    }

    pub fn find_drive_detour(
        &self,
        from: Point,
        to: Point,
        wheeled: bool,
        blocked: impl Fn(Point) -> bool,
        excluded: impl Fn(Point) -> bool,
    ) -> VecDeque<Point> {
        self.search_path_with_exclusions(
            from,
            to,
            Routing::vehicle(wheeled),
            blocked,
            PathSearch::Exact(15),
            Some(excluded),
        )
    }

    fn search_path(
        &self,
        from: Point,
        to: Point,
        routing: Routing,
        blocked: impl Fn(Point) -> bool,
        max_expanded: usize,
    ) -> VecDeque<Point> {
        self.search_path_with_exclusions(
            from,
            to,
            routing,
            blocked,
            PathSearch::Exact(max_expanded),
            None::<fn(Point) -> bool>,
        )
    }

    fn search_path_with_exclusions(
        &self,
        from: Point,
        to: Point,
        routing: Routing,
        blocked: impl Fn(Point) -> bool,
        mode: PathSearch,
        excluded: Option<impl Fn(Point) -> bool>,
    ) -> VecDeque<Point> {
        let Some(start) = self.index(from) else {
            return VecDeque::new();
        };
        let Some(goal) = self.index(to) else {
            return VecDeque::new();
        };
        let regions = self.routing_regions(routing);
        if regions[start] == 0
            || regions[start] != regions[goal]
            || blocked(to)
            || excluded.as_ref().is_some_and(|excluded| excluded(to))
        {
            return VecDeque::new();
        }
        let isometric = routing != Routing::Basic;
        let (straight, diagonal) = if isometric {
            (1.0, std::f64::consts::SQRT_2)
        } else {
            (10.0, 14.0)
        };
        let estimate = |point: Point| {
            let dx = f64::from((point.x - to.x).unsigned_abs());
            let dy = f64::from((point.y - to.y).unsigned_abs());
            if isometric {
                dx + dy + (diagonal - 2.0) * dx.min(dy)
            } else {
                10.0 * dx.max(dy) + 4.0 * dx.min(dy)
            }
        };
        let mut open = Frontier::new(self.tiles.len(), isometric);
        let mut closed = vec![false; self.tiles.len()];
        let mut costs = vec![f64::INFINITY; self.tiles.len()];
        let mut parents = vec![usize::MAX; self.tiles.len()];
        costs[start] = 0.0;
        open.update(start, estimate(from), 0.0);
        let (max_expanded, best_effort) = match mode {
            PathSearch::Exact(max) => (max, false),
            PathSearch::BestEffort(max) => (max, true),
        };
        let mut best = start;
        let mut best_estimate = estimate(from);
        let passable = |point| {
            self.index(point)
                .filter(|&index| self.passable(index, routing) && !blocked(point))
        };
        let mut expanded = 0;
        while let Some(index) = open.pop() {
            if index == goal {
                best = goal;
                break;
            }
            if expanded == max_expanded {
                break;
            }
            expanded += 1;
            let cost = costs[index];
            if !cost.is_finite() {
                break;
            }
            closed[index] = true;
            let current = self.point(index);
            // Isometric rows alternate the insertion order of adjacent tiles.
            let direction = |index: u8| ISOMETRIC_DIRECTIONS[usize::from(index)];
            let neighbors = match routing {
                Routing::Basic => NEIGHBORS,
                Routing::Infantry => self.infantry_neighbor_order[index].map(direction),
                Routing::Drive => self.drive_neighbor_order[index].map(direction),
                Routing::Wheel => self.wheel_neighbor_order[index].map(direction),
            };
            for (dx, dy) in neighbors {
                let next = Point::new(current.x + dx, current.y + dy);
                let Some(next_index) = passable(next) else {
                    continue;
                };
                if !isometric && dx != 0 && dy != 0 {
                    let first_blocked = passable(Point::new(current.x + dx, current.y)).is_none();
                    let second_blocked = passable(Point::new(current.x, current.y + dy)).is_none();
                    if first_blocked || second_blocked {
                        continue;
                    }
                }
                if !self.ground_edge(index, next_index) {
                    continue;
                }
                if closed[next_index] {
                    continue;
                }
                if let Some(excluded) = &excluded {
                    open.reserve(next_index);
                    if excluded(next) {
                        continue;
                    }
                }
                let next_cost = cost
                    + if dx != 0 && dy != 0 {
                        diagonal
                    } else {
                        straight
                    };
                if next_cost < costs[next_index] {
                    costs[next_index] = next_cost;
                    parents[next_index] = index;
                    let continues_straight = isometric && parents[index] != usize::MAX && {
                        let previous = self.point(parents[index]);
                        (current.x - previous.x, current.y - previous.y) == (dx, dy)
                    };
                    let turn = if isometric && !continues_straight {
                        0.2
                    } else {
                        0.0
                    };
                    let score = next_cost + (estimate(next) + turn);
                    if best_effort && (next_index == best || score - next_cost < best_estimate) {
                        best = next_index;
                        best_estimate = score - next_cost;
                    }
                    open.update(next_index, score, next_cost);
                }
            }
        }
        let mut path = VecDeque::new();
        while best != start {
            path.push_front(self.point(best));
            best = parents[best];
        }
        path
    }
}

pub(crate) fn tile_ring(center: Point, distance: i32) -> impl Iterator<Item = Point> {
    let north = center.y - distance;
    let south = center.y + distance;
    let west = center.x - distance;
    let east = center.x + distance;
    (west..=east)
        .rev()
        .map(move |x| Point::new(x, south))
        .chain((north..south).rev().map(move |y| Point::new(east, y)))
        .chain((west..east).map(move |x| Point::new(x, north)))
        .chain((north + 1..south).map(move |y| Point::new(west, y)))
}

pub(crate) fn tile_ring_rank(center: Point, point: Point) -> (i32, i32) {
    let x = point.x - center.x;
    let y = point.y - center.y;
    let ring = x.abs().max(y.abs());
    let offset = if y == ring {
        ring - x
    } else if x == ring {
        3 * ring - y
    } else if y == -ring {
        5 * ring + 1 + x
    } else {
        7 * ring + y
    };
    (ring, offset)
}

pub struct MapApi<'a> {
    pub(crate) map: &'a MapState,
    pub(crate) explored: &'a [Vec<bool>; 2],
    pub(crate) occupied: &'a [Option<crate::UnitId>],
}

impl MapApi<'_> {
    pub fn get_real_map_size(&self) -> (i32, i32) {
        (self.map.spec.width, self.map.spec.height)
    }

    pub fn get_starting_locations(&self) -> &[Point] {
        &self.map.spec.starts
    }

    pub fn get_tile(&self, point: Point) -> Option<TileSpec> {
        self.map.tile(point)
    }

    pub fn get_tiles_in_rect(
        &self,
        start: Point,
        width: u32,
        height: u32,
    ) -> impl Iterator<Item = TileSpec> + '_ {
        let end_x =
            (i64::from(start.x) + i64::from(width)).clamp(0, i64::from(self.map.spec.width)) as i32;
        let end_y = (i64::from(start.y) + i64::from(height))
            .clamp(0, i64::from(self.map.spec.height)) as i32;
        (start.y.max(0)..end_y).flat_map(move |y| {
            (start.x.max(0)..end_x).filter_map(move |x| self.get_tile(Point::new(x, y)))
        })
    }

    pub fn is_passable_tile(&self, point: Point, airborne: bool) -> bool {
        if airborne {
            self.get_tile(point).is_some()
        } else {
            self.map.walkable(point)
                && self
                    .map
                    .index(point)
                    .is_some_and(|index| self.occupied[index].is_none())
        }
    }

    pub fn is_visible_tile(&self, player: crate::PlayerId, point: Point) -> bool {
        self.map
            .index(point)
            .zip(self.explored.get(player as usize))
            .is_some_and(|(index, bits)| bits[index])
    }

    pub fn explored_fraction(&self, player: crate::PlayerId) -> f64 {
        let Some(explored) = self.explored.get(player as usize) else {
            return 0.0;
        };
        let tiles = &self.map.spec.tiles;
        if tiles.is_empty() {
            return 0.0;
        }
        let visible = tiles
            .iter()
            .filter(|tile| {
                let index = (tile.point.y * self.map.spec.width + tile.point.x) as usize;
                explored[index]
            })
            .count();
        visible as f64 / tiles.len() as f64
    }

    pub fn get_tile_resource_data(&self, point: Point) -> Option<ResourceSpec> {
        self.map
            .resources
            .iter()
            .find(|resource| resource.point == point)
            .copied()
    }

    pub fn get_all_tiles_resource_data(&self) -> &[ResourceSpec] {
        &self.map.resources
    }

    pub fn get_reachability_map(&self) -> ReachabilityMap<'_> {
        ReachabilityMap { map: self.map }
    }

    pub fn find_path(&self, from: Point, to: Point) -> Vec<Point> {
        self.map
            .find_path(from, to, false, |point| {
                self.map
                    .index(point)
                    .is_some_and(|index| self.occupied[index].is_some())
            })
            .into()
    }
}

pub struct ReachabilityMap<'a> {
    map: &'a MapState,
}

impl ReachabilityMap<'_> {
    pub fn get_region_id(&self, point: Point) -> Option<u32> {
        self.map
            .index(point)
            .map(|index| self.map.regions[index])
            .filter(|id| *id != 0)
    }

    pub fn is_reachable(&self, from: Point, to: Point) -> bool {
        self.get_region_id(from)
            .is_some_and(|region| self.get_region_id(to) == Some(region))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_grid() -> MapState {
        let tiles = (0..20)
            .flat_map(|y| {
                (0..8).map(move |x| TileSpec {
                    point: Point::new(x, y),
                    passable: true,
                    infantry_passable: None,
                    terrain_occupied_subcells: None,
                    crushable_wall: None,
                    land: 0,
                    elevation: 0,
                    slope: false,
                    ramp_type: None,
                })
            })
            .collect();
        MapState::new(MapSpec {
            name: "open grid".into(),
            digest: String::new(),
            width: 8,
            height: 20,
            isometric_row_offset: None,
            starts: Vec::new(),
            tiles,
            resources: Vec::new(),
            ore_spawners: Vec::new(),
            neutral_units: Vec::new(),
        })
        .unwrap()
    }

    #[test]
    fn infantry_path_makes_a_deterministic_choice_between_equal_scores() {
        let map = open_grid();
        let path = map.find_path(Point::new(2, 17), Point::new(4, 2), true, |_| false);
        assert_eq!(path.front(), Some(&Point::new(2, 16)));
        assert_eq!(path.back(), Some(&Point::new(4, 2)));
        assert_eq!(path.len(), 15);
    }

    #[test]
    fn isometric_row_offset_changes_which_equal_cost_route_wins() {
        let map = open_grid();
        let start = Point::new(2, 2);
        let goal = Point::new(4, 3);
        assert_eq!(
            map.find_path(start, goal, true, |_| false),
            [Point::new(3, 3), goal]
        );

        let mut spec = serde_json::to_value(map.spec).unwrap();
        spec["isometricRowOffset"] = serde_json::json!(66);
        let map = MapState::new(serde_json::from_value(spec).unwrap()).unwrap();
        assert_eq!(
            map.find_path(start, goal, true, |_| false),
            [Point::new(3, 2), goal]
        );
    }

    #[test]
    fn elevation_interpolates_between_ramp_corners() {
        let mut spec = open_grid().spec;
        let point = Point::new(3, 8);
        let tile = spec
            .tiles
            .iter_mut()
            .find(|tile| tile.point == point)
            .unwrap();
        tile.elevation = 3;
        tile.slope = true;
        tile.ramp_type = Some(9);
        let map = MapState::new(spec).unwrap();
        assert_eq!(map.elevation_at(point, 3.25, 7.75), 3.8125);
        assert_eq!(map.elevation_at(point, 3.25, 8.25), 3.9375);
    }

    #[test]
    fn ground_routes_use_steps_between_cliffs() {
        let mut spec = open_grid().spec;
        for tile in &mut spec.tiles {
            if tile.point.x >= 3 {
                tile.elevation = 2;
            }
            if tile.point == Point::new(3, 8) {
                tile.elevation = 1;
            }
        }
        let map = MapState::new(spec).unwrap();
        let start = Point::new(2, 2);
        let goal = Point::new(4, 2);
        let step = Point::new(3, 8);
        let infantry_path = map.find_path(start, goal, true, |_| false);
        let drive_path = map.find_drive_path(start, goal, false, |_| false);
        assert!(infantry_path.contains(&step));
        assert_eq!(infantry_path.back(), Some(&goal));
        assert!(drive_path.contains(&step));
        assert_eq!(drive_path.back(), Some(&goal));
    }

    #[test]
    fn infantry_and_vehicles_use_separate_tile_passability() {
        let start = Point::new(2, 2);
        let infantry_goal = Point::new(3, 2);
        let vehicle_goal = Point::new(2, 3);
        let mut spec = open_grid().spec;
        for tile in &mut spec.tiles {
            if tile.point == infantry_goal {
                tile.passable = false;
                tile.infantry_passable = Some(true);
            }
            if tile.point == vehicle_goal {
                tile.infantry_passable = Some(false);
            }
        }
        let map = MapState::new(spec).unwrap();
        assert_eq!(
            map.find_path(start, infantry_goal, true, |_| false),
            [infantry_goal]
        );
        assert!(
            map.find_path(start, vehicle_goal, true, |_| false)
                .is_empty()
        );
        assert!(
            map.find_drive_path(start, infantry_goal, false, |_| false)
                .is_empty()
        );
        assert_eq!(
            map.find_drive_path(start, vehicle_goal, false, |_| false),
            [vehicle_goal]
        );
    }

    #[test]
    fn wheeled_vehicles_route_around_walls_that_tracked_vehicles_can_cross() {
        let start = Point::new(2, 2);
        let wall = Point::new(3, 2);
        let goal = Point::new(4, 2);
        let mut spec = open_grid().spec;
        spec.tiles
            .iter_mut()
            .find(|tile| tile.point == wall)
            .unwrap()
            .land = WALL;
        let map = MapState::new(spec).unwrap();

        assert_eq!(
            map.find_drive_route(start, goal, false, |_| false),
            [wall, goal]
        );
        let wheel_route = map.find_drive_route(start, goal, true, |_| false);
        assert_eq!(wheel_route.back(), Some(&goal));
        assert!(!wheel_route.contains(&wall));
    }

    #[test]
    fn crushing_a_fence_reopens_its_tile_for_infantry_and_wheeled_vehicles() {
        let start = Point::new(2, 2);
        let fence = Point::new(3, 2);
        let mut spec = open_grid().spec;
        let tile = spec
            .tiles
            .iter_mut()
            .find(|tile| tile.point == fence)
            .unwrap();
        tile.land = WALL;
        tile.infantry_passable = Some(false);
        tile.crushable_wall = Some(crate::model::CrushableWallSpec {
            land: 1,
            infantry_passable: true,
        });
        let mut map = MapState::new(spec).unwrap();

        assert!(map.find_path(start, fence, true, |_| false).is_empty());
        assert!(
            map.find_drive_path(start, fence, true, |_| false)
                .is_empty()
        );
        assert!(map.crush_wall(fence));
        assert_eq!(map.land_type(fence), Some(1));
        assert_eq!(map.find_path(start, fence, true, |_| false), [fence]);
        assert_eq!(map.find_drive_path(start, fence, true, |_| false), [fence]);
        assert!(!map.crush_wall(fence));
    }

    #[test]
    fn drive_retry_can_approach_an_unreachable_destination() {
        let map = open_grid();
        let start = Point::new(2, 2);
        let goal = Point::new(6, 2);

        let route =
            map.find_drive_route_after_wait(start, goal, false, |_| false, |tile| tile.x == 4);
        assert_eq!(route, [Point::new(3, 2)]);
        assert!(
            map.find_drive_route_after_wait(start, goal, false, |_| false, |tile| tile == goal)
                .is_empty()
        );
    }

    #[test]
    fn infantry_graph_can_cross_a_diagonal_at_a_blocked_corner() {
        let map = open_grid();
        let start = Point::new(4, 6);
        let goal = Point::new(5, 7);
        let blocked = |point| point == Point::new(4, 7);
        assert_eq!(map.find_path(start, goal, true, blocked), [goal]);
    }

    #[test]
    fn refreshing_an_infantry_tile_appends_its_edge_to_existing_neighbors() {
        let mut map = open_grid();
        let tile = Point::new(3, 6);
        let adjacent = map.index(Point::new(4, 6)).unwrap();
        map.reconnect_infantry_tiles(&[tile], |_| false);
        assert_eq!(
            map.infantry_neighbor_order[adjacent],
            [0, 2, 3, 4, 5, 6, 7, 1]
        );
    }

    #[test]
    fn refreshing_a_track_tile_keeps_the_wheel_neighbor_order() {
        let mut map = open_grid();
        let tile = Point::new(3, 6);
        let adjacent = map.index(Point::new(4, 6)).unwrap();
        let wheel_order = map.wheel_neighbor_order[adjacent];

        map.reconnect_drive_tiles(&[tile], false, |_| false);

        assert_eq!(map.drive_neighbor_order[adjacent], [0, 2, 3, 4, 5, 6, 7, 1]);
        assert_eq!(map.wheel_neighbor_order[adjacent], wheel_order);
    }
}
