//! perch's own hardware sampler: CPU, GPU, power, memory, temperatures, network, disk, battery.
//!
//! Everything that can be found once is found in [`Sampler::new`]: the IOReport subscription
//! and what each of its channels means, the frequency tables, the SMC keys, the battery entry.
//! A sample then reads counters into numbers and keeps only numbers, so sampling doesn't churn
//! the heap. Which sources to read and how follows macmon (MIT, Copyright (c) 2024 vladkens).

mod cpu;
mod devices;
mod iokit;
mod ioreport;
mod power;
mod smc;
mod system;

use std::ffi::CStr;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFData, CFDictionary, CFRetained, CFString, CFType};

use cpu::{Activity, CoreKind, MAX_TIERS, StateLayout, TierSum};
use devices::{Battery, Disks};
use iokit::IoObject;
use ioreport::{Channel, Format, Subscription};
use power::Part;
use smc::{MAX_FANS, Smc};
pub use system::Memory;

/// A sample this soon after the previous one reuses its rates, loads and power: the counters
/// barely moved, and dividing their granularity by a tiny interval gives spikes or zeros.
const MIN_INTERVAL: Duration = Duration::from_millis(250);
/// Samples within which hand-built CLPC energy channels must move, or the sampler falls back to
/// the Energy Model.
const CLPC_CHECK_SAMPLES: u8 = 3;

/// How much a sample reads: the menu bar needs a few numbers, the open menu all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Bar,
    Menu,
}

/// One CPU tier: efficiency, performance or super cores.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuTier {
    pub label: &'static str,
    pub active_ratio: f32,
    pub freq_mhz: u32,
}

/// Temperatures in °C.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Temp {
    pub cpu_temp_avg: Option<f32>,
    pub gpu_temp_avg: Option<f32>,
}

/// One sample. Plain values only: making one allocates nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metrics {
    pub cpu_active_ratio: f32,
    tiers: [CpuTier; MAX_TIERS],
    tier_count: usize,
    pub gpu_active_ratio: f32,
    pub gpu_freq_mhz: u32,
    pub cpu_power: f32,
    pub gpu_power: f32,
    pub ane_power: f32,
    /// The whole package, at least the sum of its parts.
    pub chip_power: f32,
    /// The whole system from the SMC, at least `chip_power`; 0 without a reading.
    pub sys_power: f32,
    pub memory: Memory,
    pub temp: Temp,
    fans: [u32; MAX_FANS],
    fan_count: usize,
    /// Bytes per second; None until two readings exist.
    pub net_in: Option<u64>,
    pub net_out: Option<u64>,
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    pub battery_percent: Option<u8>,
    pub battery_charging: Option<bool>,
    pub battery_plugged: Option<bool>,
    /// Seconds since boot.
    pub uptime: Option<u64>,
}

impl Metrics {
    /// CPU tiers, lowest first.
    pub fn cpu_tiers(&self) -> &[CpuTier] {
        &self.tiers[..self.tier_count]
    }

    /// Fan speeds in rpm; empty on a fanless Mac, and in [`Scope::Bar`] samples.
    pub fn fans(&self) -> &[u32] {
        &self.fans[..self.fan_count]
    }
}

/// A CPU tier as the chip describes it.
#[derive(Debug)]
struct Tier {
    label: &'static str,
    cores: usize,
    freqs: Box<[u32]>,
}

/// What a subscribed channel means to the sampler.
#[derive(Debug, Clone, Copy)]
enum Role {
    Core { tier: usize, layout: StateLayout },
    Gpu { layout: StateLayout },
    Energy { part: Part, joules: f64 },
}

/// A channel the sampler reads, and where its previous counters are kept.
#[derive(Debug)]
struct Slot {
    id: (u64, u64),
    role: Role,
    /// Start of its counters in [`Sampler::counters`].
    first: usize,
}

impl Slot {
    fn len(&self) -> usize {
        match self.role {
            Role::Core { layout, .. } | Role::Gpu { layout } => layout.states,
            Role::Energy { .. } => 1,
        }
    }
}

/// Reads the hardware. Main thread or not, but one thread at a time.
#[derive(Debug)]
pub struct Sampler {
    report: Option<Subscription>,
    slots: Vec<Slot>,
    /// Every slot's counters from the previous sample.
    counters: Vec<i64>,
    /// Scratch for one channel's state deltas, as long as the longest channel.
    deltas: Vec<i64>,
    tiers: Vec<Tier>,
    /// The GPU's frequencies, without the table's leading OFF entry.
    gpu_freqs: Box<[u32]>,
    /// Where the energy counters come from, and whether they're still on trial.
    energy: Energy,
    smc: Option<Smc>,
    battery: Option<Battery>,
    /// Found when the menu opens; empty while it's closed.
    disks: Disks,
    ram_total: u64,
    page_size: u64,
    host: libc::mach_port_t,
    last: Instant,
    /// Network counters at `last`, and scratch for the next reading.
    net: Vec<system::Interface>,
    net_next: Vec<system::Interface>,
    /// Whether `net` holds a reading yet.
    net_primed: bool,
    disk: Option<(Instant, [u64; 2])>,
    /// The previous sample, for rates and loads when the next comes too soon.
    previous: Metrics,
}

/// The source of the energy counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Energy {
    /// Hand-built CLPC channels, with the samples left to see them move.
    Clpc { left: u8 },
    /// CLPC channels that have moved: trusted.
    ClpcChecked,
    /// The Energy Model group, or nothing.
    Model,
}

impl Sampler {
    /// Finds every source. Each one that's missing just reads as nothing.
    pub fn new() -> Self {
        let tiers = cpu_tiers();
        let (lowest, higher, gpu) = frequency_tables();
        let tiers: Vec<Tier> = tiers
            .into_iter()
            .enumerate()
            .map(|(i, (label, cores))| Tier {
                label,
                cores,
                freqs: if i == 0 { lowest.clone() } else { higher.clone() }.into(),
            })
            .collect();
        let gpu_freqs: Box<[u32]> = gpu.get(1..).unwrap_or_default().into();
        let battery = Battery::find();
        let mut sampler = Self {
            report: None,
            slots: Vec::new(),
            counters: Vec::new(),
            deltas: Vec::new(),
            tiers,
            gpu_freqs,
            energy: Energy::Model,
            smc: Smc::open(battery.is_some()),
            battery,
            disks: Disks::default(),
            ram_total: system::ram_total(),
            page_size: system::page_size(),
            host: system::host_port(),
            last: Instant::now(),
            net: Vec::new(),
            net_next: Vec::new(),
            net_primed: false,
            disk: None,
            previous: Metrics::default(),
        };
        sampler.subscribe(clpc_channels());
        // The baselines are taken now, so the first interval starts here.
        sampler.last = Instant::now();
        system::network_interfaces(&mut sampler.net);
        sampler.net_primed = true;
        sampler
    }

    /// Subscribes to the CPU and GPU states and the energy counters, `clpc` or else the Energy
    /// Model, and learns from a first sample what each channel is and where its counters start.
    /// CLPC channels the subscription refuses or leaves out fall back to the Energy Model.
    fn subscribe(&mut self, clpc: Vec<CFRetained<CFDictionary<CFString, CFType>>>) {
        self.report = None;
        self.slots.clear();
        self.counters.clear();
        let mut groups = vec![
            ("CPU Stats", Some("CPU Core Performance States")),
            ("GPU Stats", Some("GPU Performance States")),
        ];
        if clpc.is_empty() {
            groups.push(("Energy Model", None));
        }
        let keep = |channel: Channel<'_>| {
            let text = |s: Option<&CFString>| s.map(ToString::to_string).unwrap_or_default();
            text(channel.group()) != "Energy Model"
                || (power::energy_model_part(&text(channel.name())).is_some()
                    && power::joules_per_count(&text(channel.unit())).is_some())
        };
        let Some(report) = Subscription::new(&groups, keep, &clpc) else {
            if !clpc.is_empty() {
                self.subscribe(Vec::new());
            }
            return;
        };

        let tiers = &self.tiers;
        let (slots, counters) = (&mut self.slots, &mut self.counters);
        report.sample(|channel| {
            let Some(role) = role_of(channel, tiers) else {
                return;
            };
            let slot = Slot {
                id: channel.id(),
                role,
                first: counters.len(),
            };
            match role {
                Role::Energy { .. } => counters.push(channel.integer()),
                Role::Core { layout, .. } | Role::Gpu { layout } => {
                    counters.extend((0..layout.states).map(|i| channel.residency(i)))
                }
            }
            slots.push(slot);
        });
        self.deltas = vec![0; self.slots.iter().map(Slot::len).max().unwrap_or(0)];
        self.report = Some(report);
        if clpc.is_empty() {
            self.energy = Energy::Model;
        } else if self.slots.iter().any(|slot| matches!(slot.role, Role::Energy { .. })) {
            self.energy = Energy::Clpc {
                left: CLPC_CHECK_SAMPLES,
            };
        } else {
            self.subscribe(Vec::new());
        }
    }

    /// Takes a sample: rates and loads cover the time since the previous one.
    pub fn sample(&mut self, scope: Scope) -> Metrics {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last);
        let mut m = if elapsed < MIN_INTERVAL {
            self.previous.clone()
        } else {
            self.last = now;
            self.read_counters(elapsed.as_secs_f64())
        };
        self.read_levels(&mut m, scope, now);
        self.previous.clone_from(&m);
        m
    }

    /// Loads, frequencies, power and network rates over the `secs` since the previous sample.
    fn read_counters(&mut self, secs: f64) -> Metrics {
        let mut m = Metrics::default();
        let mut sums = [TierSum::default(); MAX_TIERS];
        let mut gpu = Activity::default();
        // Joules by part, and whether the part has a counter.
        let mut joules = [(0.0, false); 4];
        let mut energy_moved = false;
        if let Some(report) = &self.report {
            let Self {
                slots,
                counters,
                deltas,
                tiers,
                gpu_freqs,
                ..
            } = self;
            let mut position = 0;
            report.sample(|channel| {
                let id = channel.id();
                let expected = slots.get(position).filter(|slot| slot.id == id);
                position += 1;
                // Samples keep the subscription's order; search only when they don't.
                let Some(slot) = expected.or_else(|| slots.iter().find(|slot| slot.id == id)) else {
                    return;
                };
                let previous = &mut counters[slot.first..slot.first + slot.len()];
                match slot.role {
                    Role::Energy {
                        part,
                        joules: per_count,
                    } => {
                        let value = channel.integer();
                        // A counter that went back was reset: this sample has no reading of it,
                        // and the next one starts from the new value.
                        let delta = value.saturating_sub(previous[0]).max(0);
                        energy_moved |= delta > 0;
                        let entry = &mut joules[part as usize];
                        *entry = (entry.0 + delta as f64 * per_count, true);
                        previous[0] = value;
                    }
                    Role::Core { layout, .. } | Role::Gpu { layout } => {
                        let deltas = &mut deltas[..layout.states];
                        for (state, (delta, previous)) in deltas.iter_mut().zip(previous.iter_mut()).enumerate() {
                            let value = channel.residency(state);
                            *delta = value.saturating_sub(*previous).max(0);
                            *previous = value;
                        }
                        match slot.role {
                            Role::Core { tier, .. } => {
                                sums[tier].add(Activity::from_residencies(deltas, layout, &tiers[tier].freqs))
                            }
                            _ => gpu = Activity::from_residencies(deltas, layout, gpu_freqs),
                        }
                    }
                }
            });
        }

        let (mut active, mut cores) = (0.0, 0);
        for (i, (tier, sum)) in self.tiers.iter().zip(sums).take(MAX_TIERS).enumerate() {
            let (ratio, freq_mhz) = sum.finish(tier.cores, tier.freqs.first().copied().unwrap_or(0));
            m.tiers[i] = CpuTier {
                label: tier.label,
                active_ratio: ratio as f32,
                freq_mhz,
            };
            m.tier_count = i + 1;
            active += sum.active();
            cores += sum.cores(tier.cores);
        }
        m.cpu_active_ratio = if cores > 0 { (active / cores as f64) as f32 } else { 0.0 };
        m.gpu_active_ratio = gpu.active_ratio as f32;
        m.gpu_freq_mhz = gpu.freq_mhz as u32;

        let sys = self.smc.as_ref().map_or(0.0, Smc::system_power);
        // The Energy Model catches up in bursts that read above the whole system, so its
        // readings are checked against it. CLPC doesn't, and an interval's average may well
        // exceed the system's power at its quiet end.
        let check = |watts: f32| match self.energy {
            Energy::Model => power::checked(watts, sys),
            Energy::Clpc { .. } | Energy::ClpcChecked => watts,
        };
        let watts = |part: Part| check((joules[part as usize].0 / secs) as f32);
        m.cpu_power = watts(Part::Cpu);
        m.gpu_power = watts(Part::Gpu);
        m.ane_power = watts(Part::Ane);
        let parts = m.cpu_power + m.gpu_power + m.ane_power;
        let package = if joules[Part::Package as usize].1 {
            watts(Part::Package)
        } else {
            0.0
        };
        m.chip_power = package.max(parts);
        m.sys_power = if sys > 0.0 { sys.max(m.chip_power) } else { 0.0 };
        self.check_energy(energy_moved);

        system::network_interfaces(&mut self.net_next);
        if self.net_primed {
            let moved = system::network_delta(&self.net, &self.net_next);
            [m.net_in, m.net_out] = moved.map(|bytes| Some((bytes as f64 / secs) as u64));
        }
        std::mem::swap(&mut self.net, &mut self.net_next);
        self.net_primed = true;
        m
    }

    /// Hand-built CLPC channels that the subscription took but that never move are wrong for
    /// this OS release: after [`CLPC_CHECK_SAMPLES`] still samples, resubscribe with the Energy
    /// Model.
    fn check_energy(&mut self, moved: bool) {
        self.energy = match self.energy {
            Energy::Clpc { .. } if moved => Energy::ClpcChecked,
            Energy::Clpc { left } if left > 1 => Energy::Clpc { left: left - 1 },
            Energy::Clpc { .. } => {
                self.subscribe(Vec::new());
                return;
            }
            other => other,
        };
    }

    /// Readings that need no interval: memory, temperatures, fans, battery, uptime; and the
    /// disks, which keep their own clock as they're read only while the menu is open.
    fn read_levels(&mut self, m: &mut Metrics, scope: Scope, now: Instant) {
        m.memory = system::memory(self.ram_total, self.page_size, self.host);
        m.temp = Temp::default();
        m.fan_count = 0;
        if let Some(smc) = &mut self.smc {
            smc.refresh_temps(scope == Scope::Menu);
            m.temp.cpu_temp_avg = smc.cpu_temp();
            if scope == Scope::Menu {
                m.temp.gpu_temp_avg = smc.gpu_temp();
                m.fan_count = smc.fans(&mut m.fans);
            }
        }

        match scope {
            Scope::Menu => {
                if self.disk.is_none() {
                    self.disks = Disks::find();
                }
                let since = self.disk.map(|(at, bytes)| (now.duration_since(at), bytes));
                match since {
                    Some((elapsed, _)) if elapsed < MIN_INTERVAL => {}
                    Some((elapsed, before)) => {
                        let bytes = self.disks.bytes();
                        [m.disk_read, m.disk_write] = system::rates(Some(before), bytes, elapsed.as_secs_f64());
                        self.disk = bytes.map(|bytes| (now, bytes));
                    }
                    None => {
                        [m.disk_read, m.disk_write] = [None, None];
                        self.disk = self.disks.bytes().map(|bytes| (now, bytes));
                    }
                }
            }
            Scope::Bar => {
                [m.disk_read, m.disk_write] = [None, None];
                self.disk = None;
                self.disks = Disks::default();
            }
        }

        if let Some(state) = self.battery.as_ref().and_then(Battery::state) {
            m.battery_percent = Some(state.percent);
            m.battery_charging = Some(state.charging);
            m.battery_plugged = Some(state.plugged);
        }
        // Read afresh: a cached boot time drifts from the wall clock when the clock is set.
        m.uptime = system::boot_time().and_then(system::uptime);
    }
}

/// What a channel of the first sample is, if the sampler reads it.
fn role_of(channel: Channel<'_>, tiers: &[Tier]) -> Option<Role> {
    let text = |s: Option<&CFString>| s.map(ToString::to_string).unwrap_or_default();
    let group = text(channel.group());
    let name = text(channel.name());
    let names = || {
        (0..channel.state_count())
            .map(|i| text(channel.state_name(i)))
            .collect::<Vec<_>>()
    };
    match (group.as_str(), channel.format()) {
        ("CPU Stats", Format::State) => {
            let tier = CoreKind::of_channel(&name)?.tier(tiers.len())?;
            let names = names();
            let layout = StateLayout::new(names.iter().map(String::as_str))?;
            Some(Role::Core { tier, layout })
        }
        ("GPU Stats", Format::State) if name == "GPUPH" => {
            let names = names();
            Some(Role::Gpu {
                layout: StateLayout::new(names.iter().map(String::as_str))?,
            })
        }
        ("CLPC" | "Energy Model", Format::Simple) => {
            let part = match name.as_str() {
                "Package Energy" if group == "CLPC" => Part::Package,
                _ => power::energy_model_part(&name)?,
            };
            Some(Role::Energy {
                part,
                joules: power::joules_per_count(&text(channel.unit()))?,
            })
        }
        _ => None,
    }
}

/// A string sysctl by name.
fn sysctl_string(name: &CStr) -> Option<String> {
    let mut size = 0;
    // SAFETY: a null buffer asks for the size only.
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let mut buffer = vec![0u8; size];
    // SAFETY: `buffer` holds `size` bytes.
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let text = CStr::from_bytes_until_nul(&buffer).ok()?;
    Some(text.to_string_lossy().into_owned())
}

/// The CPU tiers (label, logical cores), lowest first, from `hw.perflevelN`: level 0 is the
/// fastest.
fn cpu_tiers() -> Vec<(&'static str, usize)> {
    let count = system::sysctl_u32(c"hw.nperflevels").unwrap_or(0) as usize;
    let mut tiers: Vec<(&'static str, usize)> = (0..count.min(MAX_TIERS))
        .map(|level| {
            let key =
                |field: &str| std::ffi::CString::new(format!("hw.perflevel{level}.{field}")).expect("no NUL inside");
            let cores = system::sysctl_u32(&key("logicalcpu")).unwrap_or(0) as usize;
            let label = match sysctl_string(&key("name")).and_then(|name| name.chars().next()) {
                Some('E') => "E",
                Some('P') => "P",
                Some('S') => "S",
                Some('M') => "M",
                _ => "?",
            };
            (label, cores)
        })
        .collect();
    tiers.reverse();
    tiers
}

/// Frequency tables in MHz from the `pmgr` node: (lowest CPU tier, higher tiers, GPU).
fn frequency_tables() -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    let (mut lowest, mut higher, mut gpu) = (Vec::new(), Vec::new(), Vec::new());
    for node in IoObject::services(c"AppleARMIODevice") {
        if !matches!(node.name().as_deref(), Some("pmgr" | "pmgr-child")) {
            continue;
        }
        let table = |key: &str| {
            let data = node.property(&CFString::from_str(key))?.downcast::<CFData>().ok()?;
            Some(cpu::dvfs_mhz(&data.to_vec())).filter(|t| !t.is_empty())
        };
        let (low_key, high_key) = match table("voltage-states1-sram") {
            Some(_) => ("voltage-states1-sram".to_owned(), "voltage-states5-sram".to_owned()),
            None => node
                .property(&CFString::from_static_str("acc-clusters"))
                .and_then(|d| d.downcast::<CFData>().ok())
                .and_then(|d| cpu::acc_cluster_keys(&d.to_vec()))
                .unwrap_or_default(),
        };
        // The first node with a table wins, so a stub node can't clobber it.
        if lowest.is_empty() {
            lowest = table(&low_key).unwrap_or_default();
        }
        if higher.is_empty() {
            higher = table(&high_key).unwrap_or_default();
        }
        if gpu.is_empty() {
            gpu = table("voltage-states9").unwrap_or_default();
        }
    }
    (lowest, higher, gpu)
}

/// Hand-built IOReport channels for the CLPC energy counters on macOS 27, or none elsewhere.
fn clpc_channels() -> Vec<CFRetained<CFDictionary<CFString, CFType>>> {
    let Some(os) = sysctl_string(c"kern.osproductversion") else {
        return Vec::new();
    };
    let bundle_key = CFString::from_static_str("CFBundleIdentifier");
    let mut channels = Vec::new();
    for clpc in IoObject::services(c"AppleCLPC") {
        let Some(driver) = clpc.registry_id() else { continue };
        let Some(bundle) = clpc.property(&bundle_key).and_then(|b| b.downcast::<CFString>().ok()) else {
            continue;
        };
        let Some(reports) = power::clpc_reports(&bundle.to_string(), &os) else {
            continue;
        };
        channels.extend(
            reports
                .into_iter()
                .map(|(id, _, name)| ioreport::energy_channel(driver, id, name, "nJ")),
        );
    }
    channels
}

// ---------------------------------------------------------------------------------------------
// Dev measurements

/// `TASK_VM_INFO` up to `phys_footprint` (rev 1 of `task_vm_info_data_t`).
#[repr(C)]
#[derive(Default)]
struct TaskVmInfo {
    virtual_size: u64,
    region_count: i32,
    page_size: i32,
    sizes: [u64; 16],
    phys_footprint: u64,
}

/// The process's physical footprint, what Activity Monitor shows as Memory.
fn footprint() -> u64 {
    const TASK_VM_INFO: u32 = 22;
    let mut info = TaskVmInfo::default();
    let mut count = (size_of::<TaskVmInfo>() / size_of::<u32>()) as u32;
    // SAFETY: `info` is a buffer of `count` naturals laid out as task_vm_info rev 1.
    unsafe { libc::task_info(iokit::task_self(), TASK_VM_INFO, (&raw mut info).cast(), &raw mut count) };
    info.phys_footprint
}

/// (live blocks, live bytes) over all malloc zones.
fn malloc_stats() -> (u32, usize) {
    let mut stats = libc::malloc_statistics_t {
        blocks_in_use: 0,
        size_in_use: 0,
        max_size_in_use: 0,
        size_allocated: 0,
    };
    // SAFETY: a null zone asks for the totals of every zone.
    unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &raw mut stats) };
    (stats.blocks_in_use, stats.size_in_use)
}

/// `perch --soak N`: takes N full samples back to back and prints the footprint and the live
/// heap before and after, to check that sampling holds no memory.
pub fn soak(ticks: u32) {
    let report = |label: &str| {
        let (blocks, bytes) = malloc_stats();
        println!(
            "{label:>12}: footprint {:>6} KB, heap {blocks} blocks / {} KB",
            footprint() / 1024,
            bytes / 1024
        );
    };
    report("start");
    let mut sampler = Sampler::new();
    report("new");
    let _ = sampler.sample(Scope::Menu);
    report("1 sample");
    let started = Instant::now();
    for _ in 0..ticks {
        std::hint::black_box(sampler.sample(Scope::Menu));
    }
    let per = started.elapsed() / ticks.max(1);
    report(&format!("{ticks} samples"));
    println!("{per:?} per sample");
}
