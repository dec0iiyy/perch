<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/bird-dark.gif">
  <img src="assets/bird-light.gif" width="120" alt="perch's bird flapping">
</picture>
&nbsp;&nbsp;&nbsp;
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/phoenix-dark.gif">
  <img src="assets/phoenix-light.gif" width="132" alt="the phoenix skin: egg, hatching, flight, blaze">
</picture>

# perch

**A tiny macOS menu-bar monitor in Rust.**<br>
A bird sits on a branch while your Mac idles and flaps faster the harder the CPU works.<br>
Or a phoenix that hatches from its egg and bursts into flames under load.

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
 CPU            ╱╲_╱‾╲_  12%
   E 20% · 1.0 GHz    P 9% · 3.2 GHz
 GPU            ______╱   3%
   0.4 GHz
 Power          _╱‾╲__╱  4.2 W
   CPU 1.3 W · GPU 0.2 W · ANE 0.0 W
 Memory         ‾‾‾‾‾‾‾  61%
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

This is a sketch of the layout with made-up numbers. The real menu draws the charts as colored
area graphs and has SF Symbols next to each row and app icons in the Top lists.

## Features

| | |
|---|---|
| 🐦 **The bird** | Sits still below 4 % CPU and flaps faster as load grows, up to 12.5 fps. Stays still while the display sleeps. Switches between black and white to match the menu bar. |
| 🎭 **Moods** | The bird pants when the CPU runs hot, puffs up under memory pressure, sits on a cable while charging and dozes off at night when the Mac is idle. |
| 🔥 **Phoenix** | A second character: a glowing egg at rest, a hatching egg under light load, a flying phoenix under medium load and a blazing one with a trail of sparks under heavy load. |
| 🎨 **Your own skins** | Drop a folder of PNG frames and a short `skin.toml` into the skins folder, and your character shows up under Settings → Character. See [Custom skins](#custom-skins). |
| 📊 **Details** | CPU per core cluster with frequencies, GPU, power split (CPU, GPU, ANE), memory, pressure and swap, temperatures and fans, network, disk, battery, uptime. Charts of the last 40 samples for CPU, GPU, power and memory. |
| 🔥 **Top lists** | Processes grouped by app, so 30 browser helpers are one row. Each row has Quit and Force Quit. A list holds still while the pointer is on it, so the row can't change under your click. |
| ⚙️ **Settings** | Turn the numbers off or pick them (CPU, GPU, power, memory, temperature), drop the letters, put everything on one line. Choose what the menu shows, the character and its moods, motion (Smooth, Calm or Still), Launch at Login. Choices are saved in `NSUserDefaults`. |

## Why it's light

A monitor shouldn't be the thing it reports on.

- **The bird costs almost nothing.** On macOS 26+, every change to `NSStatusBarButton.image`
  makes the system snapshot the status item for the menu bar, about 0.8 % CPU per frame per
  second. perch hands the frames to Core Animation once, as a keyframe animation on a bare
  `CALayer`. The render server plays them, and perch uses about **0.7 % CPU in total** while
  the bird flaps at 12 fps.
- **Sampling is cheap.** perch reads the hardware itself, through IOReport, the SMC and sysctl,
  with no sudo. Everything that can be found once is found at launch, so a sample takes about
  8 ms and allocates nothing: memory stays flat however long perch runs. Metrics refresh every
  2 s while the menu is closed and every second while it is open; the temperature sensors are
  read a third at a time, and processes only while the menu is open.
- **Other displays aren't left empty.** The animation plays only on the display whose menu bar
  is active, so the button also holds a still picture for the others; on the active display a
  layer with a source-out Core Image filter cuts it out under the animation.
- **Nothing is redrawn for nothing.** The label is redrawn only when its text changes, and the
  bird's item has a fixed width.
- **Plain AppKit** through [objc2](https://github.com/madsmtm/objc2): no event-loop framework,
  no web view, no threads of its own. The release binary is about 610 KB.

## Custom skins

A skin is a folder in `~/Library/Application Support/perch/skins/` (Settings → Character →
**Open Skins Folder…**) with PNG frames and a `skin.toml`. Like the phoenix, it has stages: one
loop per band of CPU load.

```
skins/cat/
├── skin.toml
├── idle/   frame_1.png, frame_2.png …
└── run/    frame_1.png … frame_10.png
```

```toml
name = "Cat"      # optional, the folder name otherwise
ink = "mono"      # mono: only the shape counts, drawn black or white to match the menu bar
                  # color: drawn as is

[[stage]]
from = 0.0        # CPU load where the stage begins; the first one starts at 0
frames = "idle"   # a folder inside the skin, played in name order (frame_2 before frame_10)
fps = 2

[[stage]]
from = 0.3
frames = "run"
fps = [6, 12]     # speeds up from 6 to 12 fps across the stage's load band
```

- Frames are fitted into 18 pt of height and at most 30 pt of width. Draw them at 36 px high
  for a sharp result on Retina screens.
- Up to 8 stages and 60 frames in all; each PNG up to 512 × 512 px and 2 MB; up to 30 fps.
  Frames must be real PNG files inside the skin's folder.
- perch loads skins at launch, so restart it after a change. A skin that can't be loaded is
  listed as "(can't load)", with the reason in its submenu.
- `perch --check-skin <folder> [out]` loads a skin the way the app does and prints what's wrong.
  With `out`, it also writes the frames as perch draws them, in both inks.
- To start from the phoenix, `perch --phoenix-frames <folder>` writes its frames together with a
  `skin.toml` that plays them.

## Install

```sh
brew install --cask dec0iiyy/tap/perch
```

Or download `perch-*.zip` from the [latest release](https://github.com/dec0iiyy/perch/releases/latest)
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

Launch at Login needs the `.app` bundle. `perch --frames <dir>` and `perch --phoenix-frames <dir>` write the
characters' frames as PNGs; `perch --check-skin <dir>` checks a custom skin. `scripts/release.sh` publishes a release and updates the Homebrew cask.

## Credits

- The two-line label idea comes from [featherbar](https://github.com/nim444/featherbar) (Apache-2.0).
- The layer-animation technique comes from [RunCat Neo](https://github.com/runcat-dev/RunCatNeo) (Apache-2.0).
- The hardware sampler is ported from [macmon](https://github.com/vladkens/macmon) (MIT, see [NOTICE](NOTICE)): which IOReport channels and SMC keys to read, and the CLPC energy table.

## License

[Apache-2.0](LICENSE)
