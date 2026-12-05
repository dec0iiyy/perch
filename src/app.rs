//! The app: two status items (the bird and the numbers), the dropdown menu and the timers.

use std::cell::RefCell;
use std::time::Duration;

use macmon::{Metrics, Sampler};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuDelegate,
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSMenuItem,
    NSStatusBar, NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_core_graphics::{CGDisplayIsAsleep, CGMainDisplayID};
use objc2_foundation::{
    NSArray,
    NSObject, NSObjectProtocol, NSRunLoop, NSUserDefaults, NSRunLoopCommonModes, NSString, NSTimer, NSURL,
};

use crate::bird::{Bird, Ink};
use crate::label::{Label, Level, Line, Seg};
use crate::procs::{self, Group, Procs};
use crate::{fmt, login};

/// Fixed width of the bird item: a fixed length spares the menu bar a relayout per frame.
const BIRD_ITEM_WIDTH: f64 = 30.0;
/// Base timer period in seconds.
const TICK_SECS: f64 = 1.0;
/// With the menu closed, metrics refresh every this many ticks.
const CLOSED_EVERY: u64 = 2;
/// Rows in each "Top" list.
const TOP_ROWS: usize = 5;
/// Longest process name shown in a row.
const NAME_MAX: usize = 32;
/// Animation timer is rebuilt only when the wanted frame time drifts this much (ratio).
const RETIME_SLACK: f64 = 0.15;
const ACTIVITY_MONITOR: &str = "/System/Applications/Utilities/Activity Monitor.app";

/// How lively the bird is. On macOS 26 every frame costs ~0.7 % CPU (the menu bar snapshots
/// the status item), so the cap on frames per second is the whole price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Motion {
    Smooth = 0,
    Light = 1,
    Off = 2,
}

impl Motion {
    const ALL: [Self; 3] = [Self::Smooth, Self::Light, Self::Off];
    const KEY: &str = "motion";

    fn title(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth (up to 12 fps)",
            Self::Light => "Light (up to 5 fps)",
            Self::Off => "Off",
        }
    }

    /// Shortest frame time allowed, or None for no animation.
    fn min_interval(self) -> Option<Duration> {
        match self {
            Self::Smooth => Some(Duration::ZERO),
            Self::Light => Some(Duration::from_millis(200)),
            Self::Off => None,
        }
    }

    fn from_tag(tag: isize) -> Self {
        Self::ALL.into_iter().find(|m| *m as isize == tag).unwrap_or(Self::Light)
    }

    fn load() -> Self {
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str(Self::KEY);
        // Unset reads as 0 (Smooth); store Light as the default instead.
        if defaults.objectForKey(&key).is_none() {
            return Self::Light;
        }
        Self::from_tag(defaults.integerForKey(&key))
    }

    fn save(self) {
        NSUserDefaults::standardUserDefaults().setInteger_forKey(self as isize, &NSString::from_str(Self::KEY));
    }
}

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
}

/// A "Top" list: fixed menu slots plus the groups currently shown in them.
struct Rows {
    items: Vec<Retained<NSMenuItem>>,
    shown: Vec<Group>,
}

pub struct State {
    sampler: Option<Sampler>,
    /// Last CPU load, 0.0..=1.0; drives the flapping speed.
    cpu: f64,
    bird: Bird,
    bird_item: Retained<NSStatusItem>,
    stats_item: Retained<NSStatusItem>,
    label: Label,
    menu: Retained<NSMenu>,
    info: Vec<Retained<NSMenuItem>>,
    top_cpu: Rows,
    top_mem: Rows,
    login_item: Retained<NSMenuItem>,
    motion: Motion,
    motion_items: Vec<Retained<NSMenuItem>>,
    procs: Procs,
    menu_open: bool,
    ticks: u64,
    /// Running flap timer and its frame time; None while perched.
    anim: Option<(Retained<NSTimer>, Duration)>,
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

fn header(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(title), mtm)
}

/// One "Top" slot: a row whose submenu quits the group it shows.
fn process_row(mtm: MainThreadMarker, list: List, row: usize) -> Retained<NSMenuItem> {
    let parent = item(mtm, "", None);
    let sub = NSMenu::new(mtm);
    sub.setAutoenablesItems(false);
    for (title, action) in [("Quit", sel!(quitGroup:)), ("Force Quit", sel!(forceQuitGroup:))] {
        let it = item(mtm, title, Some(action));
        it.setTag(list.tag(row));
        sub.addItem(&it);
    }
    parent.setSubmenu(Some(&sub));
    parent.setHidden(true);
    parent
}

impl State {
    fn new(mtm: MainThreadMarker) -> Self {
        let bar = NSStatusBar::systemStatusBar();
        // New status items appear to the left of older ones: numbers first, then the bird.
        let stats_item = bar.statusItemWithLength(NSVariableStatusItemLength);
        let bird_item = bar.statusItemWithLength(BIRD_ITEM_WIDTH);

        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);

        let info: Vec<_> = (0..INFO_LINES).map(|_| item(mtm, "…", None)).collect();
        info.iter().for_each(|it| menu.addItem(it));
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let rows = |title: &str, list: List| {
            menu.addItem(&header(mtm, title));
            let items: Vec<_> = (0..TOP_ROWS).map(|row| process_row(mtm, list, row)).collect();
            items.iter().for_each(|it| menu.addItem(it));
            Rows { items, shown: Vec::new() }
        };
        let top_cpu = rows("Top CPU", List::Cpu);
        let top_mem = rows("Top memory", List::Mem);

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let motion = Motion::load();
        let motion_menu = NSMenu::new(mtm);
        motion_menu.setAutoenablesItems(false);
        let motion_items: Vec<_> = Motion::ALL
            .into_iter()
            .map(|m| {
                let it = item(mtm, m.title(), Some(sel!(setMotion:)));
                it.setTag(m as isize);
                motion_menu.addItem(&it);
                it
            })
            .collect();
        let motion_parent = item(mtm, "Animation", None);
        motion_parent.setSubmenu(Some(&motion_menu));
        menu.addItem(&motion_parent);
        menu.addItem(&item(mtm, "Open Activity Monitor", Some(sel!(openActivityMonitor:))));
        let login_item = if login::is_bundled() {
            item(mtm, "Launch at Login", Some(sel!(toggleLogin:)))
        } else {
            let it = item(mtm, "Launch at Login (needs the .app)", None);
            it.setEnabled(false);
            it
        };
        menu.addItem(&login_item);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let quit = item(mtm, "Quit perch", Some(sel!(quitPerch:)));
        quit.setKeyEquivalent(&NSString::from_str("q"));
        menu.addItem(&quit);

        stats_item.setMenu(Some(&menu));
        bird_item.setMenu(Some(&menu));

        let sampler = Sampler::new().map_err(|e| eprintln!("perch: no hardware metrics: {e}")).ok();
        let mut bird = Bird::new(mtm);
        if let Some(button) = bird_item.button(mtm) {
            bird.set_ink(ink_for(&button));
            button.setImage(Some(bird.perched()));
        }

        Self {
            sampler,
            cpu: 0.0,
            bird,
            bird_item,
            stats_item,
            label: Label::new(),
            menu,
            info,
            top_cpu,
            top_mem,
            login_item,
            motion,
            motion_items,
            procs: Procs::new(),
            menu_open: false,
            ticks: 0,
            anim: None,
        }
    }

    fn sync_motion(&self) {
        for it in &self.motion_items {
            let on = Motion::from_tag(it.tag()) == self.motion;
            it.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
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
        if let Some(image) = self.label.render(top_line(m), bottom_line(m))
            && let Some(button) = self.stats_item.button(mtm)
        {
            button.setImage(Some(&image));
        }
        if self.menu_open {
            for (it, text) in self.info.iter().zip(info_lines(m)) {
                it.setAttributedTitle(Some(&self.label.menu_line(&text)));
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
        if !is_held(&self.top_cpu) {
            let top = procs::top_cpu(&groups, TOP_ROWS);
            fill_rows(&mut self.top_cpu, &self.label, top, |g| match g.cpu {
                Some(cpu) => format!("{cpu:>6.1}%"),
                None => "      …".to_owned(),
            });
        }
        if !is_held(&self.top_mem) {
            let top = procs::top_mem(&groups, TOP_ROWS);
            fill_rows(&mut self.top_mem, &self.label, top, |g| format!("{:>7}", fmt::bytes(g.mem)));
        }
    }

    fn sync_login(&self) {
        let state = if login::is_enabled() { NSControlStateValueOn } else { NSControlStateValueOff };
        self.login_item.setState(state);
    }
}

fn fill_rows(rows: &mut Rows, label: &Label, groups: Vec<Group>, value: impl Fn(&Group) -> String) {
    for (i, it) in rows.items.iter().enumerate() {
        match groups.get(i) {
            Some(g) => {
                let text = format!("{}  {}", value(g), fmt::clip(&g.name, NAME_MAX));
                it.setAttributedTitle(Some(&label.menu_line(&text)));
                it.setHidden(false);
            }
            None => it.setHidden(true),
        }
    }
    rows.shown = groups;
}

/// Menu bar, upper line: CPU load and power.
fn top_line(m: &Metrics) -> Line {
    let cpu = f64::from(m.cpu_active_ratio) * 100.0;
    let watts = f64::from(power(m));
    let watts_text = if watts < 10.0 { format!("{watts:>4.1}W") } else { format!("{watts:>4.0}W") };
    [
        Seg::new("C", Level::Neutral),
        Seg::new(format!("{cpu:>4.0}%"), Level::of(cpu, 40.0, 70.0)),
        Seg::new(" ", Level::Neutral),
        Seg::new(watts_text, Level::of(watts, 10.0, 20.0)),
    ]
}

/// Menu bar, lower line: memory (colored by the kernel's pressure, not by percent) and temperature.
fn bottom_line(m: &Metrics) -> Line {
    let mem = &m.memory;
    let used = if mem.ram_total > 0 { mem.ram_usage as f64 / mem.ram_total as f64 * 100.0 } else { 0.0 };
    let pressure = match mem.pressure_level {
        Some(0) => Level::Good,
        Some(1) => Level::Warn,
        Some(_) => Level::Crit,
        None => Level::Neutral,
    };
    let temp = match m.temp.cpu_temp_avg {
        Some(t) => Seg::new(format!("{t:>4.0}°"), Level::of(f64::from(t), 60.0, 80.0)),
        None => Seg::new("   —°", Level::Neutral),
    };
    [
        Seg::new("M", Level::Neutral),
        Seg::new(format!("{used:>4.0}%"), pressure),
        Seg::new(" ", Level::Neutral),
        temp,
    ]
}

/// Whole-system power when macOS reports it, else the chip's.
fn power(m: &Metrics) -> f32 {
    if m.sys_power > 0.0 { m.sys_power } else { m.chip_power }
}

/// Detail lines at the top of the dropdown.
const INFO_LINES: usize = 8;

fn info_lines(m: &Metrics) -> [String; INFO_LINES] {
    let pct = |r: f32| f64::from(r) * 100.0;
    let tiers: Vec<String> = m
        .cpu_tiers
        .iter()
        .map(|t| format!("{} {:>3.0}% {}", t.label, pct(t.active_ratio), fmt::ghz(t.freq_mhz)))
        .collect();
    let mem = &m.memory;
    let pressure = mem.pressure_percent.map_or_else(|| "—".to_owned(), |p| format!("{p}%"));
    let temp = |t: Option<f32>| t.map_or_else(|| "—".to_owned(), |t| format!("{t:.0}°"));
    let fans: Vec<String> = m.fans.iter().map(|f| format!("{} rpm", f.rpm)).collect();
    let fans = if fans.is_empty() { String::new() } else { format!("   fans {}", fans.join(" · ")) };
    let rate = |r: Option<u64>| r.map_or_else(|| "—".to_owned(), fmt::rate);
    let battery = match (m.battery_percent, m.battery_charging, m.battery_plugged) {
        (Some(p), Some(true), _) => format!("{p}% charging"),
        (Some(p), _, Some(true)) => format!("{p}% plugged in"),
        (Some(p), _, _) => format!("{p}% on battery"),
        _ => "none".to_owned(),
    };
    let uptime = m.uptime.map_or_else(|| "—".to_owned(), fmt::uptime);
    [
        format!("CPU     {:>3.0}%   {}", pct(m.cpu_active_ratio), tiers.join("   ")),
        format!("GPU     {:>3.0}%   {}", pct(m.gpu_active_ratio), fmt::ghz(m.gpu_freq_mhz)),
        format!(
            "Power   {}   CPU {} · GPU {} · ANE {}",
            fmt::watts(power(m)),
            fmt::watts(m.cpu_power),
            fmt::watts(m.gpu_power),
            fmt::watts(m.ane_power),
        ),
        format!(
            "Memory  {} of {}   pressure {}   swap {}",
            fmt::bytes(mem.ram_usage),
            fmt::bytes(mem.ram_total),
            pressure,
            fmt::bytes(mem.swap_usage),
        ),
        format!("Temp    CPU {}   GPU {}{}", temp(m.temp.cpu_temp_avg), temp(m.temp.gpu_temp_avg), fans),
        format!("Network ↓ {}   ↑ {}", rate(m.net_in), rate(m.net_out)),
        format!("Disk    read {}   write {}", rate(m.disk_read), rate(m.disk_write)),
        format!("Battery {battery}   up {uptime}"),
    ]
}

/// Ink that reads on the menu bar `button` sits on.
fn ink_for(button: &NSStatusBarButton) -> Ink {
    // SAFETY: the appearance name statics are immutable AppKit constants.
    let names = unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
    let best = button.effectiveAppearance().bestMatchFromAppearancesWithNames(&names);
    // SAFETY: as above.
    let dark = unsafe { NSAppearanceNameDarkAqua };
    if best.is_some_and(|name| &*name == dark) { Ink::Light } else { Ink::Dark }
}

fn display_asleep() -> bool {
    CGDisplayIsAsleep(CGMainDisplayID())
}

fn set_targets(menu: &NSMenu, target: &AnyObject) {
    for it in menu.itemArray().iter() {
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

        #[unsafe(method(flap:))]
        fn flap(&self, _timer: &NSTimer) {
            let mut st = self.ivars().borrow_mut();
            let State { bird, bird_item, .. } = &mut *st;
            let frame = bird.next_frame();
            if let Some(button) = bird_item.button(self.mtm()) {
                button.setImage(Some(frame));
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

        #[unsafe(method(setMotion:))]
        fn set_motion(&self, sender: &NSMenuItem) {
            {
                let mut st = self.ivars().borrow_mut();
                st.motion = Motion::from_tag(sender.tag());
                st.motion.save();
                st.sync_motion();
            }
            self.retime_flaps();
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, _sender: Option<&AnyObject>) {
            if let Err(e) = login::set_enabled(!login::is_enabled()) {
                eprintln!("perch: launch at login: {e}");
            }
            self.ivars().borrow().sync_login();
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
                st.sync_login();
                st.sync_motion();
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
        let timer = unsafe {
            NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(secs, self, sel, None, true)
        };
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
            if let Some(m) = metrics {
                st.show_metrics(mtm, &m);
            }
            if st.menu_open {
                st.show_processes();
            }
            // Follow light/dark menu bar changes (wallpaper, appearance switch).
            if let Some(button) = st.bird_item.button(mtm)
                && st.bird.set_ink(ink_for(&button))
                && st.anim.is_none()
            {
                button.setImage(Some(st.bird.perched()));
            }
        }
        self.retime_flaps();
    }

    /// Starts, stops or re-paces the flap animation for the current CPU load.
    fn retime_flaps(&self) {
        let mut st = self.ivars().borrow_mut();
        // Nobody sees the bird while the display sleeps: don't pay for frames then.
        let want = match st.motion.min_interval() {
            Some(floor) if !display_asleep() => Bird::frame_interval(st.cpu).map(|d| d.max(floor)),
            _ => None,
        };
        let current = st.anim.as_ref().map(|(_, d)| *d);
        match (want, current) {
            (None, None) => {}
            (None, Some(_)) => {
                if let Some((timer, _)) = st.anim.take() {
                    timer.invalidate();
                }
                if let Some(button) = st.bird_item.button(self.mtm()) {
                    button.setImage(Some(st.bird.perched()));
                }
            }
            (Some(want), Some(cur)) if (want.as_secs_f64() / cur.as_secs_f64() - 1.0).abs() < RETIME_SLACK => {}
            (Some(want), _) => {
                if let Some((timer, _)) = st.anim.take() {
                    timer.invalidate();
                }
                st.anim = Some((self.repeat(want.as_secs_f64(), sel!(flap:)), want));
            }
        }
    }

    fn group_for(&self, sender: &NSMenuItem) -> Option<Group> {
        let (list, row) = List::from_tag(sender.tag());
        self.ivars().borrow().rows(list).shown.get(row).cloned()
    }
}
