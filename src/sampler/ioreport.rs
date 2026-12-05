//! IOReport: the private library behind `powermetrics`, read through a long-lived subscription.
//!
//! A subscription is built once from the channel groups the sampler needs. Each sample is one
//! `IOReportCreateSamples` call whose dictionary is read and released right away: the counters in
//! it are cumulative, so the sampler keeps only the numbers of the previous sample, never the
//! dictionary, and needs no `IOReportCreateSamplesDelta`.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use objc2_core_foundation::{
    CFArray, CFDictionary, CFMutableArray, CFMutableDictionary, CFNumber, CFRetained, CFString, CFType,
};

type Channels = CFMutableDictionary<CFString, CFType>;
type ChannelDict = CFDictionary<CFString, CFType>;

#[link(name = "IOReport", kind = "dylib")]
unsafe extern "C" {
    fn IOReportCopyChannelsInGroup(
        group: &CFString,
        subgroup: *const CFString,
        a: u64,
        b: u64,
        c: u64,
    ) -> *mut Channels;
    fn IOReportMergeChannels(into: &Channels, from: &Channels, nil: *const c_void);
    fn IOReportCreateSubscription(
        nil: *const c_void,
        channels: &Channels,
        subscribed: *mut *mut Channels,
        d: u64,
        e: *const c_void,
    ) -> *mut CFType;
    fn IOReportCreateSamples(subscription: &CFType, channels: &Channels, nil: *const c_void) -> *mut ChannelDict;
    fn IOReportChannelGetGroup(channel: &ChannelDict) -> *const CFString;
    fn IOReportChannelGetChannelName(channel: &ChannelDict) -> *const CFString;
    fn IOReportChannelGetUnitLabel(channel: &ChannelDict) -> *const CFString;
    fn IOReportChannelGetChannelID(channel: &ChannelDict) -> u64;
    fn IOReportChannelGetDriverID(channel: &ChannelDict) -> u64;
    fn IOReportChannelGetFormat(channel: &ChannelDict) -> u8;
    fn IOReportSimpleGetIntegerValue(channel: &ChannelDict, index: i32) -> i64;
    fn IOReportStateGetCount(channel: &ChannelDict) -> i32;
    fn IOReportStateGetNameForIndex(channel: &ChannelDict, index: i32) -> *const CFString;
    fn IOReportStateGetResidency(channel: &ChannelDict, index: i32) -> i64;
}

/// Key of the channel array in a channels or sample dictionary.
const CHANNELS_KEY: &str = "IOReportChannels";

/// How a channel stores its values (`IOReportFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// One integer, such as an energy counter.
    Simple,
    /// Time spent in each of a few named states, such as a core's frequency states.
    State,
    /// Anything else; the sampler skips it.
    Other,
}

/// One channel of a channels or sample dictionary, borrowed from it.
#[derive(Debug, Clone, Copy)]
pub struct Channel<'a>(&'a ChannelDict);

/// Turns a borrowed (Get rule) string pointer into a reference that lives as long as its owner.
///
/// # Safety
///
/// `string` is null or points to a CFString owned by something that outlives `'a`.
unsafe fn borrowed<'a>(string: *const CFString) -> Option<&'a CFString> {
    // SAFETY: guaranteed by the caller.
    unsafe { string.as_ref() }
}

impl<'a> Channel<'a> {
    pub fn group(self) -> Option<&'a CFString> {
        // SAFETY: the getter returns a string owned by the channel dictionary, or null.
        unsafe { borrowed(IOReportChannelGetGroup(self.0)) }
    }

    pub fn name(self) -> Option<&'a CFString> {
        // SAFETY: as in `group`.
        unsafe { borrowed(IOReportChannelGetChannelName(self.0)) }
    }

    /// Unit label such as `mJ`, `nJ` or `24Mticks`, with padding.
    pub fn unit(self) -> Option<&'a CFString> {
        // SAFETY: as in `group`.
        unsafe { borrowed(IOReportChannelGetUnitLabel(self.0)) }
    }

    /// The driver's registry ID and the channel's ID within it: together, stable for the uptime.
    pub fn id(self) -> (u64, u64) {
        // SAFETY: plain getters on a live channel dictionary.
        unsafe { (IOReportChannelGetDriverID(self.0), IOReportChannelGetChannelID(self.0)) }
    }

    pub fn format(self) -> Format {
        // SAFETY: as in `id`.
        match unsafe { IOReportChannelGetFormat(self.0) } {
            1 => Format::Simple,
            2 => Format::State,
            _ => Format::Other,
        }
    }

    /// The value of a simple channel.
    pub fn integer(self) -> i64 {
        // SAFETY: as in `id`; index 0 is the only element of a simple channel.
        unsafe { IOReportSimpleGetIntegerValue(self.0, 0) }
    }

    /// Number of states of a state channel.
    pub fn state_count(self) -> usize {
        // SAFETY: as in `id`.
        usize::try_from(unsafe { IOReportStateGetCount(self.0) }).unwrap_or(0)
    }

    pub fn state_name(self, index: usize) -> Option<&'a CFString> {
        let index = i32::try_from(index).ok()?;
        // SAFETY: as in `group`; out-of-range indices return null.
        unsafe { borrowed(IOReportStateGetNameForIndex(self.0, index)) }
    }

    /// Time spent in state `index`, in the channel's ticks.
    pub fn residency(self, index: usize) -> i64 {
        let Ok(index) = i32::try_from(index) else { return 0 };
        // SAFETY: as in `id`; out-of-range indices return 0.
        unsafe { IOReportStateGetResidency(self.0, index) }
    }
}

/// The channels of a channels or sample dictionary.
fn channels_of(dict: &ChannelDict) -> Option<CFRetained<CFArray<ChannelDict>>> {
    let array = dict
        .get(&CFString::from_static_str(CHANNELS_KEY))?
        .downcast::<CFArray>()
        .ok()?;
    // SAFETY: IOReport stores channel dictionaries keyed by strings in this array.
    Some(unsafe { CFRetained::cast_unchecked(array) })
}

/// Calls `visit` with every channel of `dict`.
fn for_each_channel(dict: &ChannelDict, mut visit: impl FnMut(Channel<'_>)) {
    let Some(array) = channels_of(dict) else { return };
    for index in 0..array.len() {
        // SAFETY: `index` is in bounds and the array holds channel dictionaries.
        visit(Channel(unsafe { array.get_unchecked(index as isize) }));
    }
}

/// A live IOReport subscription to a fixed set of channels.
#[derive(Debug)]
pub struct Subscription {
    subscription: CFRetained<CFType>,
    /// The channels IOReport actually subscribed to; samples are taken against it.
    channels: CFRetained<Channels>,
}

impl Subscription {
    /// Subscribes to the channels of `groups` (group, optional subgroup) that `keep` accepts, plus
    /// `extra` hand-built channels. None when nothing is left or IOReport refuses.
    pub fn new(
        groups: &[(&str, Option<&str>)],
        keep: impl Fn(Channel<'_>) -> bool,
        extra: &[CFRetained<ChannelDict>],
    ) -> Option<Self> {
        let mut merged: Option<CFRetained<Channels>> = None;
        for (group, subgroup) in groups {
            let group = CFString::from_str(group);
            let subgroup = subgroup.map(CFString::from_str);
            let subgroup = subgroup.as_deref().map_or(ptr::null(), ptr::from_ref);
            // SAFETY: valid strings (or null for any subgroup); the Copy rule hands us a reference.
            let Some(found) = NonNull::new(unsafe { IOReportCopyChannelsInGroup(&group, subgroup, 0, 0, 0) }) else {
                continue;
            };
            // SAFETY: as above, we own `found`.
            let found = unsafe { CFRetained::from_raw(found) };
            match &merged {
                // SAFETY: both are channel dictionaries from IOReport.
                Some(into) => unsafe { IOReportMergeChannels(into, &found, ptr::null()) },
                None => merged = Some(found),
            }
        }
        let merged = merged?;

        let selected = CFMutableArray::<ChannelDict>::empty();
        for_each_channel(&merged, |channel| {
            if keep(channel) {
                selected.append(channel.0);
            }
        });
        for channel in extra {
            selected.append(channel);
        }
        if selected.is_empty() {
            return None;
        }
        // SAFETY: an array of channel dictionaries is what IOReport stores under this key.
        let selected: &CFType = unsafe { &*ptr::from_ref(&*selected).cast() };
        merged.set(&CFString::from_static_str(CHANNELS_KEY), selected);

        let mut subscribed = ptr::null_mut();
        // SAFETY: `merged` is a channels dictionary; on success IOReport returns a subscription
        // and the dictionary of what it subscribed to, both ours by the Create rule.
        let subscription =
            unsafe { IOReportCreateSubscription(ptr::null(), &merged, &raw mut subscribed, 0, ptr::null()) };
        // SAFETY: Create rule for both; a null pointer means failure.
        let subscription = NonNull::new(subscription).map(|s| unsafe { CFRetained::from_raw(s) });
        let channels = NonNull::new(subscribed).map(|c| unsafe { CFRetained::from_raw(c) });
        Some(Self {
            subscription: subscription?,
            channels: channels?,
        })
    }

    /// Takes one sample and calls `visit` with each of its channels; the sample is released
    /// before this returns.
    pub fn sample(&self, visit: impl FnMut(Channel<'_>)) {
        // SAFETY: a live subscription and its own channels dictionary.
        let sample = unsafe { IOReportCreateSamples(&self.subscription, &self.channels, ptr::null()) };
        let Some(sample) = NonNull::new(sample) else { return };
        // SAFETY: Create rule.
        let sample = unsafe { CFRetained::from_raw(sample) };
        for_each_channel(&sample, visit);
    }
}

/// A channel dictionary for an energy counter that IOReport doesn't list: driver `driver`,
/// channel `id`, `name` in group CLPC, subgroup Energy Counters, counting in `unit` (nJ or mJ).
pub fn energy_channel(driver: u64, id: u64, name: &str, unit: &str) -> CFRetained<ChannelDict> {
    // IOReportTypes.h: a simple integer in the power category with one element.
    let channel_type = 1i64 | (2 << 16) | (1 << 32);
    // IOReportTypes.h unit encoding: joules scaled by 10^-3 (124) or 10^-9 (118).
    let unit = (3i64 << 56) | ((if unit == "mJ" { 124i64 } else { 118 }) << 32);
    let id = CFNumber::new_i64(id.cast_signed());
    let channel_type = CFNumber::new_i64(channel_type);
    let name = CFString::from_str(name);
    let legend = CFArray::<CFType>::from_objects(&[id.as_ref(), channel_type.as_ref(), name.as_ref()]);
    let unit = CFNumber::new_i64(unit);
    let info = CFDictionary::<CFString, CFType>::from_slices(
        &[&*CFString::from_static_str("IOReportChannelUnit")],
        &[unit.as_ref()],
    );
    let driver = CFNumber::new_i64(driver.cast_signed());
    let driver_name = CFString::from_static_str("AppleCLPC");
    let group = CFString::from_static_str("CLPC");
    let subgroup = CFString::from_static_str("Energy Counters");
    let keys = [
        "DriverID",
        "DriverName",
        "IOReportGroupName",
        "IOReportSubGroupName",
        "IOReportChannelInfo",
        "LegendChannel",
    ]
    .map(CFString::from_static_str);
    let values: [&CFType; 6] = [
        driver.as_ref(),
        driver_name.as_ref(),
        group.as_ref(),
        subgroup.as_ref(),
        info.as_ref(),
        legend.as_ref(),
    ];
    let keys: Vec<&CFString> = keys.iter().map(|k| &**k).collect();
    let channel = CFMutableDictionary::<CFString, CFType>::with_capacity(keys.len());
    for (key, value) in keys.iter().zip(values) {
        channel.set(key, value);
    }
    // IOReport's getters cache derived fields in the dictionary, so it must be mutable.
    // SAFETY: a mutable dictionary is a dictionary.
    unsafe { CFRetained::cast_unchecked(channel) }
}
