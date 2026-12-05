//! What the user chose to see, kept in `NSUserDefaults`.

use std::time::Duration;

use objc2_foundation::{NSString, NSUserDefaults};

/// How lively the bird is. Frames are played by Core Animation (see `runner`), so this is taste,
/// not a CPU budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Smooth = 0,
    Light = 1,
    Off = 2,
}

impl Motion {
    pub const ALL: [Self; 3] = [Self::Smooth, Self::Light, Self::Off];

    pub fn title(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth",
            Self::Light => "Calm",
            Self::Off => "Still",
        }
    }

    /// Shortest frame time allowed, or None for no animation.
    pub fn min_interval(self) -> Option<Duration> {
        match self {
            Self::Smooth => Some(Duration::ZERO),
            Self::Light => Some(Duration::from_millis(200)),
            Self::Off => None,
        }
    }

    pub fn from_tag(tag: isize) -> Self {
        Self::ALL
            .into_iter()
            .find(|m| *m as isize == tag)
            .unwrap_or(Self::Smooth)
    }
}

/// Something that can be shown or hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    BarCpu,
    BarPower,
    BarMemory,
    BarTemp,
    Cpu,
    Gpu,
    Power,
    Memory,
    Temp,
    Network,
    Disk,
    Battery,
    TopCpu,
    TopMemory,
}

impl Show {
    pub const ALL: [Self; 14] = [
        Self::BarCpu,
        Self::BarPower,
        Self::BarMemory,
        Self::BarTemp,
        Self::Cpu,
        Self::Gpu,
        Self::Power,
        Self::Memory,
        Self::Temp,
        Self::Network,
        Self::Disk,
        Self::Battery,
        Self::TopCpu,
        Self::TopMemory,
    ];
    /// What the numbers next to the bird can show.
    pub const BAR: [Self; 4] = [Self::BarCpu, Self::BarPower, Self::BarMemory, Self::BarTemp];
    /// Detail rows of the dropdown, top to bottom.
    pub const DETAILS: [Self; 8] = [
        Self::Cpu,
        Self::Gpu,
        Self::Power,
        Self::Memory,
        Self::Temp,
        Self::Network,
        Self::Disk,
        Self::Battery,
    ];
    pub const LISTS: [Self; 2] = [Self::TopCpu, Self::TopMemory];

    pub fn title(self) -> &'static str {
        match self {
            Self::BarCpu | Self::Cpu => "CPU",
            Self::BarPower | Self::Power => "Power",
            Self::BarMemory | Self::Memory => "Memory",
            Self::BarTemp | Self::Temp => "Temperature",
            Self::Gpu => "GPU",
            Self::Network => "Network",
            Self::Disk => "Disk",
            Self::Battery => "Battery",
            Self::TopCpu => "Top CPU",
            Self::TopMemory => "Top Memory",
        }
    }

    /// SF Symbol shown next to the row.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::BarCpu | Self::Cpu => "cpu",
            Self::BarPower | Self::Power => "bolt.fill",
            Self::BarMemory | Self::Memory => "memorychip",
            Self::BarTemp | Self::Temp => "thermometer.medium",
            Self::Gpu => "cube.transparent",
            Self::Network => "network",
            Self::Disk => "internaldrive",
            Self::Battery => "battery.75percent",
            Self::TopCpu => "flame",
            Self::TopMemory => "square.stack.3d.up",
        }
    }

    pub fn tag(self) -> isize {
        self as isize
    }

    pub fn from_tag(tag: isize) -> Option<Self> {
        usize::try_from(tag).ok().and_then(|i| Self::ALL.get(i)).copied()
    }

    fn bit(self) -> i64 {
        1 << self as u32
    }
}

const MOTION_KEY: &str = "motion";
/// Bit set of hidden [`Show`] items; unset means everything is shown.
const HIDDEN_KEY: &str = "hidden";

#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub motion: Motion,
    hidden: i64,
}

impl Settings {
    pub fn load() -> Self {
        let defaults = NSUserDefaults::standardUserDefaults();
        let motion = NSString::from_str(MOTION_KEY);
        let motion = if defaults.objectForKey(&motion).is_some() {
            Motion::from_tag(defaults.integerForKey(&motion))
        } else {
            Motion::Smooth
        };
        let hidden = defaults.integerForKey(&NSString::from_str(HIDDEN_KEY)) as i64;
        Self { motion, hidden }
    }

    pub fn shows(&self, what: Show) -> bool {
        self.hidden & what.bit() == 0
    }

    pub fn flip(&mut self, what: Show) {
        self.hidden ^= what.bit();
        NSUserDefaults::standardUserDefaults().setInteger_forKey(self.hidden as isize, &NSString::from_str(HIDDEN_KEY));
    }

    pub fn set_motion(&mut self, motion: Motion) {
        self.motion = motion;
        NSUserDefaults::standardUserDefaults().setInteger_forKey(motion as isize, &NSString::from_str(MOTION_KEY));
    }
}
