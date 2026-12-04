type Priority = (u64, u64, usize);
const UNREACHED: u64 = f64::INFINITY.to_bits();

pub(super) struct Frontier {
    heap: Vec<(usize, Priority)>,
    positions: Vec<usize>,
    score_only: bool,
}

impl Frontier {
    pub(super) fn new(tile_count: usize, score_only: bool) -> Self {
        Self {
            heap: Vec::new(),
            positions: vec![usize::MAX; tile_count],
            score_only,
        }
    }

    pub(super) fn reserve(&mut self, tile: usize) {
        if self.positions[tile] == usize::MAX {
            self.update(tile, f64::INFINITY, f64::INFINITY);
        }
    }

    pub(super) fn update(&mut self, tile: usize, score: f64, cost: f64) {
        // Scores are nonnegative, so their bit patterns sort numerically.
        let priority = if self.score_only {
            (score.to_bits(), 0, 0)
        } else {
            (score.to_bits(), cost.to_bits(), tile)
        };
        let mut index = self.positions[tile];
        if index == usize::MAX {
            index = self.heap.len();
            self.positions[tile] = index;
            self.heap.push((tile, priority));
        } else {
            self.heap[index].1 = priority;
            if self.sift_down(index) {
                return;
            }
        }
        while index > 0 {
            let parent = (index - 1) / 2;
            if self.in_order(self.heap[parent].1, self.heap[index].1) {
                break;
            }
            self.swap(parent, index);
            index = parent;
        }
    }

    pub(super) fn pop(&mut self) -> Option<usize> {
        if self.heap.is_empty() {
            return None;
        }
        let (tile, _) = self.heap.swap_remove(0);
        self.positions[tile] = usize::MAX;
        if let Some(&(root, _)) = self.heap.first() {
            self.positions[root] = 0;
            self.sift_down(0);
        }
        Some(tile)
    }

    fn sift_down(&mut self, start: usize) -> bool {
        let mut index = start;
        while 2 * index + 1 < self.heap.len() {
            let left = 2 * index + 1;
            let right = left + 1;
            let child = if right < self.heap.len() && self.heap[right].1 < self.heap[left].1 {
                right
            } else {
                left
            };
            if self.in_order(self.heap[index].1, self.heap[child].1) {
                break;
            }
            self.swap(index, child);
            index = child;
        }
        index != start
    }

    fn in_order(&self, parent: Priority, child: Priority) -> bool {
        // The reference heap subtracts scores. Two unreached nodes compare
        // as NaN, so they swap even though their stored scores are equal.
        parent <= child && !(self.score_only && parent.0 == UNREACHED && child.0 == UNREACHED)
    }

    fn swap(&mut self, first: usize, second: usize) {
        self.heap.swap(first, second);
        self.positions[self.heap[first].0] = first;
        self.positions[self.heap[second].0] = second;
    }
}
