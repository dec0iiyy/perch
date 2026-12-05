//! perch: a tiny macOS menu-bar monitor. A bird sits on the menu bar while the Mac idles and
//! flaps faster the harder the CPU works; next to it, CPU, power, memory and temperature.

mod app;
mod bird;
mod fmt;
mod label;
mod login;
mod procs;
mod runner;
mod settings;
mod style;

use std::path::Path;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

fn main() {
    let mtm = MainThreadMarker::new().expect("perch starts on the main thread");

    // `perch --frames <dir>` dumps the bird's frames as PNGs, for drawing the art.
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--frames") {
        let dir = args.next().unwrap_or_else(|| ".".to_owned());
        bird::dump_frames(Path::new(&dir)).expect("write the frames");
        return;
    }

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let _delegate = app::Delegate::new(mtm);
    app.run();
}
