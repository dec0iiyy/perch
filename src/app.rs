//! The app: two status items (the bird and the numbers), the dropdown menu and the timers.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use macmon::{Metrics, Sampler};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuDelegate, NSMenuItem, NSRunningApplication,
    NSStatusBar, NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_core_graphics::{CGDisplayIsAsleep, CGMainDisplayID};
use objc2_foundation::{
    NSArray, NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, NSURL,
};

use crate::bird::{BIRD_SIZE, Bird, Ink, Mood};
use crate::label::{Label, Level, Line, Seg};
use crate::procs::{self, Group, Procs};
use crate::runner::Runner;
use crate::settings::{Motion, Settings, Show, Skin};
use crate::skin::{self, Found, StagedSkin};
use crate::style::{self, Style};
use crate::{fmt, login, phoenix};

/// Fixed width of the bird item: a fixed length spares the menu bar a relayout. No skin is wider.
pub const BIRD_ITEM_WIDTH: f64 = 30.0;
/// Base timer period in seconds.
const TICK_SECS: f64 = 1.0;
/// With the menu closed, metrics refresh every this many ticks.
const CLOSED_EVERY: u64 = 2;
/// Rows in each "Top" list.
const TOP_ROWS: usize = 5;
/// Longest process name shown in a row.
const NAME_MAX: usize = 28;
/// The flap speed is changed only when the wanted frame time drifts this much (ratio).
const RETIME_SLACK: f64 = 0.15;
const ACTIVITY_MONITOR: &str = "/System/Applications/Utilities/Activity Monitor.app";

/// Which "Top" list a process row belongs to; encoded into the menu item tag.
#[derive(Debug, Clone, Copy)]
enum List {
    Cpu = 0,
    Mem = 1,
}

impl List {
    fn tag(self, row: usize) -> isize {
        self as isize * 100 + row as isize
    }

    fn from_tag(tag: isize) -> (Self, usize) {
        let list = if tag / 100 == 0 { Self::Cpu } else { Self::Mem };
        (list, (tag % 100) as usize)
    }

    fn show(self) -> Show {
        match self {
            Self::Cpu => Show::TopCpu,
            Self::Mem => Show::TopMemory,
        }
    }
}

/// Which frames the runner is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clip {
    Bird,
    /// A stage of the staged skin in use.
    Staged(usize),
    /// The frames were redrawn (ink or mood); play again whatever is due.
    Stale,
}

/// A "Top" list: its header, fixed menu slots and the groups currently shown in them.
struct Rows {
    header: Retained<NSMenuItem>,
    items: Vec<Retained<NSMenuItem>>,
    shown: Vec<Group>,
}

/// Recent samples for the sparklines.
#[derive(Default)]
struct History {
    cpu: VecDeque<f64>,
    gpu: VecDeque<f64>,
    power: VecDeque<f64>,
    memory: VecDeque<f64>,
}

pub struct State {
    sampler: Option<Sampler>,
    /// Last CPU load, 0.0..=1.0; drives the flapping speed.
    cpu: f64,
    bird: Bird,
    phoenix: StagedSkin,
    /// Loaded skins from the skins folder, by folder name.
    custom: Vec<(String, StagedSkin)>,
    /// The staged skin's stage, kept for hysteresis.
    stage: usize,
    clip: Clip,
    /// Skin and mood the still image for other displays was made from.
    fallback: Option<(Skin, Mood)>,
    bird_item: Retained<NSStatusItem>,
    stats_item: Retained<NSStatusItem>,
    label: Label,
    style: Style,
    settings: Settings,
    menu: Retained<NSMenu>,
    details: Vec<(Show, Retained<NSMenuItem>)>,
    top_cpu: Rows,
    top_mem: Rows,
    show_items: Vec<Retained<NSMenuItem>>,
    motion_items: Vec<Retained<NSMenuItem>>,
    /// Character choices; an item's tag is its index here.
    skin_items: Vec<(Skin, Retained<NSMenuItem>)>,
    login_item: Retained<NSMenuItem>,
    /// App icons by group name; a group without an app gets the generic one.
    icons: HashMap<String, Retained<NSImage>>,
    history: History,
    procs: Procs,
    menu_open: bool,
    ticks: u64,
    runner: Runner,
    /// Frame time the bird flaps at; None while perched.
    flapping: Option<Duration>,
    mood: Mood,
}

fn item(mtm: MainThreadMarker, title: &str, action: Option<Sel>) -> Retained<NSMenuItem> {
    // SAFETY: plain initializer; `action` is nil or one of the Delegate's action selectors.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::new(),
        )
    }
}

fn with_symbol(it: Retained<NSMenuItem>, symbol: &str) -> Retained<NSMenuItem> {
    it.setImage(style::symbol(symbol).as_deref());
    it
}

fn header(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(title), mtm)
}

fn submenu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    menu
}

fn on_off(on: bool) -> isize {
    if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    }
}

/// One "Top" slot: a row whose submenu quits the group it shows.
fn process_row(mtm: MainThreadMarker, list: List, row: usize) -> Retained<NSMenuItem> {
    let parent = item(mtm, "", None);
    let sub = submenu(mtm);
    for (title, action, symbol) in [
        ("Quit", sel!(quitGroup:), "xmark.circle"),
        ("Force Quit", sel!(forceQuitGroup:), "xmark.octagon"),
    ] {
        let it = with_symbol(item(mtm, title, Some(action)), symbol);
        it.setTag(list.tag(row));
        sub.addItem(&it);
    }
    parent.setSubmenu(Some(&sub));
    parent.setHidden(true);
    parent
}

impl State {
    fn new(mtm: MainThreadMarker) -> Self {
        let mut settings = Settings::load();
        let style = Style::new();
        let bar = NSStatusBar::systemStatusBar();
        // New status items appear to the left of older ones: numbers first, then the bird.
        let stats_item = bar.statusItemWithLength(NSVariableStatusItemLength);
        let bird_item = bar.statusItemWithLength(BIRD_ITEM_WIDTH);

        let menu = submenu(mtm);
        let details: Vec<_> = Show::DETAILS
            .into_iter()
            .map(|show| {
                let it = with_symbol(item(mtm, "", None), show.symbol());
                it.setAttributedTitle(Some(&style.row(show.title(), "…", None, None)));
                menu.addItem(&it);
                (show, it)
            })
            .collect();

        let rows = |list: List| {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            let header = header(mtm, list.show().title());
            menu.addItem(&header);
            let items: Vec<_> = (0..TOP_ROWS).map(|row| process_row(mtm, list, row)).collect();
            for it in &items {
                menu.addItem(it);
            }
            Rows {
                header,
                items,
                shown: Vec::new(),
            }
        };
        let top_cpu = rows(List::Cpu);
        let top_mem = rows(List::Mem);

        // Settings: everything the user can switch, one click away.
        let settings_menu = submenu(mtm);
        let mut show_items = Vec::new();
        let mut toggles = |title: Option<&str>, shows: &[Show]| {
            match title {
                Some(title) => settings_menu.addItem(&header(mtm, title)),
                None => settings_menu.addItem(&NSMenuItem::separatorItem(mtm)),
            }
            for &show in shows {
                let it = with_symbol(item(mtm, show.title(), Some(sel!(toggleShow:))), show.symbol());
                it.setTag(show.tag());
                settings_menu.addItem(&it);
                show_items.push(it);
            }
        };
        toggles(Some("Menu Bar"), &[Show::BarNumbers]);
        toggles(None, &Show::BAR);
        toggles(None, &Show::BAR_LOOK);
        toggles(Some("Details"), &Show::DETAILS);
        toggles(Some("Lists"), &Show::LISTS);
        settings_menu.addItem(&header(mtm, "Character"));
        let mut skin_items = Vec::new();
        let mut add_skin = |skin: Skin, title: &str| {
            let it = item(mtm, title, Some(sel!(setSkin:)));
            it.setTag(skin_items.len().cast_signed());
            settings_menu.addItem(&it);
            skin_items.push((skin, it));
        };
        add_skin(Skin::Bird, "Bird");
        add_skin(Skin::Phoenix, "Phoenix");
        let mut custom = Vec::new();
        let found = skin::skins_dir().map(|dir| skin::load_all(&dir)).unwrap_or_default();
        for Found { id, skin } in found {
            match skin {
                Ok(skin) => {
                    add_skin(Skin::Custom(id.clone()), skin.title());
                    custom.push((id, skin));
                }
                Err(error) => {
                    eprintln!("perch: skin {id}: {error}");
                    // The reason goes in a submenu: a launched app has nowhere else to say it.
                    let reason = submenu(mtm);
                    let line = item(mtm, &error.to_string(), None);
                    line.setEnabled(false);
                    reason.addItem(&line);
                    let it = with_symbol(
                        item(mtm, &format!("{id} (can't load)"), None),
                        "exclamationmark.triangle",
                    );
                    it.setSubmenu(Some(&reason));
                    settings_menu.addItem(&it);
                }
            }
        }
        if matches!(&settings.skin, Skin::Custom(id) if !custom.iter().any(|(loaded, _)| loaded == id)) {
            settings.skin = Skin::Bird;
        }
        settings_menu.addItem(&with_symbol(
            item(mtm, "Open Skins Folder…", Some(sel!(openSkinsFolder:))),
            "folder",
        ));
        toggles(None, &[Show::Moods]);
        settings_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let motion_items: Vec<_> = Motion::ALL
            .into_iter()
            .map(|m| {
                let it = item(mtm, m.title(), Some(sel!(setMotion:)));
                it.setTag(m as isize);
                settings_menu.addItem(&it);
                it
            })
            .collect();
        settings_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let login_item = if login::is_bundled() {
            item(mtm, "Launch at Login", Some(sel!(toggleLogin:)))
        } else {
            let it = item(mtm, "Launch at Login (needs the .app)", None);
            it.setEnabled(false);
            it
        };
        settings_menu.addItem(&login_item);

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let settings_item = with_symbol(item(mtm, "Settings", None), "gearshape");
        settings_item.setSubmenu(Some(&settings_menu));
        menu.addItem(&settings_item);
        let monitor = item(mtm, "Activity Monitor", Some(sel!(openActivityMonitor:)));
        monitor.setImage(Some(&style::row_icon(
            &NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(ACTIVITY_MONITOR)),
        )));
        menu.addItem(&monitor);
        let quit = with_symbol(item(mtm, "Quit perch", Some(sel!(quitPerch:))), "power");
        quit.setKeyEquivalent(&NSString::from_str("q"));
        menu.addItem(&quit);

        stats_item.setMenu(Some(&menu));
        bird_item.setMenu(Some(&menu));

        let sampler = Sampler::new()
            .map_err(|e| eprintln!("perch: no hardware metrics: {e}"))
            .ok();
        let mut bird = Bird::new(mtm);
        let mut phoenix = phoenix::skin(mtm);
        let button = bird_item.button(mtm).expect("a fresh status item has a button");
        let ink = ink_for(&button);
        bird.set_ink(ink);
        phoenix.set_ink(ink);
        for (_, skin) in &mut custom {
            skin.set_ink(ink);
        }
        let runner = Runner::new(button, BIRD_ITEM_WIDTH, BIRD_SIZE.0, BIRD_SIZE.1);

        let state = Self {
            sampler,
            cpu: 0.0,
            bird,
            phoenix,
            custom,
            stage: 0,
            clip: Clip::Stale,
            fallback: None,
            bird_item,
            stats_item,
            label: Label::new(),
            style,
            settings,
            menu,
            details,
            top_cpu,
            top_mem,
            show_items,
            motion_items,
            skin_items,
            login_item,
            icons: HashMap::new(),
            history: History::default(),
            procs: Procs::new(),
            menu_open: false,
            ticks: 0,
            runner,
            flapping: None,
            mood: Mood::Calm,
        };
        let (width, height) = state.skin_size();
        state.runner.set_size(width, height);
        state.apply_visibility();
        state
    }

    /// Ticks in the Settings submenu match the current choices.
    fn sync_settings(&self) {
        let numbers = self.settings.shows(Show::BarNumbers);
        for it in &self.show_items {
            let Some(show) = Show::from_tag(it.tag()) else { continue };
            it.setState(on_off(self.settings.shows(show)));
            // The bar's own switches mean nothing while the numbers are off.
            let bar_part = Show::BAR.contains(&show) || Show::BAR_LOOK.contains(&show);
            it.setEnabled(numbers || !bar_part);
        }
        for (skin, it) in &self.skin_items {
            it.setState(on_off(*skin == self.settings.skin));
        }
        for it in &self.motion_items {
            it.setState(on_off(Motion::from_tag(it.tag()) == self.settings.motion));
        }
        self.login_item.setState(on_off(login::is_enabled()));
    }

    /// Hides what the user switched off.
    fn apply_visibility(&self) {
        for (show, it) in &self.details {
            it.setHidden(!self.settings.shows(*show));
        }
        for (list, rows) in [(List::Cpu, &self.top_cpu), (List::Mem, &self.top_mem)] {
            let on = self.settings.shows(list.show());
            rows.header.setHidden(!on);
            if !on {
                rows.items.iter().for_each(|it| it.setHidden(true));
            }
        }
        self.stats_item.setVisible(self.settings.shows_numbers());
    }

    /// The staged skin in use, or None for the bird.
    fn staged(&self) -> Option<&StagedSkin> {
        match &self.settings.skin {
            Skin::Bird => None,
            Skin::Phoenix => Some(&self.phoenix),
            Skin::Custom(id) => self
                .custom
                .iter()
                .find(|(loaded, _)| loaded == id)
                .map(|(_, skin)| skin),
        }
    }

    /// Canvas of the skin in use, in points.
    fn skin_size(&self) -> (f64, f64) {
        self.staged().map_or(BIRD_SIZE, StagedSkin::size)
    }

    /// The picture shown when nothing moves.
    fn still(&self) -> &NSImage {
        self.staged().map_or_else(|| self.bird.perched(), StagedSkin::still)
    }

    fn frames(&self) -> &[Retained<NSImage>] {
        match (self.clip, self.staged()) {
            (Clip::Staged(stage), Some(skin)) => skin.frames(stage),
            _ => self.bird.flaps(),
        }
    }

    fn rows(&self, list: List) -> &Rows {
        match list {
            List::Cpu => &self.top_cpu,
            List::Mem => &self.top_mem,
        }
    }

    fn show_metrics(&mut self, mtm: MainThreadMarker, m: &Metrics) {
        self.cpu = f64::from(m.cpu_active_ratio);
        style::record(&mut self.history.cpu, self.cpu);
        style::record(&mut self.history.gpu, f64::from(m.gpu_active_ratio));
        style::record(&mut self.history.power, f64::from(power(m)));
        style::record(&mut self.history.memory, memory_ratio(m));

        let (top, bottom) = bar_lines(m, &self.settings);
        if let Some(image) = self.label.render(top, bottom)
            && let Some(button) = self.stats_item.button(mtm)
        {
            button.setImage(Some(&image));
        }
        if self.menu_open {
            for (show, it) in &self.details {
                if self.settings.shows(*show) {
                    let (value, detail) = detail(*show, m);
                    let chart = self.history.chart(*show);
                    it.setAttributedTitle(Some(&self.style.row(
                        show.title(),
                        &value,
                        chart.as_deref(),
                        detail.as_deref(),
                    )));
                }
            }
        }
    }

    fn show_processes(&mut self) {
        // Always sample, so the CPU deltas stay one tick long.
        let groups = self.procs.sample();
        // A list stays as it is while the pointer is on one of its rows (or in a row's submenu):
        // re-ranking it then would put another app under a Quit the user is about to click.
        let held = self.menu.highlightedItem();
        let is_held = |rows: &Rows| held.as_ref().is_some_and(|h| rows.items.contains(h));
        if self.settings.shows(Show::TopCpu) && !is_held(&self.top_cpu) {
            let top = procs::top_cpu(&groups, TOP_ROWS);
            let cpu = |g: &Group| g.cpu.map_or_else(|| "…".to_owned(), |cpu| format!("{cpu:.1}%"));
            self.top_cpu.fill(&self.style, &mut self.icons, top, cpu);
        }
        if self.settings.shows(Show::TopMemory) && !is_held(&self.top_mem) {
            let top = procs::top_mem(&groups, TOP_ROWS);
            self.top_mem
                .fill(&self.style, &mut self.icons, top, |g| fmt::bytes(g.mem));
        }
    }
}

impl Rows {
    /// Puts `groups` into the slots and hides the slots left over.
    fn fill(
        &mut self,
        style: &Style,
        icons: &mut HashMap<String, Retained<NSImage>>,
        groups: Vec<Group>,
        value: impl Fn(&Group) -> String,
    ) {
        for (i, it) in self.items.iter().enumerate() {
            match groups.get(i) {
                Some(g) => {
                    let name = fmt::clip(&g.name, NAME_MAX);
                    it.setAttributedTitle(Some(&style.row(&name, &value(g), None, None)));
                    it.setImage(icon_for(icons, g));
                    it.setHidden(false);
                }
                None => it.setHidden(true),
            }
        }
        self.shown = groups;
    }
}

impl History {
    /// Chart for a detail row, None for rows without one.
    fn chart(&self, show: Show) -> Option<Retained<NSImage>> {
        match show {
            Show::Cpu => style::chart(&self.cpu, 1.0, NSColor::systemBlueColor()),
            Show::Gpu => style::chart(&self.gpu, 1.0, NSColor::systemPurpleColor()),
            Show::Memory => style::chart(&self.memory, 1.0, NSColor::systemGreenColor()),
            Show::Power => {
                let peak = self.power.iter().copied().fold(1.0, f64::max);
                style::chart(&self.power, peak, NSColor::systemOrangeColor())
            }
            _ => None,
        }
    }
}

/// The group's app icon, looked up once per name.
fn icon_for<'a>(icons: &'a mut HashMap<String, Retained<NSImage>>, g: &Group) -> Option<&'a NSImage> {
    if !icons.contains_key(&g.name) {
        let icon = g
            .leader_pid()
            .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
            .and_then(|app| app.icon())
            .map(|icon| style::row_icon(&icon))
            .or_else(|| style::symbol("gearshape.2"))?;
        icons.insert(g.name.clone(), icon);
    }
    icons.get(&g.name).map(|i| &**i)
}

fn memory_ratio(m: &Metrics) -> f64 {
    let mem = &m.memory;
    if mem.ram_total > 0 {
        mem.ram_usage as f64 / mem.ram_total as f64
    } else {
        0.0
    }
}

/// The numbers next to the bird: CPU, GPU and power on top, memory and temperature below (or all
/// on one line), each only when switched on.
fn bar_lines(m: &Metrics, settings: &Settings) -> (Line, Line) {
    if !settings.shows(Show::BarNumbers) {
        return (Line::new(), Line::new());
    }
    let pct = |r: f64| r * 100.0;
    let cpu = pct(f64::from(m.cpu_active_ratio));
    let gpu = pct(f64::from(m.gpu_active_ratio));
    let mem = pct(memory_ratio(m));
    let watts = f64::from(power(m));
    let watts_text = if watts < 10.0 {
        format!("{watts:>4.1}W")
    } else {
        format!("{watts:>4.0}W")
    };
    let pressure = match m.memory.pressure_level {
        Some(0) => Level::Good,
        Some(1) => Level::Warn,
        Some(_) => Level::Crit,
        None => Level::Neutral,
    };
    let temp = match m.temp.cpu_temp_avg {
        Some(t) => Seg::new(format!("{t:>4.0}°"), Level::of(f64::from(t), 60.0, 80.0)),
        None => Seg::new("   —°", Level::Neutral),
    };

    let letters = settings.shows(Show::BarLetters);
    let item = |show: Show, letter: &str, value: Seg| {
        settings.shows(show).then(|| {
            let mut segs = Line::new();
            if letters && !letter.is_empty() {
                segs.push(Seg::new(letter, Level::Neutral));
            }
            segs.push(value);
            segs
        })
    };
    let join = |items: Vec<Option<Line>>, gap: &str| {
        items
            .into_iter()
            .flatten()
            .filter(|l| !l.is_empty())
            .reduce(|mut line, next| {
                line.push(Seg::new(gap, Level::Neutral));
                line.extend(next);
                line
            })
    };
    let top = vec![
        item(
            Show::BarCpu,
            "C",
            Seg::new(format!("{cpu:>4.0}%"), Level::of(cpu, 40.0, 70.0)),
        ),
        item(
            Show::BarGpu,
            "G",
            Seg::new(format!("{gpu:>4.0}%"), Level::of(gpu, 40.0, 70.0)),
        ),
        item(Show::BarPower, "", Seg::new(watts_text, Level::of(watts, 10.0, 20.0))),
    ];
    let bottom = vec![
        item(Show::BarMemory, "M", Seg::new(format!("{mem:>4.0}%"), pressure)),
        item(Show::BarTemp, "", temp),
    ];
    let (top, bottom) = (join(top, " "), join(bottom, " "));
    if settings.shows(Show::BarOneLine) {
        (join(vec![top, bottom], "  ").unwrap_or_default(), Line::new())
    } else {
        (top.unwrap_or_default(), bottom.unwrap_or_default())
    }
}

/// Whole-system power when macOS reports it, else the chip's.
fn power(m: &Metrics) -> f32 {
    if m.sys_power > 0.0 { m.sys_power } else { m.chip_power }
}

/// `f(value)`, or a dash when macOS doesn't report it.
fn or_dash<T>(value: Option<T>, f: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| "—".to_owned(), f)
}

/// Value and the small second line of one detail row.
fn detail(show: Show, m: &Metrics) -> (String, Option<String>) {
    let pct = |r: f32| f64::from(r) * 100.0;
    let rate = |r| or_dash(r, fmt::rate);
    let temp = |t| or_dash(t, |t| format!("{t:.0}°"));
    match show {
        Show::Cpu => {
            let tiers: Vec<String> = m
                .cpu_tiers
                .iter()
                .map(|t| format!("{} {:.0}% · {}", t.label, pct(t.active_ratio), fmt::ghz(t.freq_mhz)))
                .collect();
            (format!("{:.0}%", pct(m.cpu_active_ratio)), Some(tiers.join("    ")))
        }
        Show::Gpu => (
            format!("{:.0}%", pct(m.gpu_active_ratio)),
            Some(fmt::ghz(m.gpu_freq_mhz)),
        ),
        Show::Power => (
            fmt::watts(power(m)),
            Some(format!(
                "CPU {} · GPU {} · ANE {}",
                fmt::watts(m.cpu_power),
                fmt::watts(m.gpu_power),
                fmt::watts(m.ane_power)
            )),
        ),
        Show::Memory => {
            let mem = &m.memory;
            (
                format!("{:.0}%", memory_ratio(m) * 100.0),
                Some(format!(
                    "{} of {} · pressure {} · swap {}",
                    fmt::bytes(mem.ram_usage),
                    fmt::bytes(mem.ram_total),
                    or_dash(mem.pressure_percent, |p| format!("{p}%")),
                    fmt::bytes(mem.swap_usage)
                )),
            )
        }
        Show::Temp => {
            let mut parts = vec![format!("GPU {}", temp(m.temp.gpu_temp_avg))];
            if !m.fans.is_empty() {
                let fans: Vec<String> = m.fans.iter().map(|f| format!("{} rpm", f.rpm)).collect();
                parts.push(format!("fans {}", fans.join(", ")));
            }
            (temp(m.temp.cpu_temp_avg), Some(parts.join(" · ")))
        }
        Show::Network => (format!("↓ {}   ↑ {}", rate(m.net_in), rate(m.net_out)), None),
        Show::Disk => (format!("R {}   W {}", rate(m.disk_read), rate(m.disk_write)), None),
        Show::Battery => {
            let state = match (m.battery_charging, m.battery_plugged) {
                (Some(true), _) => "charging",
                (_, Some(true)) => "plugged in",
                (Some(_), _) => "on battery",
                _ => "no battery",
            };
            (
                or_dash(m.battery_percent, |p| format!("{p}%")),
                Some(format!("{state} · up {}", or_dash(m.uptime, fmt::uptime))),
            )
        }
        // Menu bar and list toggles have no detail row.
        _ => (String::new(), None),
    }
}

/// Ink that reads on the menu bar `button` sits on.
fn ink_for(button: &NSStatusBarButton) -> Ink {
    // SAFETY: the appearance name statics are immutable AppKit constants.
    let names = unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
    let best = button.effectiveAppearance().bestMatchFromAppearancesWithNames(&names);
    // SAFETY: as above.
    let dark = unsafe { NSAppearanceNameDarkAqua };
    if best.is_some_and(|name| &*name == dark) {
        Ink::Light
    } else {
        Ink::Dark
    }
}

/// How the bird feels, most urgent first. Heat lets go 5° below where it starts, so the bird
/// doesn't flicker between two moods around the threshold.
fn mood(m: &Metrics, settings: &Settings, current: Mood) -> Mood {
    if !settings.shows(Show::Moods) {
        return Mood::Calm;
    }
    let hot_at = if current == Mood::Hot { 80.0 } else { 85.0 };
    if m.temp.cpu_temp_avg.is_some_and(|t| t >= hot_at) {
        Mood::Hot
    } else if m.memory.pressure_level.is_some_and(|level| level >= 1) {
        Mood::Ruffled
    } else if m.battery_charging == Some(true) {
        Mood::Charging
    } else if is_night() && m.cpu_active_ratio < 0.04 {
        Mood::Sleepy
    } else {
        Mood::Calm
    }
}

/// Between 23:00 and 7:00 local time.
fn is_night() -> bool {
    // SAFETY: `time(NULL)` and `localtime_r` with valid pointers to locals.
    let hour = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&raw const now, &raw mut tm);
        tm.tm_hour
    };
    !(7..23).contains(&hour)
}

/// Frames per second for a frame time.
fn fps(frame: Duration) -> f64 {
    1.0 / frame.as_secs_f64()
}

fn display_asleep() -> bool {
    CGDisplayIsAsleep(CGMainDisplayID())
}

fn set_targets(menu: &NSMenu, target: &AnyObject) {
    for it in &menu.itemArray() {
        if it.action().is_some() {
            // SAFETY: the target is the app delegate, alive for the whole process.
            unsafe { it.setTarget(Some(target)) };
        }
        if let Some(sub) = it.submenu() {
            set_targets(&sub, target);
        }
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and Delegate doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PerchDelegate"]
    #[ivars = RefCell<State>]
    pub struct Delegate;

    impl Delegate {
        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            let due = {
                let mut st = self.ivars().borrow_mut();
                st.ticks += 1;
                st.menu_open || st.ticks.is_multiple_of(CLOSED_EVERY)
            };
            if due {
                self.refresh();
            }
        }

        #[unsafe(method(quitGroup:))]
        fn quit_group(&self, sender: &NSMenuItem) {
            if let Some(group) = self.group_for(sender) {
                procs::quit(&group);
            }
        }

        #[unsafe(method(forceQuitGroup:))]
        fn force_quit_group(&self, sender: &NSMenuItem) {
            if let Some(group) = self.group_for(sender) {
                procs::force_quit(&group);
            }
        }

        #[unsafe(method(openActivityMonitor:))]
        fn open_activity_monitor(&self, _sender: Option<&AnyObject>) {
            let url = NSURL::fileURLWithPath(&NSString::from_str(ACTIVITY_MONITOR));
            NSWorkspace::sharedWorkspace().openURL(&url);
        }

        #[unsafe(method(toggleShow:))]
        fn toggle_show(&self, sender: &NSMenuItem) {
            let Some(what) = Show::from_tag(sender.tag()) else { return };
            {
                let mut st = self.ivars().borrow_mut();
                st.settings.flip(what);
                st.apply_visibility();
                st.sync_settings();
                st.label.invalidate();
            }
            self.refresh();
        }

        #[unsafe(method(setMotion:))]
        fn set_motion(&self, sender: &NSMenuItem) {
            {
                let mut st = self.ivars().borrow_mut();
                st.settings.set_motion(Motion::from_tag(sender.tag()));
                st.sync_settings();
            }
            self.retime_flaps();
        }

        #[unsafe(method(setSkin:))]
        fn set_skin(&self, sender: &NSMenuItem) {
            {
                let mut st = self.ivars().borrow_mut();
                let index = usize::try_from(sender.tag()).ok();
                let Some((skin, _)) = index.and_then(|i| st.skin_items.get(i)) else { return };
                let skin = skin.clone();
                st.settings.set_skin(skin);
                let (width, height) = st.skin_size();
                st.runner.set_size(width, height);
                st.stage = 0;
                st.clip = Clip::Stale;
                st.sync_settings();
            }
            self.retime_flaps();
        }

        #[unsafe(method(openSkinsFolder:))]
        fn open_skins_folder(&self, _sender: Option<&AnyObject>) {
            let Some(dir) = skin::skins_dir() else { return };
            if let Err(e) = std::fs::create_dir_all(&dir) {
                eprintln!("perch: skins folder {}: {e}", dir.display());
                return;
            }
            let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
            NSWorkspace::sharedWorkspace().openURL(&url);
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, _sender: Option<&AnyObject>) {
            if let Err(e) = login::set_enabled(!login::is_enabled()) {
                eprintln!("perch: launch at login: {e}");
            }
            self.ivars().borrow().sync_settings();
        }

        #[unsafe(method(quitPerch:))]
        fn quit_perch(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _menu: &NSMenu) {
            {
                let mut st = self.ivars().borrow_mut();
                st.menu_open = true;
                st.sync_settings();
            }
            self.refresh();
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            let mut st = self.ivars().borrow_mut();
            st.menu_open = false;
            st.procs.reset();
        }
    }
);

impl Delegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::new(State::new(mtm)));
        // SAFETY: NSObject's designated initializer.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        {
            let st = this.ivars().borrow();
            set_targets(&st.menu, &this);
            st.menu.setDelegate(Some(ProtocolObject::from_ref(&*this)));
        }
        this.repeat(TICK_SECS, sel!(tick:));
        this.refresh();
        this
    }

    /// A repeating timer on `sel`, firing in common modes so it keeps going while the menu is open.
    fn repeat(&self, secs: f64, sel: Sel) -> Retained<NSTimer> {
        // SAFETY: the target is self, which lives for the whole process, and `sel` is one of our
        // `...:(NSTimer *)` methods.
        let timer =
            unsafe { NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(secs, self, sel, None, true) };
        timer.setTolerance(secs * 0.1);
        // SAFETY: NSRunLoopCommonModes is an immutable Foundation constant.
        unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
        timer
    }

    fn refresh(&self) {
        let mtm = self.mtm();
        {
            let mut st = self.ivars().borrow_mut();
            let metrics = st.sampler.as_mut().and_then(|s| s.get_metrics_now().ok());
            let mut redrawn = false;
            if let Some(m) = metrics {
                st.show_metrics(mtm, &m);
                st.mood = mood(&m, &st.settings, st.mood);
                let mood = st.mood;
                redrawn = st.bird.set_mood(mood) && st.settings.skin == Skin::Bird;
            }
            if st.menu_open {
                st.show_processes();
            }
            // Follow light/dark menu bar changes (wallpaper, appearance switch).
            if let Some(button) = st.bird_item.button(mtm) {
                let ink = ink_for(&button);
                let bird = st.bird.set_ink(ink);
                // Every staged skin follows the same bar, so they all change ink together.
                let staged = st.phoenix.set_ink(ink);
                for (_, skin) in &mut st.custom {
                    skin.set_ink(ink);
                }
                redrawn |= if st.settings.skin == Skin::Bird { bird } else { staged };
            }
            if redrawn {
                st.clip = Clip::Stale;
            }
        }
        self.retime_flaps();
    }

    /// Starts, stops or re-paces the animation for the current CPU load and skin.
    fn retime_flaps(&self) {
        let mut st = self.ivars().borrow_mut();
        // Nobody sees the bird while the display sleeps.
        let floor = st.settings.motion.min_interval().filter(|_| !display_asleep());
        let (clip, want) = match st.staged() {
            None => (
                Clip::Bird,
                floor.and_then(|f| Bird::frame_interval(st.cpu).map(|d| d.max(f))),
            ),
            Some(skin) => {
                let stage = skin.stage_for(st.cpu, st.stage);
                let want = floor.map(|f| skin.frame_interval(stage, st.cpu).max(f));
                st.stage = stage;
                (Clip::Staged(stage), want)
            }
        };
        let replay = clip != st.clip;
        st.clip = clip;

        let stale = st
            .fallback
            .as_ref()
            .is_none_or(|(skin, mood)| *skin != st.settings.skin || *mood != st.mood);
        if stale {
            st.runner.set_fallback(st.still());
            st.fallback = Some((st.settings.skin.clone(), st.mood));
        }

        match (want, st.flapping) {
            (None, None) if !replay => {}
            (None, _) => st.runner.show_still(st.still()),
            (Some(want), Some(cur))
                if !replay && (want.as_secs_f64() / cur.as_secs_f64() - 1.0).abs() < RETIME_SLACK =>
            {
                return;
            }
            (Some(want), Some(_)) if !replay => st.runner.set_fps(fps(want)),
            (Some(want), _) => st.runner.play(st.frames(), fps(want)),
        }
        st.flapping = want;
    }

    fn group_for(&self, sender: &NSMenuItem) -> Option<Group> {
        let (list, row) = List::from_tag(sender.tag());
        self.ivars().borrow().rows(list).shown.get(row).cloned()
    }
}
