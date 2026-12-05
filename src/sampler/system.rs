//! Memory, network, uptime: public sysctl and Mach calls into stack values.

use std::ffi::CStr;
use std::time::{SystemTime, UNIX_EPOCH};

/// `IFT_ETHER` from `<net/if_types.h>`: Ethernet and Wi-Fi.
const IFT_ETHER: u8 = 6;

/// Reads a fixed-size sysctl value by MIB.
fn sysctl<T: Copy>(mib: &[i32]) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let mut size = size_of::<T>();
    // SAFETY: the buffer holds a `T` and `size` says so; the kernel writes at most `size` bytes.
    let result = unsafe {
        libc::sysctl(
            mib.as_ptr().cast_mut(),
            mib.len() as u32,
            value.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    // SAFETY: on success with the full size the kernel filled the value.
    (result == 0 && size == size_of::<T>()).then(|| unsafe { value.assume_init() })
}

/// Reads a `u32` sysctl by name.
pub fn sysctl_u32(name: &CStr) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>();
    // SAFETY: a NUL-terminated name and a buffer of `size` bytes.
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut value).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0).then_some(value)
}

/// Memory use, as Activity Monitor counts it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Memory {
    pub ram_total: u64,
    pub ram_usage: u64,
    pub swap_usage: u64,
    /// 0 normal, 1 warning, 2 critical.
    pub pressure_level: Option<u8>,
    /// How much of memory's capacity is under pressure, 0..=100.
    pub pressure_percent: Option<u8>,
}

/// Used RAM in bytes from page counts: app, wired and compressed memory, what Activity Monitor
/// calls Memory Used.
fn used_bytes(stats: &libc::vm_statistics64, page_size: u64) -> u64 {
    let pages = u64::from(stats.active_count)
        + u64::from(stats.inactive_count)
        + u64::from(stats.wire_count)
        + u64::from(stats.speculative_count)
        + u64::from(stats.compressor_page_count);
    let not_app = u64::from(stats.purgeable_count) + u64::from(stats.external_page_count);
    pages.saturating_sub(not_app) * page_size
}

/// The kernel's `kern.memorystatus_vm_pressure_level` flags (1, 2, 4) as 0, 1, 2.
fn pressure_level(raw: u32) -> Option<u8> {
    match raw {
        1 => Some(0),
        2 => Some(1),
        4 => Some(2),
        _ => None,
    }
}

/// `kern.memorystatus_level` is the share of memory that's free of pressure.
fn pressure_percent(raw: u32) -> Option<u8> {
    u8::try_from(raw).ok().and_then(|free| 100u8.checked_sub(free))
}

/// This host's Mach port. Each call adds a reference to the send right, so take it once.
pub fn host_port() -> libc::mach_port_t {
    // SAFETY: no preconditions.
    #[allow(deprecated)] // libc points to the mach2 crate; this is the same call.
    unsafe {
        libc::mach_host_self()
    }
}

/// Memory statistics; `ram_total`, `page_size` and `host` (from [`host_port`]) are read once
/// and passed in.
pub fn memory(ram_total: u64, page_size: u64, host: libc::mach_port_t) -> Memory {
    let mut stats = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: a zeroed vm_statistics64 buffer of HOST_VM_INFO64_COUNT naturals.
    #[allow(deprecated)] // libc points to the mach2 crate; this is the same call.
    let result =
        unsafe { libc::host_statistics64(host, libc::HOST_VM_INFO64, stats.as_mut_ptr().cast(), &raw mut count) };
    // SAFETY: zeroed is a valid vm_statistics64, and on success the kernel filled it.
    let stats = unsafe { stats.assume_init() };
    let swap: Option<libc::xsw_usage> = sysctl(&[libc::CTL_VM, libc::VM_SWAPUSAGE]);
    Memory {
        ram_total,
        ram_usage: if result == 0 { used_bytes(&stats, page_size) } else { 0 },
        swap_usage: swap.map_or(0, |s| s.xsu_used),
        pressure_level: sysctl_u32(c"kern.memorystatus_vm_pressure_level").and_then(pressure_level),
        pressure_percent: sysctl_u32(c"kern.memorystatus_level").and_then(pressure_percent),
    }
}

/// Installed RAM in bytes.
pub fn ram_total() -> u64 {
    sysctl(&[libc::CTL_HW, libc::HW_MEMSIZE]).unwrap_or(0)
}

/// Bytes per memory page.
pub fn page_size() -> u64 {
    // SAFETY: sysconf has no preconditions.
    u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(16_384)
}

/// One network interface's counters: bytes (received, sent) since it came up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interface {
    name: [u8; libc::IFNAMSIZ],
    bytes: [u64; 2],
}

/// The Ethernet and Wi-Fi interfaces into `out`, not counting virtual machines' bridges
/// (`vmenet`, `vnic`), whose traffic also crosses a real interface. From `IFMIB_IFDATA`, which
/// matches `netstat -ib`: on macOS 27 `getifaddrs` cuts the same counters to 32 bits.
pub fn network_interfaces(out: &mut Vec<Interface>) {
    out.clear();
    let mib = [libc::CTL_NET, libc::PF_LINK, libc::NETLINK_GENERIC];
    let Some(count) = sysctl::<i32>(&[mib[0], mib[1], mib[2], libc::IFMIB_SYSTEM, libc::IFMIB_IFCOUNT]) else {
        return;
    };
    for row in 1..=count {
        let Some(data) =
            sysctl::<libc::ifmibdata>(&[mib[0], mib[1], mib[2], libc::IFMIB_IFDATA, row, libc::IFDATA_GENERAL])
        else {
            continue;
        };
        let name = data.ifmd_name.map(|c| c as u8);
        if data.ifmd_data.ifi_type != IFT_ETHER || name.starts_with(b"vmenet") || name.starts_with(b"vnic") {
            continue;
        }
        out.push(Interface {
            name,
            bytes: [data.ifmd_data.ifi_ibytes, data.ifmd_data.ifi_obytes],
        });
    }
}

/// Bytes (received, sent) between two readings, per interface: one that came or went in
/// between moves nothing, rather than its whole history, and a counter that went back counts 0.
pub fn network_delta(before: &[Interface], now: &[Interface]) -> [u64; 2] {
    let mut moved = [0, 0];
    for interface in now {
        let Some(previous) = before.iter().find(|p| p.name == interface.name) else {
            continue;
        };
        for (total, (now, then)) in moved.iter_mut().zip(interface.bytes.iter().zip(previous.bytes)) {
            *total += now.saturating_sub(then);
        }
    }
    moved
}

/// Boot time in seconds since the epoch.
pub fn boot_time() -> Option<u64> {
    let boot: libc::timeval = sysctl(&[libc::CTL_KERN, libc::KERN_BOOTTIME])?;
    u64::try_from(boot.tv_sec).ok()
}

/// Seconds since `boot`.
pub fn uptime(boot: u64) -> Option<u64> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    now.checked_sub(boot)
}

/// Bytes per second from two readings of cumulative counters `secs` apart. A counter that went
/// back (an interface or disk went away) reads 0.
pub fn rates(before: Option<[u64; 2]>, now: Option<[u64; 2]>, secs: f64) -> [Option<u64>; 2] {
    let rate = |i: usize| {
        let delta = now?[i].saturating_sub(before?[i]);
        Some(if secs > 0.0 { (delta as f64 / secs) as u64 } else { 0 })
    };
    [rate(0), rate(1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_maps_from_kernel_values() {
        assert_eq!(
            [1, 2, 4, 3, 0].map(pressure_level),
            [Some(0), Some(1), Some(2), None, None]
        );
        assert_eq!(
            [75, 0, 100, 101].map(pressure_percent),
            [Some(25), Some(100), Some(0), None]
        );
    }

    #[test]
    fn used_memory_leaves_out_caches() {
        // SAFETY: vm_statistics64 is plain integers, valid when zeroed.
        let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        stats.active_count = 100;
        stats.inactive_count = 50;
        stats.wire_count = 30;
        stats.speculative_count = 10;
        stats.compressor_page_count = 10;
        stats.purgeable_count = 20;
        stats.external_page_count = 40;
        assert_eq!(used_bytes(&stats, 16_384), 140 * 16_384);
        stats.external_page_count = 1_000;
        assert_eq!(used_bytes(&stats, 16_384), 0, "never negative");
    }

    #[test]
    fn network_counts_only_interfaces_seen_twice() {
        let interface = |name: &[u8], bytes| {
            let mut padded = [0; libc::IFNAMSIZ];
            padded[..name.len()].copy_from_slice(name);
            Interface { name: padded, bytes }
        };
        let before = [interface(b"en0", [100, 50]), interface(b"en5", [10, 10])];
        let now = [interface(b"en0", [300, 60]), interface(b"en7", [9_000, 9_000])];
        assert_eq!(network_delta(&before, &now), [200, 10], "en7 came up, en5 went away");
        assert_eq!(network_delta(&now, &before), [0, 0], "counters that went back");
    }

    #[test]
    fn rates_never_go_negative() {
        assert_eq!(rates(Some([100, 200]), Some([300, 200]), 2.0), [Some(100), Some(0)]);
        assert_eq!(
            rates(Some([500, 0]), Some([100, 0]), 1.0),
            [Some(0), Some(0)],
            "counter reset"
        );
        assert_eq!(rates(None, Some([1, 1]), 1.0), [None, None]);
    }
}
