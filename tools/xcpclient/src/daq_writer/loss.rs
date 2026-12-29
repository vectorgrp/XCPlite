//--------------------------------------------------------------------------------------------------------------------------------------------------
// Module loss — DAQ packets lost in a gap of 65536 packets or more
//
// The transport layer counter has 16 bits, it shows a gap modulo 65536. At high data rates this is a few 10 ms of data. The packets lost
// are the time of the gap (timestamps of the target) times the packet rate before it, rounded to the nearest number with the 16 bits
// counted: an estimate, its multiple of 65536 is as good as the packet rate is constant.

/// The packets between two values of the 16 bit counter
const COUNTER_RANGE: u64 = 1 << 16;
/// The packet rate is taken over this time of the target
const RATE_WINDOW_NS: u64 = 1_000_000_000;
/// At least this much of it, before the first window is complete
const RATE_WINDOW_MIN_NS: u64 = 50_000_000;

/// The packet rate of a measurement, packet counts are the received and the lost ones
#[derive(Debug, Default)]
pub(super) struct LossEstimator {
    /// Start of the current window: newest timestamp in ns and packets
    window: (u64, u64),
    /// Packets per ns of the last complete window
    rate: Option<f64>,
}

impl LossEstimator {
    pub fn new(start_ns: u64) -> LossEstimator {
        LossEstimator {
            window: (start_ns, 0),
            rate: None,
        }
    }

    /// Called regularly with the newest timestamp and the packets so far
    pub fn tick(&mut self, newest_ns: u64, packets: u64) {
        if newest_ns.saturating_sub(self.window.0) >= RATE_WINDOW_NS {
            self.rate = self.window_rate(newest_ns, packets);
            self.window = (newest_ns, packets);
        }
    }

    fn window_rate(&self, newest_ns: u64, packets: u64) -> Option<f64> {
        let ns = newest_ns.saturating_sub(self.window.0);
        (ns >= RATE_WINDOW_MIN_NS).then(|| packets.saturating_sub(self.window.1) as f64 / ns as f64)
    }

    /// The packets lost besides the `counted` ones, a multiple of 65536, in a gap between two timestamps after `packets` packets
    pub fn missed(&mut self, from_ns: u64, to_ns: u64, counted: u64, packets: u64) -> u64 {
        self.rate = self.rate.or_else(|| self.window_rate(from_ns, packets));
        let expected = self.rate.unwrap_or(0.0) * to_ns.saturating_sub(from_ns) as f64;
        let missed = ((expected - counted as f64) / COUNTER_RANGE as f64).round().max(0.0) as u64 * COUNTER_RANGE;
        // The next rate from the packets after the gap
        self.window = (to_ns.max(from_ns), packets + counted + missed);
        missed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_above_the_counter_range() {
        for period in [400, 1_000, 20_000, 1_000_000] {
            for gap in [1_000_000, 30_000_000, 500_000_000, 2_000_000_000] {
                let mut l = LossEstimator::new(0);
                for ms in (10..=3_000).step_by(10) {
                    l.tick(ms * 1_000_000, ms * 1_000_000 / period);
                }
                let (t, lost) = (3_000_000_000, gap / period);
                let missed = l.missed(t, t + gap, lost % COUNTER_RANGE, t / period);
                assert_eq!(lost % COUNTER_RANGE + missed, lost, "period {period} ns, gap {gap} ns");
            }
        }
    }

    #[test]
    fn without_a_rate_the_counter_counts() {
        assert_eq!(LossEstimator::new(0).missed(0, 1_000_000_000, 7, 0), 0);
    }
}
