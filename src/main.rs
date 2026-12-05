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
mod sampler;
mod settings;
mod skin;
mod style;

use std::path::Path;

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

fn main() {
    let mtm = MainThreadMarker::new().expect("perch starts on the main thread");

    // `perch --frames <dir>` dumps the bird's frames as PNGs, for drawing the art.
    // `perch --phoenix-frames <dir>` does the same for the phoenix skin, one folder per stage, plus
    // a skin.toml that makes the folder a custom skin.
    // `perch --check-skin <dir> [out]` loads a custom skin as the app would and reports what's
    // wrong; with `out`, it also writes the frames as perch draws them, in both inks.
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
        Some("--soak") => {
            sampler::soak(args.next().and_then(|n| n.parse().ok()).unwrap_or(10_000));
            return;
        }
        Some("--check-skin") => {
            let Some(dir) = args.next() else {
                eprintln!("usage: perch --check-skin <skin folder> [folder to write the drawn frames to]");
                std::process::exit(2);
            };
            match skin::check(Path::new(&dir)) {
                Ok(skin) => {
                    println!("{skin}");
                    if let Some(out) = args.next() {
                        skin.dump(Path::new(&out)).expect("write the drawn frames");
                    }
                }
                Err(e) => {
                    eprintln!("perch: {dir}: {e}");
                    std::process::exit(1);
                }
            }
            return;
        }
        _ => {}
    }

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // Building the app pre-renders every frame; AppKit autoreleases its drawing temporaries, and
    // before `run` no event loop drains them, so give the setup a pool of its own.
    let _delegate = autoreleasepool(|_| app::Delegate::new(mtm));
    app.run();
}
