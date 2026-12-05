//! IORegistry devices read through cached entries: the battery and the storage drivers.

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};

use super::iokit::IoObject;

/// A number property of `entry`.
fn number(entry: &IoObject, key: &str) -> Option<i64> {
    entry
        .property(&CFString::from_str(key))?
        .downcast::<CFNumber>()
        .ok()?
        .as_i64()
}

/// A boolean property of `entry`.
fn boolean(entry: &IoObject, key: &str) -> Option<bool> {
    Some(
        entry
            .property(&CFString::from_str(key))?
            .downcast::<CFBoolean>()
            .ok()?
            .as_bool(),
    )
}

/// The internal battery's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryState {
    pub percent: u8,
    pub charging: bool,
    pub plugged: bool,
}

/// The internal battery, if the Mac has one.
#[derive(Debug)]
pub struct Battery(IoObject);

impl Battery {
    /// The `AppleSmartBattery` service, unless it says no battery is installed: desktops can
    /// publish it with every reading at 0.
    pub fn find() -> Option<Self> {
        let entry = IoObject::services(c"AppleSmartBattery").into_iter().next()?;
        (boolean(&entry, "BatteryInstalled") != Some(false)).then_some(Self(entry))
    }

    /// Three property reads: on Apple Silicon `CurrentCapacity` is already the percent.
    pub fn state(&self) -> Option<BatteryState> {
        Some(BatteryState {
            percent: u8::try_from(number(&self.0, "CurrentCapacity")?).ok()?,
            charging: boolean(&self.0, "IsCharging")?,
            plugged: boolean(&self.0, "ExternalConnected")?,
        })
    }
}

/// The storage drivers whose traffic counts as disk traffic.
#[derive(Debug, Default)]
pub struct Disks(Vec<IoObject>);

impl Disks {
    /// Every `IOBlockStorageDriver` except those of mounted disk images, whose traffic the disk
    /// holding the image counts too.
    pub fn find() -> Self {
        Self(
            IoObject::services(c"IOBlockStorageDriver")
                .into_iter()
                .filter(|driver| !driver.on_disk_image())
                .collect(),
        )
    }

    /// Bytes read and written since the drivers came up, or None without one that answers.
    pub fn bytes(&self) -> Option<[u64; 2]> {
        let statistics = CFString::from_static_str("Statistics");
        let read = CFString::from_static_str("Bytes (Read)");
        let written = CFString::from_static_str("Bytes (Write)");
        let mut total = None;
        for driver in &self.0 {
            let Some(stats) = driver
                .property(&statistics)
                .and_then(|s| s.downcast::<CFDictionary>().ok())
            else {
                continue;
            };
            // SAFETY: IOKit's Statistics dictionary has string keys.
            let stats: CFRetained<CFDictionary<CFString, CFType>> = unsafe { CFRetained::cast_unchecked(stats) };
            let count = |key: &CFString| {
                stats
                    .get(key)?
                    .downcast::<CFNumber>()
                    .ok()?
                    .as_i64()
                    .and_then(|n| u64::try_from(n).ok())
            };
            let (Some(r), Some(w)) = (count(&read), count(&written)) else {
                continue;
            };
            let [total_read, total_written] = total.get_or_insert([0, 0]);
            *total_read += r;
            *total_written += w;
        }
        total
    }
}
