//! The System Management Controller: temperatures, fans and whole-system power.
//!
//! Keys are found once by scanning the SMC's key list, as four-character codes packed in a
//! `u32`, with their type and size cached, so a reading is one `IOConnectCallStructMethod`. Which
//! keys mean what follows macmon (MIT, Copyright (c) 2024 vladkens): Apple doesn't document them.

use std::ffi::c_void;

use super::iokit::IoObject;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceOpen(service: u32, owning_task: u32, kind: u32, connect: *mut u32) -> i32;
    fn IOServiceClose(connect: u32) -> i32;
    fn IOConnectCallStructMethod(
        connect: u32,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> i32;
}

/// `AppleSMC` user client selector that takes a [`KeyData`] command.
const HANDLE_COMMAND: u32 = 2;
/// [`KeyData::command`] values.
const READ_BYTES: u8 = 5;
const READ_KEY_AT_INDEX: u8 = 8;
const READ_KEY_INFO: u8 = 9;

/// A four-character code as a big-endian `u32`, the way the SMC names keys and types.
const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const FLT: u32 = fourcc(b"flt ");
const FPE2: u32 = fourcc(b"fpe2");
const UI8: u32 = fourcc(b"ui8 ");
const UI16: u32 = fourcc(b"ui16");
const UI32: u32 = fourcc(b"ui32");

/// Readings outside this range are sensors that are off or broken, in °C.
const VALID_TEMP: std::ops::RangeInclusive<f32> = 10.0..=150.0;
/// More sensors than this reading the very same value are holding a placeholder.
const PLACEHOLDER_REPEATS: usize = 4;
/// Each refresh reads this share of the temperature sensors: every one is at most this many
/// samples old.
const TEMP_SLICES: usize = 3;
/// Most fans a Mac has.
pub const MAX_FANS: usize = 4;

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct KeyInfo {
    size: u32,
    kind: u32,
    attributes: u8,
}

/// The `AppleSMC` command and reply layout (`SMCKeyData_t`).
#[repr(C)]
#[derive(Debug, Default)]
struct KeyData {
    key: u32,
    /// `SMCKeyData_vers_t`: four bytes and a `u16`, so 2-aligned.
    version: [u16; 3],
    /// `SMCKeyData_pLimitData_t`: two `u16` and three `u32`, so 4-aligned.
    power_limit: [u32; 4],
    info: KeyInfo,
    result: u8,
    status: u8,
    command: u8,
    index: u32,
    bytes: [u8; 32],
}

/// A key found at startup, with what it takes to read it.
#[derive(Debug, Clone, Copy)]
struct Key {
    key: u32,
    info: KeyInfo,
}

/// An open `AppleSMC` user client.
#[derive(Debug)]
struct Connection(u32);

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: the connection was opened by `Smc::open` and is closed only here.
        unsafe { IOServiceClose(self.0) };
    }
}

impl Connection {
    fn call(&self, input: &KeyData) -> Option<KeyData> {
        let mut output = KeyData::default();
        let mut size = size_of::<KeyData>();
        // SAFETY: both buffers are `KeyData`, the layout the AppleSMC user client expects.
        let result = unsafe {
            IOConnectCallStructMethod(
                self.0,
                HANDLE_COMMAND,
                std::ptr::from_ref(input).cast(),
                size_of::<KeyData>(),
                (&raw mut output).cast(),
                &raw mut size,
            )
        };
        (result == 0 && output.result == 0).then_some(output)
    }

    fn key_at(&self, index: u32) -> Option<u32> {
        self.call(&KeyData {
            command: READ_KEY_AT_INDEX,
            index,
            ..KeyData::default()
        })
        .map(|out| out.key)
    }

    fn key(&self, key: u32) -> Option<Key> {
        let out = self.call(&KeyData {
            key,
            command: READ_KEY_INFO,
            ..KeyData::default()
        })?;
        (out.info.size > 0 && out.info.size <= 32).then_some(Key { key, info: out.info })
    }

    fn read(&self, key: Key) -> Option<[u8; 32]> {
        self.call(&KeyData {
            key: key.key,
            info: key.info,
            command: READ_BYTES,
            ..KeyData::default()
        })
        .map(|out| out.bytes)
    }

    fn value(&self, key: Key) -> Option<f32> {
        let bytes = self.read(key)?;
        decode(key.info.kind, &bytes[..key.info.size as usize])
    }
}

/// Temperature sensors and their last readings. One read takes about 150 µs and a chip has up
/// to a hundred or more, so each refresh reads only the next share of them.
#[derive(Debug, Default)]
struct Sensors {
    keys: Vec<Key>,
    /// Last reading of each key; NaN until read.
    values: Vec<f32>,
    /// The key the next refresh starts at.
    next: usize,
}

impl Sensors {
    fn push(&mut self, key: Key) {
        self.keys.push(key);
        self.values.push(f32::NAN);
    }

    /// Reads every key when none has been read yet, else the next `1 / slices` of them.
    fn refresh(&mut self, connection: &Connection, slices: usize) {
        let len = self.keys.len();
        let unread = self.values.first().is_some_and(|v| v.is_nan());
        let count = if unread { len } else { len.div_ceil(slices.max(1)) };
        for _ in 0..count {
            let i = self.next;
            self.values[i] = connection.value(self.keys[i]).unwrap_or(f32::NAN);
            self.next = (i + 1) % len;
        }
    }

    /// Drops the readings, so the next refresh reads every key afresh.
    fn forget(&mut self) {
        self.values.fill(f32::NAN);
        self.next = 0;
    }

    fn average(&self) -> Option<f32> {
        typical_average(&self.values)
    }
}

/// Mean of the plausible readings in °C. A power-gated cluster's sensors hold a placeholder,
/// such as 40.0 on every P-core sensor of an idle M4 Pro, that would drag the mean down: a value
/// repeated bit for bit by more than [`PLACEHOLDER_REPEATS`] sensors is such a placeholder, as
/// live sensors never agree that exactly. With nothing else left, placeholders count.
fn typical_average(values: &[f32]) -> Option<f32> {
    let valid = || values.iter().copied().filter(|t| VALID_TEMP.contains(t));
    let repeats = |t: f32| valid().filter(|u| u.to_bits() == t.to_bits()).count();
    let mean = |filtered: &mut dyn Iterator<Item = f32>| {
        let (sum, count) = filtered.fold((0.0, 0u32), |(sum, count), t| (sum + t, count + 1));
        (count > 0).then(|| sum / count as f32)
    };
    mean(&mut valid().filter(|&t| repeats(t) <= PLACEHOLDER_REPEATS)).or_else(|| mean(&mut valid()))
}

/// An open connection to the SMC with the keys perch reads.
#[derive(Debug)]
pub struct Smc {
    connection: Connection,
    cpu_temps: Sensors,
    gpu_temps: Sensors,
    fans: Vec<Key>,
    /// Whole-system power: the first of these that read above 0 at startup, or all of them.
    system_power: Vec<Key>,
}

impl Smc {
    /// Opens the SMC and finds its keys, or None without one (a VM).
    pub fn open(battery: bool) -> Option<Self> {
        let endpoint = IoObject::services(c"AppleSMC")
            .into_iter()
            .find(|s| s.name().as_deref() == Some("AppleSMCKeysEndpoint"))?;
        let mut connection = 0;
        // SAFETY: a live service handle, our own task and a valid out-pointer.
        let opened = unsafe { IOServiceOpen(endpoint.raw(), super::iokit::task_self(), 0, &raw mut connection) };
        if opened != 0 {
            return None;
        }
        let mut smc = Self {
            connection: Connection(connection),
            cpu_temps: Sensors::default(),
            gpu_temps: Sensors::default(),
            fans: Vec::new(),
            system_power: Vec::new(),
        };
        smc.find_keys(battery);
        Some(smc)
    }

    fn find_keys(&mut self, battery: bool) {
        let smc = &self.connection;
        let count = smc
            .key(fourcc(b"#KEY"))
            .and_then(|k| smc.read(k))
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let temp = |code| smc.key(code).filter(|k| k.info.kind == FLT && k.info.size == 4);
        for index in 0..count {
            let Some(code) = smc.key_at(index) else { continue };
            match Sensor::of(code) {
                Some(Sensor::CpuTemp) => temp(code).into_iter().for_each(|k| self.cpu_temps.push(k)),
                Some(Sensor::GpuTemp) => temp(code).into_iter().for_each(|k| self.gpu_temps.push(k)),
                Some(Sensor::Fan) => self.fans.extend(smc.key(code)),
                None => {}
            }
        }
        self.fans.sort_by_key(|k| k.key);
        self.fans.dedup_by_key(|k| k.key);
        self.fans.truncate(MAX_FANS);
        // Laptops report the system in PSTR; desktops may leave it at 0 and fill another. The
        // keys measure different things, so one is picked now rather than per sample.
        let power: &[&[u8; 4]] = if battery {
            &[b"PSTR"]
        } else {
            &[b"PSTR", b"PDTR", b"PD0R"]
        };
        let keys: Vec<Key> = power.iter().filter_map(|code| smc.key(fourcc(code))).collect();
        self.system_power = match keys.iter().find(|&&k| smc.value(k).is_some_and(|w| w > 0.0)) {
            Some(&live) => vec![live],
            None => keys,
        };
    }

    /// Reads the next share of the temperature sensors: the CPU's always, the GPU's only for
    /// `with_gpu`, else its readings are dropped so they're read afresh when wanted again.
    pub fn refresh_temps(&mut self, with_gpu: bool) {
        self.cpu_temps.refresh(&self.connection, TEMP_SLICES);
        if with_gpu {
            self.gpu_temps.refresh(&self.connection, TEMP_SLICES);
        } else {
            self.gpu_temps.forget();
        }
    }

    /// Average of the CPU die sensors as of the last refreshes, °C.
    pub fn cpu_temp(&self) -> Option<f32> {
        self.cpu_temps.average()
    }

    /// Average of the GPU sensors as of the last refreshes, °C.
    pub fn gpu_temp(&self) -> Option<f32> {
        self.gpu_temps.average()
    }

    /// Fan speeds in rpm into `out`; returns how many were read.
    pub fn fans(&self, out: &mut [u32; MAX_FANS]) -> usize {
        let readings = self
            .fans
            .iter()
            .filter_map(|&k| self.connection.value(k))
            .filter(|rpm| (0.0..=100_000.0).contains(rpm));
        let mut count = 0;
        for (slot, rpm) in out.iter_mut().zip(readings) {
            *slot = rpm as u32;
            count += 1;
        }
        count
    }

    /// Whole-system power in watts, or 0 without a reading.
    pub fn system_power(&self) -> f32 {
        self.system_power
            .iter()
            .filter_map(|&k| self.connection.value(k))
            .find(|w| *w > 0.0)
            .unwrap_or(0.0)
    }
}

/// What a key measures, by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sensor {
    CpuTemp,
    GpuTemp,
    Fan,
}

impl Sensor {
    /// `Tp*`, `Te*` and `Ts*` (but not `Ts?P`, which doesn't follow load) are CPU dies, `Tg*` the
    /// GPU, `F?Ac` a fan's actual speed.
    fn of(key: u32) -> Option<Self> {
        match key.to_be_bytes() {
            [b'F', _, b'A', b'c'] => Some(Self::Fan),
            [b'T', b'g', _, _] => Some(Self::GpuTemp),
            [b'T', b's', _, b'P'] => None,
            [b'T', b'p' | b'e' | b's', _, _] => Some(Self::CpuTemp),
            _ => None,
        }
    }
}

/// A numeric SMC value of type `kind` from its raw bytes.
fn decode(kind: u32, data: &[u8]) -> Option<f32> {
    match (kind, data) {
        (FLT, [a, b, c, d]) => Some(f32::from_le_bytes([*a, *b, *c, *d])),
        (FPE2, [a, b, ..]) => Some(f32::from((u16::from(*a) << 6) | (u16::from(*b) >> 2))),
        (UI8, [a, ..]) => Some(f32::from(*a)),
        (UI16, [a, b, ..]) => Some(f32::from(u16::from_be_bytes([*a, *b]))),
        (UI32, [a, b, c, d, ..]) => Some(u32::from_be_bytes([*a, *b, *c, *d]) as f32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names_classify_sensors() {
        for (name, sensor) in [
            (b"Tp01", Some(Sensor::CpuTemp)),
            (b"Te05", Some(Sensor::CpuTemp)),
            (b"Ts0S", Some(Sensor::CpuTemp)),
            (b"Ts0P", None),
            (b"Tg0f", Some(Sensor::GpuTemp)),
            (b"F0Ac", Some(Sensor::Fan)),
            (b"F0Mx", None),
            (b"PSTR", None),
        ] {
            assert_eq!(Sensor::of(fourcc(name)), sensor, "{}", String::from_utf8_lossy(name));
        }
    }

    #[test]
    fn values_decode_by_type() {
        assert_eq!(decode(FLT, &42.5f32.to_le_bytes()), Some(42.5));
        assert_eq!(decode(FPE2, &[0x1f, 0x40]), Some(2000.0));
        assert_eq!(decode(UI16, &[0x07, 0xd0]), Some(2000.0));
        assert_eq!(decode(UI8, &[7]), Some(7.0));
        assert_eq!(decode(FLT, &[1, 2]), None, "wrong size");
        assert_eq!(decode(fourcc(b"ch8*"), &[1, 2, 3, 4]), None);
    }

    #[test]
    fn placeholders_drop_out_of_the_average() {
        let idle = [53.0, 59.0, 40.0, 40.0, 40.0, 40.0, 40.0, -4.0, 2.2, 0.0];
        assert_eq!(typical_average(&idle), Some(56.0), "placeholders and dead sensors");
        let hot = typical_average(&[57.8, 64.0, 66.3, 74.2]).expect("live sensors");
        assert!((hot - 65.575).abs() < 1e-3, "{hot}");
        assert_eq!(typical_average(&[40.0; 6]), Some(40.0), "nothing but placeholders");
        assert_eq!(typical_average(&[f32::NAN, 5.0]), None);
    }

    #[test]
    fn command_layout_matches_the_driver() {
        assert_eq!(size_of::<KeyData>(), 80);
    }
}
