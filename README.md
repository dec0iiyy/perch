<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/bird-dark.gif">
  <img src="assets/bird-light.gif" width="120" alt="perch's bird flapping">
</picture>

# perch

**A tiny macOS menu-bar monitor in Rust.**<br>
A bird sits on a branch while your Mac idles and flaps faster the harder the CPU works.

[![Release](https://img.shields.io/github/v/release/dec0iiyy/perch?style=flat-square)](https://github.com/dec0iiyy/perch/releases/latest)
![macOS 14+](https://img.shields.io/badge/macOS-14%2B-black?style=flat-square&logo=apple)
![Apple Silicon](https://img.shields.io/badge/Apple%20Silicon-only-black?style=flat-square)
![Rust 2024](https://img.shields.io/badge/Rust-2024-orange?style=flat-square&logo=rust)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square)](LICENSE)

</div>

---

## At a glance

In the menu bar, perch shows the bird and two lines of numbers:

```
🐦  C  12%  4.2W
    M  61%   48°
```

The top line is CPU load and power draw. The bottom line is memory and CPU temperature.
Numbers go green, orange, then red as they climb. Memory is colored by the kernel's memory
pressure, not by how full RAM looks.

Click either one to open the menu:

```
 CPU            ▂▃▅▃▂▁▂  12%
   E 20% · 1.0 GHz    P 9% · 3.2 GHz
 GPU            ▁▁▁▂▁▁▁   3%
   0.4 GHz
 Power          ▃▄▃▂▂▃▄  4.2 W
   CPU 1.3 W · GPU 0.2 W · ANE 0.0 W
 Memory         ▅▅▅▅▆▆▆  61%
   15 GB of 24 GB · pressure 22% · swap 1.1 GB
 Temperature                48°
   GPU 41°
 Network      ↓ 1.2 MB/s   ↑ 80 KB/s
 Disk            R 0 B/s   W 2.1 MB/s
 Battery                    87%
   on battery · up 3d 4h
 ──────────────────────────────
 Top CPU
   Brave Browser          18.2%  ▸ Quit / Force Quit
   …
 ──────────────────────────────
 Top Memory
   Android Studio         4.1 GB ▸ Quit / Force Quit
   …
 ──────────────────────────────
 Settings                        ▸
 Activity Monitor
 Quit perch                     ⌘Q
```

This is a sketch of the layout with made-up numbers. The real menu also has SF Symbols next
to each row and app icons in the Top lists.

## Features

| | |
|---|---|
| 🐦 **The bird** | Sits still below 4 % CPU and flaps faster as load grows, up to 12.5 fps. Stays still while the display sleeps. Switches between black and white to match the menu bar. |
| 📊 **Details** | CPU per core cluster with frequencies, GPU, power split (CPU, GPU, ANE), memory, pressure and swap, temperatures and fans, network, disk, battery, uptime. Sparklines for CPU, GPU, power and memory. |
| 🔥 **Top lists** | Processes grouped by app, so 30 browser helpers are one row. Each row has Quit and Force Quit. A list holds still while the pointer is on it, so the row can't change under your click. |
| ⚙️ **Settings** | Choose what the menu bar and the menu show. Bird motion: Smooth, Calm or Still. Launch at Login. Choices are saved in `NSUserDefaults`. |

## Why it's light

A monitor shouldn't be the thing it reports on.

- **The bird costs almost nothing.** On macOS 26+, every change to `NSStatusBarButton.image`
  makes the system snapshot the status item for the menu bar, about 0.8 % CPU per frame per
  second. perch hands the frames to Core Animation once, as a keyframe animation on a bare
  `CALayer`. The render server plays them, and perch uses about **0.7 % CPU in total** while
  the bird flaps at 12 fps.
- **Sampling is cheap.** Hardware metrics come from [macmon](https://github.com/vladkens/macmon)
  and need no sudo. They refresh every 2 s while the menu is closed and every second while it
  is open. Processes are sampled only while the menu is open.
- **Nothing is redrawn for nothing.** The label is redrawn only when its text changes, and the
  bird's item has a fixed width.
- **Plain AppKit** through [objc2](https://github.com/madsmtm/objc2): no event-loop framework,
  no web view, no threads of its own. The release binary is about 660 KB.

## Install

Download `perch-*.zip` from the [latest release](https://github.com/dec0iiyy/perch/releases/latest)
and move `perch.app` to `/Applications`. The app is ad-hoc signed and not notarized, so clear
the quarantine flag once:

```sh
xattr -dr com.apple.quarantine /Applications/perch.app
```

Or right-click the app and choose **Open**.

### Build from source

```sh
scripts/bundle.sh                   # builds target/perch.app
cp -R target/perch.app /Applications/
```

Launch at Login needs the `.app` bundle. `perch --frames <dir>` writes the bird's frames as PNGs.

## Credits

- The two-line label idea comes from [featherbar](https://github.com/nim444/featherbar) (Apache-2.0).
- The layer-animation technique comes from [RunCat Neo](https://github.com/runcat-dev/RunCatNeo) (Apache-2.0).

## License

[Apache-2.0](LICENSE)
