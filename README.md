# perch

A tiny macOS menu-bar monitor in Rust. A bird sits on a branch while your Mac idles and flaps
faster the harder the CPU works. Next to it, two lines: CPU load and power draw, memory and
temperature.

Apple Silicon only. Built and tested on macOS 26/27.

## What it shows

- **Menu bar:** the bird, plus `C` CPU % · watts and `M` memory % · °C. Memory is colored by
  the kernel's memory pressure, not by how full RAM looks.
- **Click for details:** CPU per core cluster with frequencies, GPU, power split (CPU, GPU,
  ANE), memory, pressure and swap, temperatures and fans, network, disk, battery, uptime.
  CPU, GPU, power and memory carry a sparkline of the last samples.
- **Top CPU / Top memory:** processes grouped by app, with app icons, so 30 browser helpers
  are one row. Each row has Quit and Force Quit. A list holds still while the pointer is on it.
- **Settings** (in the menu): pick what the menu bar and the dropdown show, how lively the bird
  is (Smooth, Calm, Still), and Launch at Login. Choices are kept in `NSUserDefaults`.

## Why it's light

- The bird's frames play as a Core Animation keyframe animation on a bare `CALayer`. Swapping
  `NSStatusBarButton.image` every frame makes macOS snapshot the status item for the menu bar,
  about 0.8 % CPU per frame per second. With the layer animation, perch uses about 0.7 % CPU
  in total while flapping at 12 fps.
- Hardware metrics come from [macmon](https://github.com/vladkens/macmon): no sudo.
- Processes are sampled only while the menu is open.
- Plain AppKit through [objc2](https://github.com/madsmtm/objc2). No event-loop framework,
  no web view, no background threads of its own.

## Build

```sh
cargo build --release
scripts/bundle.sh            # builds target/perch.app
cp -R target/perch.app /Applications/
```

Launch at login works only from the `.app`. `perch --frames <dir>` writes the bird's frames as
PNGs.

## Credits

- Two-line label idea from [featherbar](https://github.com/nim444/featherbar) (Apache-2.0).
- Layer-animation technique from [RunCat Neo](https://github.com/runcat-dev/RunCatNeo)
  (Apache-2.0).

## License

Apache-2.0
