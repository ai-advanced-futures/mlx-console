//! Values that glide to their target. The screen draws new frames only while one of them moves.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// After this time, a value has made about two thirds of its way.
const PACE: f32 = 0.085;

pub type Name = (&'static str, usize);

pub struct Motion {
    pub on: bool,
    values: HashMap<Name, Value>,
    last: Instant,
}

struct Value {
    now: f32,
    to: f32,
}

impl Motion {
    pub fn new(on: bool) -> Motion {
        Motion { on, values: HashMap::new(), last: Instant::now() }
    }

    /// Moves all values. Each frame starts with this call.
    pub fn step(&mut self) {
        let time = self.last.elapsed().min(Duration::from_millis(40)).as_secs_f32();
        self.last = Instant::now();
        let share = 1.0 - (-time / PACE).exp();
        for value in self.values.values_mut() {
            value.now += (value.to - value.now) * share;
            if (value.to - value.now).abs() < (value.to.abs() * 0.002).max(0.03) {
                value.now = value.to;
            }
        }
    }

    /// The place of this value now, on its way to `to`. A new value starts at `from`.
    pub fn follow(&mut self, name: Name, from: f32, to: f32) -> f32 {
        if !self.on {
            return to;
        }
        let value = self.values.entry(name).or_insert(Value { now: from, to });
        value.to = to;
        value.now
    }

    pub fn moves(&self) -> bool {
        self.on && self.values.values().any(|value| value.now != value.to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_glides_and_then_stops() {
        let mut motion = Motion::new(true);
        assert_eq!(motion.follow(("a", 0), 0.0, 10.0), 0.0);
        let mut old = 0.0;
        for _ in 0..200 {
            motion.last = Instant::now() - Duration::from_millis(16);
            motion.step();
            let now = motion.follow(("a", 0), 0.0, 10.0);
            assert!(now >= old && now <= 10.0);
            old = now;
        }
        assert_eq!(old, 10.0);
        assert!(!motion.moves());
    }

    #[test]
    fn without_motion_a_value_is_at_its_target() {
        let mut motion = Motion::new(false);
        assert_eq!(motion.follow(("a", 0), 0.0, 10.0), 10.0);
        assert!(!motion.moves());
    }
}
