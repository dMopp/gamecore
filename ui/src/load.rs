//! How busy each CPU is, from `/proc/stat`. Read only while the window can be seen.

use std::collections::{BTreeMap, VecDeque};

/// Time a CPU has spent since the start of the machine, in ticks: busy, and in all.
type Times = (u64, u64);

/// How many looks the past holds: two minutes, one look every two seconds.
pub const LOOKS: usize = 60;

/// Two looks at `/proc/stat` and what lies between them.
#[derive(Debug, Default)]
pub struct Meter {
    before: BTreeMap<u32, Times>,
    busy: BTreeMap<u32, f64>,
    /// What `busy` was, the oldest first, with now at the end.
    past: VecDeque<BTreeMap<u32, f64>>,
}

impl Meter {
    /// Look again: from the second look on `busy` has an answer.
    pub fn look(&mut self) {
        if let Ok(text) = std::fs::read_to_string("/proc/stat") {
            self.take(&text);
        }
    }

    fn take(&mut self, text: &str) {
        let now = times(text);
        self.busy = now
            .iter()
            .filter_map(|(cpu, (busy, all))| {
                let (busy_before, all_before) = self.before.get(cpu)?;
                let passed = all.checked_sub(*all_before).filter(|passed| *passed > 0)?;
                // the kernel's counters may step back a little
                let worked = busy.saturating_sub(*busy_before).min(passed);
                Some((*cpu, worked as f64 / passed as f64))
            })
            .collect();
        self.before = now;
        if !self.busy.is_empty() {
            if self.past.len() == LOOKS {
                self.past.pop_front();
            }
            self.past.push_back(self.busy.clone());
        }
    }

    /// The share of the time between the last two looks `cpu` was busy, 0 to 1; None before
    /// the second look and for a CPU that is offline.
    pub fn busy(&self, cpu: u32) -> Option<f64> {
        self.busy.get(&cpu).copied()
    }

    /// The same for several CPUs together.
    pub fn busy_of(&self, cpus: &[u32]) -> Option<f64> {
        mean(&self.busy, cpus)
    }

    /// The same look by look, the oldest first.
    pub fn past(&self, cpus: &[u32]) -> Vec<f64> {
        self.past
            .iter()
            .filter_map(|busy| mean(busy, cpus))
            .collect()
    }
}

fn mean(busy: &BTreeMap<u32, f64>, cpus: &[u32]) -> Option<f64> {
    let known: Vec<f64> = cpus
        .iter()
        .filter_map(|cpu| busy.get(cpu).copied())
        .collect();
    (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64)
}

/// The lines `cpu0 …` of `/proc/stat`: user, nice, system, idle, iowait, irq, softirq, steal.
/// What follows (guest) is part of user already.
fn times(text: &str) -> BTreeMap<u32, Times> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_ascii_whitespace();
            let cpu = words.next()?.strip_prefix("cpu")?.parse().ok()?;
            let ticks: Vec<u64> = words.take(8).map_while(|word| word.parse().ok()).collect();
            let idle = ticks.get(3)? + ticks.get(4).unwrap_or(&0);
            let all: u64 = ticks.iter().sum();
            Some((cpu, (all - idle, all)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_load_is_what_lies_between_two_looks() {
        let mut meter = Meter::default();
        meter.take(
            "cpu  9 9 9 9\ncpu0 100 0 0 900 0 0 0 0 0 0\ncpu1 0 0 0 1000 0 0 0 0 0 0\nintr 5",
        );
        assert_eq!(meter.busy(0), None, "one look says nothing yet");
        meter.take(
            "cpu  9 9 9 9\ncpu0 175 0 0 920 5 0 0 0 0 0\ncpu1 0 0 0 1100 0 0 0 0 0 0\nintr 5",
        );
        assert_eq!(meter.busy(0), Some(0.75));
        assert_eq!(meter.busy(1), Some(0.0));
        assert_eq!(meter.busy_of(&[0, 1]), Some(0.375));
        assert_eq!(meter.busy_of(&[7]), None, "a CPU that is not there");
        assert_eq!(meter.past(&[0, 1]), [0.375]);
        for look in 1..=LOOKS as u64 {
            meter.take(&format!("cpu0 {} 0 0 920 5", 175 + look));
        }
        assert_eq!(
            meter.past(&[0]),
            [1.0; LOOKS],
            "the oldest look is forgotten"
        );
    }

    #[test]
    fn a_cpu_that_went_offline_or_came_back_has_no_load() {
        let mut meter = Meter::default();
        meter.take("cpu0 10 0 0 10\ncpu1 10 0 0 10");
        meter.take("cpu0 20 0 0 10");
        assert_eq!((meter.busy(0), meter.busy(1)), (Some(1.0), None));
        meter.take("cpu0 20 0 0 20\ncpu1 11 0 0 11");
        assert_eq!((meter.busy(0), meter.busy(1)), (Some(0.0), None));
        // no time passed: no answer rather than a division by nothing
        meter.take("cpu0 20 0 0 20\ncpu1 11 0 0 11");
        assert_eq!(meter.busy(0), None);
    }
}
