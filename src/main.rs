//! perch: a tiny macOS menu-bar monitor. A bird sits on the menu bar while the Mac idles and
//! flaps faster the harder the CPU works; next to it, CPU, power, memory and temperature.

mod app;
mod bird;
mod fmt;
mod label;
mod login;
mod phoenix;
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
    // `perch --phoenix-frames <dir>` does the same for the phoenix skin, one folder per stage.
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--frames") => {
            let dir = args.next().unwrap_or_else(|| ".".to_owned());
            bird::dump_frames(Path::new(&dir)).expect("write the frames");
            return;
        }
        Some("--phoenix-frames") => {
            let dir = args.next().unwrap_or_else(|| ".".to_owned());
            phoenix::dump_frames(Path::new(&dir)).expect("write the phoenix frames");
            return;
        }
        _ => {}
    }

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let _delegate = app::Delegate::new(mtm);
    app.run();
}
