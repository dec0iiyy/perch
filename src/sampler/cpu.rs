//! CPU and GPU load and frequency from IOReport state residencies. Pure math, no system calls.
//!
//! A core's "CPU Core Performance States" channel counts the ticks it spent in each state:
//! `[DOWN,] IDLE, V0…Vn` for a CPU core, `OFF, P1…Pn` for the GPU. The active states map in
//! order onto the chip's frequency table, so the residencies give both how busy the core was and
//! its average frequency while busy. Formulas follow macmon (MIT, Copyright (c) 2024 vladkens).

/// Most CPU tiers a chip has (E, P and S on the newest ones).
pub const MAX_TIERS: usize = 3;

/// The kind of core a "CPU Core Performance States" channel belongs to, by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreKind {
    /// `ECPU`: efficiency cores, the lowest tier.
    Efficiency,
    /// `MCPU`: the middle of three tiers, or the lower of two on M5 Pro/Max.
    Middle,
    /// `PCPU`: performance (or super) cores, the highest tier.
    Performance,
}

impl CoreKind {
    /// The kind of a channel such as `ECPU010`, `PACC0_MCPU2` or `DIE_0_PCPU1_CPU0`.
    pub fn of_channel(name: &str) -> Option<Self> {
        if name.contains("PCPU") {
            Some(Self::Performance)
        } else if name.contains("MCPU") {
            Some(Self::Middle)
        } else if name.contains("ECPU") {
            Some(Self::Efficiency)
        } else {
            None
        }
    }

    /// Index of this kind's tier among `tiers` tiers, lowest first.
    pub fn tier(self, tiers: usize) -> Option<usize> {
        match self {
            Self::Middle if tiers >= 3 => Some(1),
            Self::Efficiency | Self::Middle => (tiers > 0).then_some(0),
            Self::Performance => tiers.checked_sub(1),
        }
    }
}

/// Whether a state is a resting one rather than a frequency.
pub fn is_idle_state(name: &str) -> bool {
    matches!(name, "IDLE" | "DOWN" | "OFF")
}

/// Where a channel's frequency states start, found once at subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateLayout {
    /// Index of the first frequency state, after the idle ones.
    pub first_active: usize,
    /// Number of states in the channel.
    pub states: usize,
}

impl StateLayout {
    /// The layout of a channel with these state names, if any of them is a frequency state.
    pub fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut states = 0;
        let mut first_active = None;
        for name in names {
            if first_active.is_none() && !is_idle_state(name) {
                first_active = Some(states);
            }
            states += 1;
        }
        Some(Self {
            first_active: first_active?,
            states,
        })
    }
}

/// One core's (or the GPU's) activity over a sample.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Activity {
    /// Share of the time spent in a frequency state, 0..=1.
    pub active_ratio: f64,
    /// Average frequency while active, in MHz; 0 when never active.
    pub freq_mhz: f64,
    /// Ticks spent in states the frequency table covers: the weight of `freq_mhz`.
    pub freq_ticks: f64,
}

impl Activity {
    /// From the ticks spent in each state since the last sample (`deltas`), laid out as `layout`
    /// says, with the frequency table `freqs`. Load needs no table: whatever isn't idle is
    /// active. Frequency comes from the states the table covers, in order, so a table shorter or
    /// longer than the channel still gives one.
    pub fn from_residencies(deltas: &[i64], layout: StateLayout, freqs: &[u32]) -> Self {
        let total: f64 = deltas.iter().map(|&d| d as f64).sum();
        let active: f64 = deltas.iter().skip(layout.first_active).map(|&d| d as f64).sum();
        let with_freq = deltas.iter().skip(layout.first_active).zip(freqs);
        let (freq_ticks, weighted) = with_freq.fold((0.0, 0.0), |(ticks, weighted), (&t, &mhz)| {
            (ticks + t as f64, weighted + t as f64 * f64::from(mhz))
        });
        Self {
            active_ratio: ratio(active, total),
            freq_mhz: ratio(weighted, freq_ticks),
            freq_ticks,
        }
    }
}

/// `part / whole`, or 0 for an empty whole.
fn ratio(part: f64, whole: f64) -> f64 {
    if whole > 0.0 { part / whole } else { 0.0 }
}

/// Running totals of one CPU tier's cores within a sample.
#[derive(Debug, Clone, Copy, Default)]
pub struct TierSum {
    active: f64,
    weighted_mhz: f64,
    freq_ticks: f64,
    cores_seen: usize,
}

impl TierSum {
    pub fn add(&mut self, core: Activity) {
        self.active += core.active_ratio;
        self.weighted_mhz += core.freq_mhz * core.freq_ticks;
        self.freq_ticks += core.freq_ticks;
        self.cores_seen += 1;
    }

    /// The tier's load, counting at least `cores` cores (a sleeping cluster may report fewer),
    /// and its frequency weighted by time active, so parked cores don't drag it down; the
    /// table's lowest, `min_mhz`, when no core was active.
    pub fn finish(self, cores: usize, min_mhz: u32) -> (f64, u32) {
        let cores = self.cores_seen.max(cores);
        let freq = ratio(self.weighted_mhz, self.freq_ticks).max(f64::from(min_mhz));
        (ratio(self.active, cores as f64), freq as u32)
    }

    /// Cores to count for the whole CPU's load.
    pub fn cores(self, cores: usize) -> usize {
        self.cores_seen.max(cores)
    }

    /// Sum of the cores' active ratios.
    pub fn active(self) -> f64 {
        self.active
    }
}

/// Frequencies in MHz from a `pmgr` DVFS table: little-endian (frequency, voltage) pairs of
/// `u32`. CPU tables are in Hz up to M3 and in kHz from M4, the GPU's in Hz; a frequency above
/// 50 000 000 can only be Hz, so the unit is told by size instead of by chip name.
pub fn dvfs_mhz(table: &[u8]) -> Vec<u32> {
    let (pairs, _) = table.as_chunks::<8>();
    let raw: Vec<u32> = pairs
        .iter()
        .map(|pair| u32::from_le_bytes([pair[0], pair[1], pair[2], pair[3]]))
        .collect();
    let divisor = if raw.iter().any(|&f| f > 50_000_000) {
        1_000_000
    } else {
        1_000
    };
    raw.into_iter().map(|f| f / divisor).collect()
}

/// The DVFS table keys (lowest CPU tier, the tiers above) from a `pmgr` `acc-clusters`
/// property, which M5 and later use instead of fixed keys: 8-byte records of (table number,
/// cluster rank, …), the two highest-ranked clusters being the CPU complexes.
pub fn acc_cluster_keys(data: &[u8]) -> Option<(String, String)> {
    let (records, _) = data.as_chunks::<8>();
    let mut clusters: Vec<(u8, u8)> = records.iter().map(|record| (record[1], record[0])).collect();
    clusters.sort_unstable();
    let [.., (_, low), (_, high)] = clusters[..] else {
        return None;
    };
    let key = |table: u8| format!("voltage-states{table}-sram");
    Some((key(low), key(high)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_names_give_core_kinds() {
        for (name, kind) in [
            ("ECPU010", Some(CoreKind::Efficiency)),
            ("PCPU130", Some(CoreKind::Performance)),
            ("PACC0_MCPU2", Some(CoreKind::Middle)),
            ("DIE_0_PCPU1_CPU0", Some(CoreKind::Performance)),
            ("GPUPH", None),
        ] {
            assert_eq!(CoreKind::of_channel(name), kind, "{name}");
        }
    }

    #[test]
    fn tiers_count_from_the_lowest() {
        assert_eq!(CoreKind::Efficiency.tier(2), Some(0));
        assert_eq!(CoreKind::Performance.tier(2), Some(1));
        assert_eq!(CoreKind::Middle.tier(2), Some(0));
        assert_eq!(CoreKind::Middle.tier(3), Some(1));
        assert_eq!(CoreKind::Performance.tier(3), Some(2));
        assert_eq!(CoreKind::Performance.tier(0), None);
    }

    #[test]
    fn layouts_skip_idle_states() {
        let cpu = ["DOWN", "IDLE", "V0P6", "V1P5", "V2P4"];
        assert_eq!(
            StateLayout::new(cpu),
            Some(StateLayout {
                first_active: 2,
                states: 5
            })
        );
        assert_eq!(StateLayout::new(["IDLE", "DOWN"]), None);
    }

    #[test]
    fn residencies_give_load_and_frequency() {
        let layout = StateLayout {
            first_active: 2,
            states: 5,
        };
        // 50 ticks down, 50 idle, 100 active: 50 at 1000 MHz and 50 at 3000 MHz.
        let core = Activity::from_residencies(&[50, 50, 50, 0, 50], layout, &[1000, 2000, 3000]);
        assert!((core.active_ratio - 0.5).abs() < 1e-9);
        assert!((core.freq_mhz - 2000.0).abs() < 1e-9);
        assert!((core.freq_ticks - 100.0).abs() < 1e-9);
        let idle = Activity::from_residencies(&[0, 100, 0, 0, 0], layout, &[1000, 2000, 3000]);
        assert_eq!(idle, Activity::default());
        assert_eq!(
            Activity::from_residencies(&[0; 5], layout, &[1, 2, 3]),
            Activity::default()
        );
    }

    #[test]
    fn load_needs_no_matching_table() {
        let layout = StateLayout {
            first_active: 1,
            states: 4,
        };
        let short = Activity::from_residencies(&[50, 10, 20, 20], layout, &[1000]);
        assert!((short.active_ratio - 0.5).abs() < 1e-9, "every non-idle state is load");
        assert!(
            (short.freq_mhz - 1000.0).abs() < 1e-9,
            "frequency from the covered states"
        );
        let none = Activity::from_residencies(&[50, 10, 20, 20], layout, &[]);
        assert!((none.active_ratio - 0.5).abs() < 1e-9);
        assert!(none.freq_mhz.abs() < 1e-9);
    }

    #[test]
    fn tiers_weight_frequency_by_time_active() {
        let busy = Activity {
            active_ratio: 0.5,
            freq_mhz: 4000.0,
            freq_ticks: 500.0,
        };
        let mut tier = TierSum::default();
        tier.add(busy);
        tier.add(Activity::default());
        assert_eq!(tier.finish(2, 1260), (0.25, 4000), "a parked core doesn't count");
        assert_eq!(tier.finish(4, 1260), (0.125, 4000), "sleeping cores count for load");
        assert_eq!(TierSum::default().finish(4, 900), (0.0, 900));
    }

    #[test]
    fn dvfs_tables_are_read_in_either_unit() {
        let table = |freqs: &[u32]| {
            freqs
                .iter()
                .flat_map(|f| [f.to_le_bytes(), 800_u32.to_le_bytes()].concat())
                .collect::<Vec<u8>>()
        };
        assert_eq!(dvfs_mhz(&table(&[600_000_000, 3_228_000_000])), [600, 3228], "Hz");
        assert_eq!(dvfs_mhz(&table(&[1_020_000, 4_512_000])), [1020, 4512], "kHz");
        assert_eq!(dvfs_mhz(&[1, 2, 3]), Vec::<u32>::new());
    }

    #[test]
    fn acc_clusters_pick_the_two_top_ranked_tables() {
        let record = |table: u8, rank: u8| [table, rank, 0, 0, 0, 0, 0, 0];
        let data = [record(9, 0), record(1, 1), record(23, 2)].concat();
        let keys = acc_cluster_keys(&data);
        assert_eq!(
            keys,
            Some(("voltage-states1-sram".to_owned(), "voltage-states23-sram".to_owned()))
        );
        assert_eq!(acc_cluster_keys(&record(1, 1)), None);
    }
}
