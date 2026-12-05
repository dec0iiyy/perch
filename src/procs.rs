//! Process sampling grouped by app, plus Quit / Force Quit for a whole group.
//!
//! Only processes of the current user are visible: `proc_pid_rusage` fails with
//! `EPERM` for root and other users, and those processes are skipped.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{self, MaybeUninit};
use std::time::Instant;

use objc2::rc::Retained;
use objc2_app_kit::NSRunningApplication;

/// One row: an app (all processes inside one outermost `.app` bundle) or, outside
/// bundles, all processes with the same name.
#[derive(Debug, Clone)]
pub struct Group {
    /// Bundle name without `.app`, or the executable name.
    pub name: String,
    /// Percent of one core, summed over the group (like Activity Monitor: 250.0 = 2.5
    /// cores). `None` on the first sample (no delta yet).
    pub cpu: Option<f64>,
    /// Summed `phys_footprint` in bytes (what Activity Monitor calls Memory).
    pub mem: u64,
    /// Every process of the group.
    pub procs: Vec<ProcId>,
    /// The app's main process (path is `<X>.app/Contents/MacOS/<exe>` of the outermost
    /// bundle), if any.
    pub leader: Option<ProcId>,
}

impl Group {
    /// The pid of the app's main process, for looking up its icon.
    pub fn leader_pid(&self) -> Option<i32> {
        self.leader.map(|p| p.pid)
    }
}

/// A process as it was sampled: a pid alone may belong to another process by the time the
/// user picks Quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcId {
    pid: i32,
    /// `ri_proc_start_abstime` of the sampled process.
    start: u64,
}

impl ProcId {
    /// The pid, if it still names the sampled process and not a later one that reused it.
    fn live_pid(self) -> Option<i32> {
        // pid 0 and negative pids address process groups in kill(2), never hand them out.
        let same = self.pid > 0 && rusage(self.pid)?.ri_proc_start_abstime == self.start;
        same.then_some(self.pid)
    }
}

/// What processes are grouped by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum GroupKey {
    /// Outermost `.app` bundle: its full path (so two copies of an app stay apart) and
    /// its display name.
    App { bundle: String, name: String },
    /// Executable name of a process outside any bundle.
    Process(String),
}

impl GroupKey {
    fn name(&self) -> &str {
        match self {
            Self::App { name, .. } | Self::Process(name) => name,
        }
    }
}

/// Cached identity of a process, so `proc_pidpath` runs once per process, not per sample.
#[derive(Debug)]
struct ProcInfo {
    /// `ri_proc_start_abstime`: tells a reused pid apart from the process cached before.
    start: u64,
    key: GroupKey,
    is_leader: bool,
}

/// CPU time of a process at the previous sample.
#[derive(Debug, Clone, Copy)]
struct CpuMark {
    start: u64,
    /// User + system time in mach absolute time units.
    ticks: u64,
}

/// One process in the current snapshot.
#[derive(Debug, Clone, Copy)]
struct ProcSample {
    pid: i32,
    start: u64,
    ticks: u64,
    mem: u64,
}

/// Process sampler: keeps the previous CPU times for deltas and a pid → group cache.
#[derive(Debug)]
pub struct Procs {
    /// Nanoseconds per mach absolute time tick (125/3 on M-series).
    ns_per_tick: f64,
    prev: HashMap<i32, CpuMark>,
    prev_at: Option<Instant>,
    cache: HashMap<i32, ProcInfo>,
    pid_buf: Vec<i32>,
}

impl Default for Procs {
    fn default() -> Self {
        Self::new()
    }
}

impl Procs {
    /// Creates a sampler with an empty history; the first [`Procs::sample`] has no CPU.
    pub fn new() -> Self {
        Self {
            ns_per_tick: ns_per_tick(),
            prev: HashMap::new(),
            prev_at: None,
            cache: HashMap::new(),
            pid_buf: Vec::new(),
        }
    }

    /// Takes a snapshot; CPU is the delta since the previous call.
    ///
    /// Groups come in no particular order; use [`top_cpu`] and [`top_mem`] to rank them.
    /// A process that started since the previous call counts towards memory but not
    /// CPU until the next call.
    pub fn sample(&mut self) -> Vec<Group> {
        let now = Instant::now();
        let mut pids = mem::take(&mut self.pid_buf);
        list_pids(&mut pids);
        let samples: Vec<ProcSample> = pids.iter().filter_map(|&pid| self.sample_one(pid)).collect();
        self.pid_buf = pids;
        let marks: HashMap<i32, CpuMark> = samples
            .iter()
            .map(|s| {
                (
                    s.pid,
                    CpuMark {
                        start: s.start,
                        ticks: s.ticks,
                    },
                )
            })
            .collect();
        self.cache.retain(|pid, _| marks.contains_key(pid));

        let elapsed_ns = self
            .prev_at
            .map(|at| now.duration_since(at).as_nanos() as f64)
            .filter(|&ns| ns > 0.0);
        let mut groups: HashMap<&GroupKey, Group> = HashMap::new();
        for s in &samples {
            let info = &self.cache[&s.pid];
            let cpu = elapsed_ns.map(|elapsed| {
                let ticks = match self.prev.get(&s.pid) {
                    Some(mark) if mark.start == s.start => s.ticks.saturating_sub(mark.ticks),
                    _ => 0,
                };
                ticks as f64 * self.ns_per_tick / elapsed * 100.0
            });
            let group = groups.entry(&info.key).or_insert_with(|| Group {
                name: info.key.name().to_owned(),
                cpu: elapsed_ns.map(|_| 0.0),
                mem: 0,
                procs: Vec::new(),
                leader: None,
            });
            if let (Some(total), Some(cpu)) = (&mut group.cpu, cpu) {
                *total += cpu;
            }
            group.mem += s.mem;
            let id = ProcId {
                pid: s.pid,
                start: s.start,
            };
            group.procs.push(id);
            if info.is_leader {
                group.leader = Some(id);
            }
        }
        let groups: Vec<Group> = groups.into_values().collect();

        self.prev = marks;
        self.prev_at = Some(now);
        groups
    }

    /// Forget the previous snapshot (called when the menu closes) so stale deltas aren't
    /// shown next time.
    pub fn reset(&mut self) {
        self.prev.clear();
        self.prev_at = None;
    }

    /// Reads one process and makes sure it is in the cache; `None` if it is gone or not
    /// ours.
    fn sample_one(&mut self, pid: i32) -> Option<ProcSample> {
        let usage = rusage(pid)?;
        let start = usage.ri_proc_start_abstime;
        let cached = self.cache.get(&pid).is_some_and(|info| info.start == start);
        if !cached {
            let info = resolve(pid, start)?;
            self.cache.insert(pid, info);
        }
        Some(ProcSample {
            pid,
            start,
            ticks: usage.ri_user_time + usage.ri_system_time,
            mem: usage.ri_phys_footprint,
        })
    }
}

/// Top `n` groups by CPU, highest first.
///
/// Groups without CPU (`None`, i.e. the first sample after [`Procs::new`] or
/// [`Procs::reset`]) are excluded, so this is empty until the second sample.
pub fn top_cpu(groups: &[Group], n: usize) -> Vec<Group> {
    let mut ranked: Vec<(f64, &Group)> = groups.iter().filter_map(|g| g.cpu.map(|cpu| (cpu, g))).collect();
    ranked.sort_by(|(a, ga), (b, gb)| b.total_cmp(a).then_with(|| gb.mem.cmp(&ga.mem)));
    ranked.into_iter().take(n).map(|(_, g)| g.clone()).collect()
}

/// Top `n` groups by memory, highest first.
pub fn top_mem(groups: &[Group], n: usize) -> Vec<Group> {
    let mut ranked: Vec<&Group> = groups.iter().collect();
    ranked.sort_by(|a, b| b.mem.cmp(&a.mem).then_with(|| a.name.cmp(&b.name)));
    ranked.into_iter().take(n).cloned().collect()
}

/// Graceful quit: asks the app to terminate if the leader is a running app, otherwise
/// sends `SIGTERM` to every process of the group.
pub fn quit(group: &Group) {
    match leader_app(group) {
        Some(app) => {
            app.terminate();
        }
        None => signal_all(&group.procs, libc::SIGTERM),
    }
}

/// Force quit: `forceTerminate` on the leader app, plus `SIGKILL` to every process of
/// the group.
pub fn force_quit(group: &Group) {
    if let Some(app) = leader_app(group) {
        app.forceTerminate();
    }
    signal_all(&group.procs, libc::SIGKILL);
}

fn leader_app(group: &Group) -> Option<Retained<NSRunningApplication>> {
    let pid = group.leader?.live_pid()?;
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
}

fn signal_all(procs: &[ProcId], signal: libc::c_int) {
    for pid in procs.iter().filter_map(|id| id.live_pid()) {
        // SAFETY: kill takes plain integers; a dead or foreign pid only yields an error.
        unsafe { libc::kill(pid, signal) };
    }
}

/// Fills `buf` with the pids of all processes.
fn list_pids(buf: &mut Vec<i32>) {
    // Room for processes spawned between the size query and the listing.
    const SLACK: usize = 64;
    // SAFETY: a null buffer with size 0 only asks for the current process count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let capacity = usize::try_from(count).unwrap_or(0) + SLACK;
    buf.clear();
    buf.resize(capacity, 0);
    let bytes = i32::try_from(capacity * mem::size_of::<i32>()).unwrap_or(i32::MAX);
    // SAFETY: `buf` holds `capacity` i32s, exactly `bytes` bytes, and the call writes at
    // most that many.
    let filled = unsafe { libc::proc_listallpids(buf.as_mut_ptr().cast::<c_void>(), bytes) };
    buf.truncate(usize::try_from(filled).unwrap_or(0).min(capacity));
}

/// `None` when the process is gone or belongs to someone else (`EPERM`).
fn rusage(pid: i32) -> Option<libc::rusage_info_v2> {
    let mut usage = MaybeUninit::<libc::rusage_info_v2>::uninit();
    // SAFETY: RUSAGE_INFO_V2 makes the kernel write one `rusage_info_v2` into `usage`.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            usage.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    // SAFETY: rc == 0 means the kernel filled the whole struct.
    (rc == 0).then(|| unsafe { usage.assume_init() })
}

/// Works out the group of a process from its executable path.
fn resolve(pid: i32, start: u64) -> Option<ProcInfo> {
    let Some(path) = pid_path(pid) else {
        return pid_name(pid).map(|name| ProcInfo {
            start,
            key: GroupKey::Process(name),
            is_leader: false,
        });
    };
    if let Some((bundle, rest)) = outermost_app(&path) {
        let name = bundle.rsplit('/').next().unwrap_or(bundle);
        let name = name.strip_suffix(".app").unwrap_or(name);
        let is_leader = rest
            .strip_prefix("/Contents/MacOS/")
            .is_some_and(|exe| !exe.is_empty() && !exe.contains('/'));
        return Some(ProcInfo {
            start,
            key: GroupKey::App {
                bundle: bundle.to_owned(),
                name: name.to_owned(),
            },
            is_leader,
        });
    }
    let exe = path.rsplit('/').next().unwrap_or(&path);
    Some(ProcInfo {
        start,
        key: GroupKey::Process(exe.to_owned()),
        is_leader: false,
    })
}

/// Splits `/A/X.app/B/Y.app/C` into `("/A/X.app", "/B/Y.app/C")`.
fn outermost_app(path: &str) -> Option<(&str, &str)> {
    let mut offset = 0;
    for component in path.split('/') {
        offset += component.len();
        if component.len() > ".app".len() && component.ends_with(".app") {
            return Some(path.split_at(offset));
        }
        offset += 1;
    }
    None
}

fn pid_path(pid: i32) -> Option<String> {
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the size passed is the length of `buf`, which the call never exceeds.
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let len = usize::try_from(len).ok().filter(|&len| len > 0)?;
    Some(String::from_utf8_lossy(&buf[..len]).into_owned())
}

fn pid_name(pid: i32) -> Option<String> {
    // proc_name returns at most 2 * MAXCOMLEN (32) bytes.
    let mut buf = [0u8; 64];
    // SAFETY: the size passed is the length of `buf`, which the call never exceeds.
    let len = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let len = usize::try_from(len).ok().filter(|&len| len > 0)?;
    Some(String::from_utf8_lossy(&buf[..len]).into_owned())
}

#[repr(C)]
#[derive(Default)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

// libc's binding is deprecated in favor of the `mach2` crate, so declare it here.
unsafe extern "C" {
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
}

/// Rusage CPU times are mach absolute time units; this converts them to nanoseconds.
fn ns_per_tick() -> f64 {
    let mut info = MachTimebaseInfo::default();
    // SAFETY: `info` matches `mach_timebase_info_data_t` and is valid for writes.
    let rc = unsafe { mach_timebase_info(&raw mut info) };
    if rc == 0 && info.denom != 0 {
        f64::from(info.numer) / f64::from(info.denom)
    } else {
        1.0
    }
}
