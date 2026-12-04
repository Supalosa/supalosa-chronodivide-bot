const ARC_SAMPLES: usize = 200;
const TANGENT_SAMPLE: f64 = 0.0001;

pub(super) type Position = (f64, f64);

pub(super) struct SteeringCurve {
    start: Position,
    entry: Position,
    corner: Position,
    exit: Position,
    end: Position,
    entry_length: f64,
    exit_length: f64,
    bend_lengths: Vec<f64>,
    path_lengths: Vec<f64>,
}

impl SteeringCurve {
    pub(super) fn new(start: Position, corner: Position, end: Position) -> Self {
        // The locomotor samples curves in coordinates centered on each tile.
        let start = tile_center(start);
        let corner = tile_center(corner);
        let end = tile_center(end);
        let entry = interpolate(start, corner, 0.5);
        let exit = interpolate(corner, end, 0.5);
        let mut curve = Self {
            start,
            entry,
            corner,
            exit,
            end,
            entry_length: distance(start, entry),
            exit_length: distance(exit, end),
            bend_lengths: Vec::new(),
            path_lengths: Vec::new(),
        };
        curve.bend_lengths = sample_lengths(|t| curve.quadratic(t));
        // Three.js samples the composite path as well as the quadratic
        // segment when mapping distance to the interpolation parameter.
        curve.path_lengths = sample_lengths(|t| curve.point(t));
        curve
    }

    pub(super) fn length(&self) -> f64 {
        self.entry_length + self.bend_lengths[ARC_SAMPLES] + self.exit_length
    }

    pub(super) fn at_distance(&self, distance: f64) -> (Position, Position) {
        let t = parameter_at(&self.path_lengths, distance / self.length());
        let position = difference(self.point(t), (0.5, 0.5));
        let tangent = difference(
            self.point((t + TANGENT_SAMPLE).min(1.0)),
            self.point((t - TANGENT_SAMPLE).max(0.0)),
        );
        (position, tangent)
    }

    fn point(&self, t: f64) -> Position {
        let length = self.length();
        let distance = t * length;
        let bend_length = self.bend_lengths[ARC_SAMPLES];
        let bend_end = self.entry_length + bend_length;
        if distance <= self.entry_length {
            let u = 1.0 - (self.entry_length - distance) / self.entry_length;
            interpolate(self.start, self.entry, u)
        } else if distance <= bend_end {
            let u = 1.0 - (bend_end - distance) / bend_length;
            self.quadratic(parameter_at(&self.bend_lengths, u))
        } else {
            let u = 1.0 - (length - distance) / self.exit_length;
            interpolate(self.exit, self.end, u)
        }
    }

    fn quadratic(&self, t: f64) -> Position {
        let a = (1.0 - t) * (1.0 - t);
        let b = 2.0 * t * (1.0 - t);
        let c = t * t;
        (
            a * self.entry.0 + b * self.corner.0 + c * self.exit.0,
            a * self.entry.1 + b * self.corner.1 + c * self.exit.1,
        )
    }
}

fn sample_lengths(point: impl Fn(f64) -> Position) -> Vec<f64> {
    let mut lengths = Vec::with_capacity(ARC_SAMPLES + 1);
    let mut previous = point(0.0);
    let mut length = 0.0;
    lengths.push(length);
    for sample in 1..=ARC_SAMPLES {
        let next = point(sample as f64 / ARC_SAMPLES as f64);
        length += distance(previous, next);
        lengths.push(length);
        previous = next;
    }
    lengths
}

fn parameter_at(lengths: &[f64], fraction: f64) -> f64 {
    let target = fraction.clamp(0.0, 1.0) * lengths[ARC_SAMPLES];
    let next = lengths.partition_point(|&length| length < target);
    if lengths[next] == target {
        return next as f64 / ARC_SAMPLES as f64;
    }
    let previous = lengths[next - 1];
    let t = (target - previous) / (lengths[next] - previous);
    (next as f64 - 1.0 + t) / ARC_SAMPLES as f64
}

fn tile_center(position: Position) -> Position {
    (position.0 + 0.5, position.1 + 0.5)
}

fn difference(a: Position, b: Position) -> Position {
    (a.0 - b.0, a.1 - b.1)
}

fn interpolate(a: Position, b: Position, fraction: f64) -> Position {
    if fraction == 1.0 {
        return b;
    }
    (a.0 + (b.0 - a.0) * fraction, a.1 + (b.1 - a.1) * fraction)
}

fn distance(a: Position, b: Position) -> f64 {
    let delta = difference(a, b);
    (delta.0 * delta.0 + delta.1 * delta.1).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampled_bend_stays_in_the_start_tile_at_half_a_tile_of_travel() {
        let curve = SteeringCurve::new((87.0, 47.0), (87.0, 48.0), (88.0, 49.0));
        let ((x, y), _) = curve.at_distance(0.5);

        assert_eq!(x, 87.0);
        assert_eq!(y.round(), 47.0);
        assert!((y - 47.4999994525286).abs() < 1e-10);
    }
}
