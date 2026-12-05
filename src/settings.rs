//! What the user chose to see, kept in `NSUserDefaults`.

use std::time::Duration;

use objc2::runtime::AnyObject;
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

/// Who sits in the menu bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skin {
    Bird,
    Phoenix,
    /// A skin from the skins folder, by folder name.
    Custom(String),
}

impl Skin {
    /// Saved number: the built-ins keep the values older versions wrote.
    fn tag(&self) -> isize {
        match self {
            Self::Bird => 0,
            Self::Phoenix => 1,
            Self::Custom(_) => 2,
        }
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
    // Appended later: an item's bit is its position, so new ones go last to keep saved choices.
    BarGpu,
    /// `C`, `G` and `M` before the numbers.
    BarLetters,
    /// Everything on one line instead of two.
    BarOneLine,
    /// Master switch for the numbers next to the bird.
    BarNumbers,
    /// The bird reacts to heat, memory pressure, charging and night.
    Moods,
}

impl Show {
    pub const ALL: [Self; 19] = [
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
        Self::BarGpu,
        Self::BarLetters,
        Self::BarOneLine,
        Self::BarNumbers,
        Self::Moods,
    ];
    /// What the numbers next to the bird can show, in their order.
    pub const BAR: [Self; 5] = [
        Self::BarCpu,
        Self::BarGpu,
        Self::BarPower,
        Self::BarMemory,
        Self::BarTemp,
    ];
    /// How the numbers look.
    pub const BAR_LOOK: [Self; 2] = [Self::BarLetters, Self::BarOneLine];
    /// Off until the user turns them on.
    const DEFAULT_OFF: [Self; 2] = [Self::BarGpu, Self::BarOneLine];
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
            Self::BarGpu | Self::Gpu => "GPU",
            Self::BarLetters => "Letters",
            Self::BarOneLine => "One Line",
            Self::BarNumbers => "Numbers",
            Self::Moods => "Bird Moods",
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
            Self::BarGpu | Self::Gpu => "cube.transparent",
            Self::BarLetters => "textformat",
            Self::BarOneLine => "text.justify",
            Self::BarNumbers => "number",
            Self::Moods => "face.smiling",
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
const SKIN_KEY: &str = "skin";
/// Folder name of the custom skin, when [`SKIN_KEY`] says custom.
const CUSTOM_SKIN_KEY: &str = "customSkin";
/// Bit set of [`Show`] items the user flipped from their default; unset means all defaults.
const FLIPPED_KEY: &str = "hidden";

#[derive(Debug, Clone)]
pub struct Settings {
    pub motion: Motion,
    pub skin: Skin,
    flipped: i64,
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
        let flipped = defaults.integerForKey(&NSString::from_str(FLIPPED_KEY)) as i64;
        // An unset key reads as 0, the bird.
        let skin = match defaults.integerForKey(&NSString::from_str(SKIN_KEY)) {
            1 => Skin::Phoenix,
            2 => defaults
                .stringForKey(&NSString::from_str(CUSTOM_SKIN_KEY))
                .map_or(Skin::Bird, |id| Skin::Custom(id.to_string())),
            _ => Skin::Bird,
        };
        Self { motion, skin, flipped }
    }

    pub fn shows(&self, what: Show) -> bool {
        let on_by_default = !Show::DEFAULT_OFF.contains(&what);
        on_by_default != (self.flipped & what.bit() != 0)
    }

    /// Whether any number next to the bird is on.
    pub fn shows_numbers(&self) -> bool {
        self.shows(Show::BarNumbers) && Show::BAR.into_iter().any(|s| self.shows(s))
    }

    pub fn flip(&mut self, what: Show) {
        self.flipped ^= what.bit();
        NSUserDefaults::standardUserDefaults()
            .setInteger_forKey(self.flipped as isize, &NSString::from_str(FLIPPED_KEY));
    }

    pub fn set_skin(&mut self, skin: Skin) {
        let defaults = NSUserDefaults::standardUserDefaults();
        defaults.setInteger_forKey(skin.tag(), &NSString::from_str(SKIN_KEY));
        if let Skin::Custom(id) = &skin {
            let id = NSString::from_str(id);
            let value: &AnyObject = &id;
            // SAFETY: an NSString is a property-list object, which is what user defaults store.
            unsafe { defaults.setObject_forKey(Some(value), &NSString::from_str(CUSTOM_SKIN_KEY)) };
        }
        self.skin = skin;
    }

    pub fn set_motion(&mut self, motion: Motion) {
        self.motion = motion;
        NSUserDefaults::standardUserDefaults().setInteger_forKey(motion as isize, &NSString::from_str(MOTION_KEY));
    }
}
