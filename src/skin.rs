//! Staged skins: characters whose loop changes in stages as the CPU load climbs.
//!
//! The phoenix is built in (see `phoenix`). Users add their own as folders of PNG frames with a
//! `skin.toml` in `~/Library/Application Support/perch/skins/<name>/`:
//!
//! ```toml
//! name = "Cat"      # optional, the folder name otherwise
//! ink = "mono"      # mono: only the alpha counts, perch paints it black or white; color: as is
//!
//! [[stage]]
//! from = 0.0        # CPU load where the stage begins; the first stage starts at 0
//! frames = "idle"   # folder of PNGs inside the skin, played in name order
//! fps = 2
//!
//! [[stage]]
//! from = 0.3
//! frames = "run"
//! fps = [6, 12]     # speeds up from 6 to 12 fps across its load band
//! ```
//!
//! Skin folders come from strangers, so loading treats them as untrusted: frames are decoded
//! only by `AppKit` as PNG, must stay inside the skin folder, and every count and size is capped.

use std::cmp::Ordering;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::ptr;
use std::time::Duration;

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize};
use serde::Deserialize;

use crate::app::BIRD_ITEM_WIDTH;
use crate::bird::{Ink, png_bytes};

/// Pixels per point of every pre-rendered frame.
pub const PIXEL_SCALE: f64 = 2.0;
/// How far past a stage's threshold the load must go before the stage changes, either way.
const HYSTERESIS: f64 = 0.03;

/// The file that makes a folder a skin.
const MANIFEST: &str = "skin.toml";
/// Height of a custom skin's canvas in points: what fits the menu bar with a little air.
const CANVAS_HEIGHT: f64 = 18.0;
/// Most stages a custom skin may have.
const MAX_STAGES: usize = 8;
/// Most frames a custom skin may have, over all stages. Each costs two small bitmaps.
const MAX_FRAMES: usize = 60;
/// Largest frame file accepted, in bytes.
const MAX_FRAME_BYTES: u64 = 2 * 1024 * 1024;
/// Largest manifest accepted, in bytes.
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// Largest frame side accepted, in pixels; the menu bar shows at most 36 px of height.
const MAX_FRAME_PIXELS: isize = 512;
/// First bytes of every PNG file.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Fastest frame rate a stage may ask for.
const MAX_FPS: f64 = 30.0;

/// One loop of a staged skin and the load where it begins.
#[derive(Debug)]
pub struct Stage {
    /// CPU load, 0.0..1.0, where this stage begins.
    from: f64,
    /// Seconds per frame at the bottom and at the top of the stage's load band.
    interval: (f64, f64),
    /// Frames for a light menu bar ([`Ink::Dark`]) and for a dark one ([`Ink::Light`]).
    dark: Vec<Retained<NSImage>>,
    light: Vec<Retained<NSImage>>,
}

impl Stage {
    /// A stage beginning at load `from`, with seconds per frame `interval` at the bottom and top
    /// of its band, and one loop of frames per ink.
    pub fn new(from: f64, interval: (f64, f64), dark: Vec<Retained<NSImage>>, light: Vec<Retained<NSImage>>) -> Self {
        Self {
            from,
            interval,
            dark,
            light,
        }
    }
}

/// A character drawn as a few pre-rendered loops, one per stage of rising CPU load.
#[derive(Debug)]
pub struct StagedSkin {
    title: String,
    /// Canvas of every frame in points, width × height.
    size: (f64, f64),
    /// In order of rising load; the first begins at 0.
    stages: Vec<Stage>,
    ink: Ink,
}

impl StagedSkin {
    /// A skin titled `title` whose frames are `size` points.
    ///
    /// # Panics
    ///
    /// Panics when `stages` is empty, the first stage doesn't begin at 0, or the stages are not
    /// in order of rising load: the built-in skins are fixed and custom ones are validated first.
    pub fn new(title: String, size: (f64, f64), stages: Vec<Stage>) -> Self {
        assert!(
            stages.first().is_some_and(|s| s.from == 0.0),
            "{title}: the first stage begins at 0"
        );
        assert!(
            stages.windows(2).all(|pair| pair[0].from < pair[1].from),
            "{title}: stages are in order of rising load"
        );
        Self {
            title,
            size,
            stages,
            ink: Ink::Dark,
        }
    }

    /// The name shown in the Settings menu.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Canvas of every frame in points, width × height.
    pub fn size(&self) -> (f64, f64) {
        self.size
    }

    /// Switches the ink; returns true when the ink changed.
    pub fn set_ink(&mut self, ink: Ink) -> bool {
        std::mem::replace(&mut self.ink, ink) != ink
    }

    /// The stage for CPU load 0.0..=1.0, with hysteresis around the thresholds so it doesn't
    /// flicker. `current` is the stage shown now.
    pub fn stage_for(&self, load: f64, current: usize) -> usize {
        let current = current.min(self.stages.len() - 1);
        if load.is_nan() {
            return current;
        }
        let raised = self.stage_at(load - HYSTERESIS);
        let lowered = self.stage_at(load + HYSTERESIS);
        if raised > current {
            raised
        } else if lowered < current {
            lowered
        } else {
            current
        }
    }

    fn stage_at(&self, load: f64) -> usize {
        self.stages[1..].iter().filter(|stage| load >= stage.from).count()
    }

    /// The loop for `stage` in the current ink, in playing order.
    pub fn frames(&self, stage: usize) -> &[Retained<NSImage>] {
        self.frames_in(self.ink, stage)
    }

    /// The loop for `stage` in `ink`.
    pub fn frames_in(&self, ink: Ink, stage: usize) -> &[Retained<NSImage>] {
        let stage = &self.stages[stage.min(self.stages.len() - 1)];
        match ink {
            Ink::Dark => &stage.dark,
            Ink::Light => &stage.light,
        }
    }

    /// Writes every frame as `<dir>/stage_<N>/<ink>/frame_<M>.png`, to see a skin as perch
    /// draws it.
    ///
    /// # Errors
    ///
    /// Returns an error when `dir` cannot be written or a frame cannot be encoded as PNG.
    pub fn dump(&self, dir: &Path) -> io::Result<()> {
        for index in 0..self.stages.len() {
            for (ink, ink_name) in [(Ink::Dark, "dark"), (Ink::Light, "light")] {
                let ink_dir = dir.join(format!("stage_{}", index + 1)).join(ink_name);
                fs::create_dir_all(&ink_dir)?;
                for (frame, image) in self.frames_in(ink, index).iter().enumerate() {
                    fs::write(ink_dir.join(format!("frame_{frame}.png")), png_bytes(image)?)?;
                }
            }
        }
        Ok(())
    }

    /// A still picture, the first frame of the idle stage, for when nothing moves.
    pub fn still(&self) -> &NSImage {
        &self.frames(0)[0]
    }

    /// Frame time for `stage` at this load: interpolated across the stage's load band, from
    /// where it begins to where the next one does.
    pub fn frame_interval(&self, stage: usize, load: f64) -> Duration {
        let index = stage.min(self.stages.len() - 1);
        let low = self.stages[index].from;
        let high = self.stages.get(index + 1).map_or(1.0, |next| next.from);
        let load = if load.is_nan() { 0.0 } else { load.clamp(0.0, 1.0) };
        let t = ((load - low) / (high - low)).clamp(0.0, 1.0);
        let (from, to) = self.stages[index].interval;
        Duration::from_secs_f64(from + (to - from) * t)
    }
}

impl fmt::Display for StagedSkin {
    /// One line per stage: where it begins, how many frames, how fast.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (width, height) = self.size;
        write!(f, "{}: {width}×{height} pt", self.title)?;
        for (index, stage) in self.stages.iter().enumerate() {
            let (slow, fast) = stage.interval;
            write!(
                f,
                "\n  stage {}: from {:.0} % CPU, {} frames, {:.1}–{:.1} fps",
                index + 1,
                stage.from * 100.0,
                stage.dark.len(),
                1.0 / slow,
                1.0 / fast,
            )?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering

/// Runs `draw` into a fresh transparent bitmap of `size` points at `scale` pixels per point.
pub fn draw_bitmap(size: NSSize, scale: f64, draw: impl FnOnce()) -> Retained<NSImage> {
    // SAFETY: null planes ask AppKit to allocate the pixel buffer itself; the sizes describe a
    // plain 8-bit RGBA bitmap and zero lets AppKit compute row and pixel strides.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            ptr::null_mut(),
            (size.width * scale).round() as isize,
            (size.height * scale).round() as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }
    .expect("AppKit allocates a small RGBA bitmap");
    bitmap.setSize(size);
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)
        .expect("an RGBA bitmap is a valid drawing destination");
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    draw();
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    let image = NSImage::initWithSize(NSImage::alloc(), size);
    image.addRepresentation(&bitmap);
    image
}

// ---------------------------------------------------------------------------------------------
// Custom skins

/// Why a custom skin could not be loaded; the message is shown in the Settings menu.
#[derive(Debug)]
pub struct LoadSkinError(String);

impl fmt::Display for LoadSkinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for LoadSkinError {}

impl From<io::Error> for LoadSkinError {
    fn from(error: io::Error) -> Self {
        Self(error.to_string())
    }
}

/// Builds a [`LoadSkinError`] from a format string.
macro_rules! bad {
    ($($arg:tt)*) => {
        LoadSkinError(format!($($arg)*))
    };
}

/// A folder found in the skins directory, loaded or not.
#[derive(Debug)]
pub struct Found {
    /// The folder name: what the choice is saved as.
    pub id: String,
    pub skin: Result<StagedSkin, LoadSkinError>,
}

/// `~/Library/Application Support/perch/skins`, or None without a home directory.
pub fn skins_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/perch/skins"))
}

/// Loads every skin folder in `dir`, sorted by folder name. A missing `dir` has no skins.
/// Main thread only: frames are drawn with `AppKit`.
pub fn load_all(dir: &Path) -> Vec<Found> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<Found> = entries
        .flatten()
        .filter(|entry| entry.path().join(MANIFEST).is_file())
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            let skin = load(&entry.path(), &id);
            Some(Found { id, skin })
        })
        .collect();
    found.sort_by(|a, b| natural_cmp(&a.id, &b.id));
    found
}

/// Loads the skin in folder `dir` exactly as the app would, named after the folder; for
/// `perch --check-skin`. Main thread only.
///
/// # Errors
///
/// Returns what is wrong with the skin, in words for its author.
pub fn check(dir: &Path) -> Result<StagedSkin, LoadSkinError> {
    let id = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    load(dir, &id)
}

/// What `skin.toml` says, before any file is touched.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: Option<String>,
    #[serde(default)]
    ink: InkMode,
    #[serde(rename = "stage", default)]
    stages: Vec<StageSpec>,
}

/// How a custom skin's frames meet the menu bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InkMode {
    /// Only the alpha counts: painted black on a light bar and white on a dark one.
    #[default]
    Mono,
    /// Drawn as is on either bar.
    Color,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StageSpec {
    from: f64,
    frames: String,
    fps: Fps,
}

/// One frame rate, or one at the bottom and one at the top of the stage's load band.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(untagged)]
enum Fps {
    Steady(f64),
    Range([f64; 2]),
}

/// A checked manifest: the stages are in order and every number is in range.
#[derive(Debug, PartialEq)]
struct Plan {
    title: String,
    ink: InkMode,
    stages: Vec<PlannedStage>,
}

#[derive(Debug, PartialEq)]
struct PlannedStage {
    from: f64,
    /// Relative to the skin folder; holds only plain names.
    frames: PathBuf,
    interval: (f64, f64),
}

/// Parses and checks `skin.toml`; `id` names the skin when the manifest doesn't.
fn plan(text: &str, id: &str) -> Result<Plan, LoadSkinError> {
    let manifest: Manifest = toml::from_str(text).map_err(|e| bad!("{MANIFEST}: {}", e.message()))?;
    if manifest.stages.is_empty() {
        return Err(bad!("{MANIFEST} has no [[stage]]"));
    }
    if manifest.stages.len() > MAX_STAGES {
        return Err(bad!("{} stages, at most {MAX_STAGES}", manifest.stages.len()));
    }
    let mut previous = None;
    let mut stages = Vec::with_capacity(manifest.stages.len());
    for (index, spec) in manifest.stages.into_iter().enumerate() {
        let number = index + 1;
        match previous {
            None if spec.from != 0.0 => return Err(bad!("stage 1 begins at {}, not 0", spec.from)),
            Some(before) if !(spec.from > before && spec.from < 1.0) => {
                return Err(bad!(
                    "stage {number} begins at {}: after {before} and below 1",
                    spec.from
                ));
            }
            _ => {}
        }
        previous = Some(spec.from);
        let (low, high) = match spec.fps {
            Fps::Steady(fps) => (fps, fps),
            Fps::Range([low, high]) => (low, high),
        };
        if ![low, high].iter().all(|fps| *fps > 0.0 && *fps <= MAX_FPS) {
            return Err(bad!("stage {number}: fps must be above 0 and at most {MAX_FPS}"));
        }
        stages.push(PlannedStage {
            from: spec.from,
            frames: inner_path(&spec.frames)
                .ok_or_else(|| bad!("stage {number}: frames must be a folder in the skin"))?,
            interval: (1.0 / low, 1.0 / high),
        });
    }
    let title = manifest
        .name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    Ok(Plan {
        title: title.unwrap_or_else(|| id.to_owned()),
        ink: manifest.ink,
        stages,
    })
}

/// Whether `text` is a valid `skin.toml`, for tests of manifests written elsewhere.
#[cfg(test)]
pub fn check_manifest(text: &str) -> Result<(), LoadSkinError> {
    plan(text, "test").map(drop)
}

/// `relative` as a path that can't leave the folder it is joined to: no root, no `..`.
fn inner_path(relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative);
    let plain = path
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    (plain && path.components().any(|c| matches!(c, Component::Normal(_)))).then(|| path.to_owned())
}

/// Loads the skin in folder `dir`, named `id`.
fn load(dir: &Path, id: &str) -> Result<StagedSkin, LoadSkinError> {
    let root = dir.canonicalize()?;
    let manifest = root.join(MANIFEST);
    if fs::metadata(&manifest)?.len() > MAX_MANIFEST_BYTES {
        return Err(bad!("{MANIFEST} is over {} KB", MAX_MANIFEST_BYTES / 1024));
    }
    let plan = plan(&fs::read_to_string(&manifest)?, id)?;

    let mut images = Vec::with_capacity(plan.stages.len());
    let mut total = 0;
    for stage in &plan.stages {
        let files = frame_files(&root, &stage.frames)?;
        total += files.len();
        if total > MAX_FRAMES {
            return Err(bad!("over {MAX_FRAMES} frames in all"));
        }
        let loaded: Vec<_> = files.iter().map(|file| open_frame(file)).collect::<Result<_, _>>()?;
        images.push(loaded);
    }

    let first = images[0][0].size();
    let width = (CANVAS_HEIGHT * first.width / first.height)
        .round()
        .clamp(1.0, BIRD_ITEM_WIDTH);
    let size = (width, CANVAS_HEIGHT);
    let stages = plan
        .stages
        .iter()
        .zip(images)
        .map(|(stage, loop_images)| {
            let (dark, light) = match plan.ink {
                InkMode::Mono => (
                    loop_images
                        .iter()
                        .map(|image| render(image, size, Some(Ink::Dark)))
                        .collect(),
                    loop_images
                        .iter()
                        .map(|image| render(image, size, Some(Ink::Light)))
                        .collect(),
                ),
                InkMode::Color => {
                    let frames: Vec<_> = loop_images.iter().map(|image| render(image, size, None)).collect();
                    (frames.clone(), frames)
                }
            };
            Stage::new(stage.from, stage.interval, dark, light)
        })
        .collect();
    Ok(StagedSkin::new(plan.title, size, stages))
}

/// The PNGs in `relative` inside `root`, in natural name order.
fn frame_files(root: &Path, relative: &Path) -> Result<Vec<PathBuf>, LoadSkinError> {
    let shown = relative.display();
    let folder = root
        .join(relative)
        .canonicalize()
        .map_err(|_| bad!("no folder {shown}"))?;
    if !folder.starts_with(root) || !folder.is_dir() {
        return Err(bad!("{shown} is not a folder in the skin"));
    }
    let mut files: Vec<(String, PathBuf)> = fs::read_dir(&folder)?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let png = Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
            png.then(|| (name, entry.path()))
        })
        .collect();
    if files.is_empty() {
        return Err(bad!("no PNG frames in {shown}"));
    }
    files.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    files
        .into_iter()
        .map(|(name, path)| {
            let path = path.canonicalize()?;
            if !path.starts_with(root) {
                return Err(bad!("{shown}/{name} points outside the skin"));
            }
            if fs::metadata(&path)?.len() > MAX_FRAME_BYTES {
                return Err(bad!("{shown}/{name} is over {} MB", MAX_FRAME_BYTES / 1024 / 1024));
            }
            Ok(path)
        })
        .collect()
}

/// Decodes one frame and checks its pixel size.
fn open_frame(path: &Path) -> Result<Retained<NSImage>, LoadSkinError> {
    let name = path.file_name().map_or_else(Default::default, |n| n.to_string_lossy());
    // Decode the bytes that were checked, so the file can't change in between, and only PNGs:
    // AppKit sniffs the content, and would hand a renamed TIFF or JPEG to other decoders.
    let bytes = fs::read(path)?;
    if !bytes.starts_with(PNG_SIGNATURE) {
        return Err(bad!("{name} is not a PNG"));
    }
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes))
        .ok_or_else(|| bad!("{name} is not a readable PNG"))?;
    let reps = image.representations();
    if reps.is_empty() {
        return Err(bad!("{name} is not a readable PNG"));
    }
    let too_big = reps
        .iter()
        .any(|rep| rep.pixelsWide() > MAX_FRAME_PIXELS || rep.pixelsHigh() > MAX_FRAME_PIXELS);
    if too_big {
        return Err(bad!("{name} is over {MAX_FRAME_PIXELS}×{MAX_FRAME_PIXELS} px"));
    }
    let size = image.size();
    if size.width <= 0.0 || size.height <= 0.0 {
        return Err(bad!("{name} is empty"));
    }
    Ok(image)
}

/// Draws `image` fitted into a canvas of `size` points; with an ink, only its alpha is kept and
/// painted in that ink's color.
fn render(image: &NSImage, (width, height): (f64, f64), ink: Option<Ink>) -> Retained<NSImage> {
    let canvas = NSSize::new(width, height);
    let fit = fitted(image.size(), canvas);
    let whole = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    autoreleasepool(|_| {
        draw_bitmap(canvas, PIXEL_SCALE, || match ink {
            Some(ink) => {
                // Paint the ink, then keep it only where the frame has alpha.
                ink.color().setFill();
                NSBezierPath::fillRect(fit);
                image.drawInRect_fromRect_operation_fraction(fit, whole, NSCompositingOperation::DestinationIn, 1.0);
            }
            None => image.drawInRect_fromRect_operation_fraction(fit, whole, NSCompositingOperation::SourceOver, 1.0),
        })
    })
}

/// The largest rect with the aspect of `image`, centered in `canvas`.
fn fitted(image: NSSize, canvas: NSSize) -> NSRect {
    let scale = (canvas.width / image.width).min(canvas.height / image.height);
    let size = NSSize::new(image.width * scale, image.height * scale);
    let origin = NSPoint::new((canvas.width - size.width) / 2.0, (canvas.height - size.height) / 2.0);
    NSRect::new(origin, size)
}

/// Orders names the way people number frames: `frame_2` before `frame_10`.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut a = a.chars().peekable();
    let mut b = b.chars().peekable();
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let left = take_number(&mut a);
                let right = take_number(&mut b);
                // Compare by value: strip leading zeros, then the longer digit run is larger.
                let (left, right) = (left.trim_start_matches('0'), right.trim_start_matches('0'));
                let order = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

fn take_number(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut digits = String::new();
    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
        digits.push(digit);
    }
    digits
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frameless skin with the phoenix's bands, for the stage logic.
    fn bands() -> StagedSkin {
        let stage = |from, interval| Stage::new(from, interval, Vec::new(), Vec::new());
        StagedSkin::new(
            "bands".to_owned(),
            (28.0, 18.0),
            vec![
                stage(0.0, (0.25, 0.25)),
                stage(0.08, (0.18, 0.12)),
                stage(0.25, (0.14, 0.09)),
                stage(0.60, (0.09, 0.07)),
            ],
        )
    }

    #[test]
    fn stages_follow_load_with_hysteresis() {
        let skin = bands();
        for (load, current, want) in [
            (0.0, 0, 0),
            (0.09, 0, 0),
            (0.12, 0, 1),
            (0.06, 1, 1),
            (0.04, 1, 0),
            (0.9, 0, 3),
            (0.58, 3, 3),
            (0.5, 3, 2),
            (0.03, 3, 0),
            (f64::NAN, 2, 2),
            (0.0, 7, 0),
        ] {
            assert_eq!(skin.stage_for(load, current), want, "load {load} from stage {current}");
        }
    }

    #[test]
    fn frame_interval_speeds_up_across_the_band() {
        let skin = bands();
        assert!(skin.frame_interval(2, 0.6) < skin.frame_interval(2, 0.25));
        assert_eq!(skin.frame_interval(3, 1.0), Duration::from_secs_f64(0.07));
        assert_eq!(skin.frame_interval(0, 0.0), Duration::from_secs_f64(0.25));
        assert_eq!(skin.frame_interval(1, 0.08), Duration::from_secs_f64(0.18));
    }

    #[test]
    fn plan_reads_a_manifest() {
        let text = r#"
            ink = "color"

            [[stage]]
            from = 0
            frames = "idle"
            fps = 2

            [[stage]]
            from = 0.5
            frames = "./run/fast"
            fps = [4, 8]
        "#;
        let plan = plan(text, "cat").expect("a valid manifest");
        assert_eq!(plan.title, "cat");
        assert_eq!(plan.ink, InkMode::Color);
        assert_eq!(
            plan.stages,
            [
                PlannedStage {
                    from: 0.0,
                    frames: PathBuf::from("idle"),
                    interval: (0.5, 0.5)
                },
                PlannedStage {
                    from: 0.5,
                    frames: PathBuf::from("./run/fast"),
                    interval: (0.25, 0.125)
                },
            ]
        );
    }

    #[test]
    fn plan_rejects_bad_manifests() {
        let stage = |from: &str, frames: &str, fps: &str| {
            format!("[[stage]]\nfrom = {from}\nframes = \"{frames}\"\nfps = {fps}\n")
        };
        for (text, why) in [
            (String::new(), "no stages"),
            (stage("0.1", "a", "2"), "first stage above 0"),
            (stage("0", "a", "2") + &stage("0", "b", "2"), "stages out of order"),
            (stage("0", "a", "2") + &stage("1.0", "b", "2"), "stage at full load"),
            (stage("0", "../elsewhere", "2"), "frames outside the skin"),
            (stage("0", "/tmp", "2"), "absolute frames"),
            (stage("0", ".", "2"), "frames at the skin root"),
            (stage("0", "a", "0"), "zero fps"),
            (stage("0", "a", "[2, 90]"), "too fast"),
            (stage("0", "a", "2") + "colour = 1\n", "unknown key"),
            (format!("ink = \"neon\"\n{}", stage("0", "a", "2")), "unknown ink"),
            (
                (0..9).map(|i| stage(&format!("0.{i}"), "a", "2")).collect(),
                "too many stages",
            ),
        ] {
            assert!(plan(&text, "x").is_err(), "{why}: {text}");
        }
    }

    #[test]
    fn natural_order_counts_numbers() {
        let mut names = ["frame_10.png", "frame_2.png", "Frame_1.png", "frame_02b.png", "a.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            ["a.png", "Frame_1.png", "frame_2.png", "frame_02b.png", "frame_10.png"]
        );
    }
}
