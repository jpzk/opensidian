// SPDX-License-Identifier: GPL-3.0-or-later
//! The time limit of a search. Work is counted in steps (about one character
//! compared), and every now and then the clock is read too. Tests use steps
//! only, so they do not depend on how fast the machine is.

use std::time::{Duration, Instant};

/// The limit was reached before the search was finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfTime;

/// Steps between two looks at the clock.
const CLOCK_EVERY: u64 = 100_000;

#[derive(Debug, Clone)]
pub struct Budget {
    left: u64,
    until: Option<Instant>,
    since_clock: u64,
}

impl Budget {
    pub fn new(steps: u64, time: Duration) -> Budget {
        // the clock is read with the first step: a limit of 0 is one
        Budget { left: steps, until: Instant::now().checked_add(time), since_clock: CLOCK_EVERY }
    }

    pub fn steps(steps: u64) -> Budget {
        Budget { left: steps, until: None, since_clock: 0 }
    }

    pub fn spend(&mut self, n: usize) -> Result<(), OutOfTime> {
        let n = n as u64;
        self.left = self.left.checked_sub(n).ok_or(OutOfTime)?;
        self.since_clock = self.since_clock.saturating_add(n);
        if self.since_clock >= CLOCK_EVERY {
            self.since_clock = 0;
            if self.until.is_some_and(|t| Instant::now() >= t) {
                self.left = 0;
                return Err(OutOfTime);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_clock_both_end_it() {
        let mut b = Budget::steps(10);
        assert_eq!(b.spend(10), Ok(()));
        assert_eq!(b.spend(1), Err(OutOfTime));
        let mut b = Budget::new(u64::MAX, Duration::ZERO);
        assert_eq!(b.spend(1), Err(OutOfTime));
        assert_eq!(b.spend(1), Err(OutOfTime), "it stays ended");
    }
}
