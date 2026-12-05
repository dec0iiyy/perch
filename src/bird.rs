//! The menu-bar bird: pre-rendered template images for the perched pose and the flap cycle.
//!
//! Every frame is drawn once with `NSBezierPath` into a [`CANVAS_WIDTH`] x [`CANVAS_HEIGHT`]
//! point template image, so an animation tick only swaps which image is shown.

use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAffineTransformNSAppKitAdditions, NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor,
    NSCompositingOperation, NSGraphicsContext, NSImage, NSImageInterpolation, NSLineCapStyle, NSLineJoinStyle,
};
use objc2_foundation::{NSAffineTransform, NSDictionary, NSPoint, NSRect, NSSize};

/// Image width in points.
const CANVAS_WIDTH: f64 = 24.0;
/// Size of every frame in points, width × height.
pub const BIRD_SIZE: (f64, f64) = (CANVAS_WIDTH, CANVAS_HEIGHT);
/// Image height in points; the menu bar is 22 pt high, so this leaves a little air.
const CANVAS_HEIGHT: f64 = 18.0;

/// Centre of the oval body in flight, in canvas points.
const BODY_CENTER: (f64, f64) = (10.5, 8.5);
/// Body oval width and height.
const BODY_SIZE: (f64, f64) = (12.5, 7.0);
/// Head circle centre and radius, relative to [`BODY_CENTER`].
const HEAD_OFFSET: (f64, f64) = (6.3, 2.4);
const HEAD_RADIUS: f64 = 3.3;
/// Eye centre relative to the head centre, and the radius of the punched-out hole.
const EYE_OFFSET: (f64, f64) = (0.9, 0.7);
const EYE_RADIUS: f64 = 0.85;
/// Length of the beak beyond the head, and its half height at the base.
const BEAK_LENGTH: f64 = 3.4;
const BEAK_HALF_HEIGHT: f64 = 1.0;
/// Wing root relative to [`BODY_CENTER`].
const SHOULDER_OFFSET: (f64, f64) = (0.8, 1.6);
/// Full wing length from shoulder to tip.
const WING_LENGTH: f64 = 9.0;
/// Width of the transparent outline that separates the wing from the body.
const WING_OUTLINE_WIDTH: f64 = 0.75;
/// Wings raised higher than this clear the body, so they need no outline and stay joined
/// to the back as one silhouette.
const RAISED_WING_DEG: f64 = 30.0;

/// Body tilt of the perched pose, head raised, in degrees.
const PERCH_TILT_DEG: f64 = 18.0;
/// Centre of the body when perched.
const PERCH_BODY_CENTER: (f64, f64) = (10.5, 8.6);
/// Height of the branch line and its thickness.
const BRANCH_Y: f64 = 2.0;
const BRANCH_WIDTH: f64 = 1.3;

/// One flap frame: wing angle above the horizontal (negative = below), how much of the wing
/// length is visible (foreshortening mid-stroke), and the vertical body bob.
#[derive(Debug, Clone, Copy)]
struct FlapPose {
    wing_deg: f64,
    wing_reach: f64,
    bob: f64,
}

/// The flap cycle: wings up, sweep down, back up; the body rises on the down-stroke.
const FLAP_CYCLE: [FlapPose; 8] = [
    FlapPose {
        wing_deg: 72.0,
        wing_reach: 1.0,
        bob: -0.5,
    },
    FlapPose {
        wing_deg: 45.0,
        wing_reach: 0.9,
        bob: 0.0,
    },
    FlapPose {
        wing_deg: 12.0,
        wing_reach: 0.75,
        bob: 0.5,
    },
    FlapPose {
        wing_deg: -30.0,
        wing_reach: 0.85,
        bob: 1.0,
    },
    FlapPose {
        wing_deg: -52.0,
        wing_reach: 0.85,
        bob: 1.0,
    },
    FlapPose {
        wing_deg: -30.0,
        wing_reach: 0.85,
        bob: 0.5,
    },
    FlapPose {
        wing_deg: 12.0,
        wing_reach: 0.75,
        bob: 0.0,
    },
    FlapPose {
        wing_deg: 45.0,
        wing_reach: 0.9,
        bob: -0.5,
    },
];

/// Below this CPU ratio the bird sits on its branch.
const IDLE_THRESHOLD: f64 = 0.04;
/// Frame interval at the slowest flapping speed, just above idle.
const SLOWEST_INTERVAL: f64 = 0.25;
/// Frame interval the curve approaches under full load: ~12 fps. On macOS 26 every frame costs
/// a status-item snapshot sent to the menu bar (~0.7 % CPU per frame per second), so the cap is
/// what keeps a busy Mac from paying for its own monitor.
const FASTEST_INTERVAL: f64 = 0.08;
/// Load at which [`SLOWEST_INTERVAL`] applies exactly.
const SLOW_LOAD: f64 = 0.05;
/// Decay rate of the interval curve: ~0.15 s at 20 % load, ~0.1 s at 40 %, near the floor at 70 %.
const SPEEDUP: f64 = 6.0;

/// Scale of the debug contact sheet written by [`dump_frames`].
const SHEET_SCALE: f64 = 8.0;
/// Gap between frames on the contact sheet, in unscaled points.
const SHEET_GAP: f64 = 2.0;

/// Color the bird is drawn in, matching the menu bar it sits on.
///
/// Frames are plain images in a fixed color, not template images: AppKit re-tints a template on
/// every snapshot, which made each frame ~30 % more expensive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    /// Black, for a light menu bar.
    Dark,
    /// White, for a dark menu bar.
    Light,
}

impl Ink {
    fn color(self) -> Retained<NSColor> {
        match self {
            Self::Dark => NSColor::blackColor(),
            Self::Light => NSColor::whiteColor(),
        }
    }
}

/// One full set of frames in one ink.
#[derive(Debug)]
struct Frames {
    perched: Retained<NSImage>,
    flaps: Vec<Retained<NSImage>>,
}

impl Frames {
    fn new(ink: Ink) -> Self {
        let color = ink.color();
        let flaps = FLAP_CYCLE
            .iter()
            .map(|&pose| render(&color, || draw_flying(pose)))
            .collect();
        Self {
            perched: render(&color, draw_perched),
            flaps,
        }
    }
}

/// Pre-rendered bird frames for the status item, in both inks.
#[derive(Debug)]
pub struct Bird {
    dark: Frames,
    light: Frames,
    ink: Ink,
}

impl Bird {
    /// Pre-renders every frame in both inks. Main thread only.
    pub fn new(_mtm: MainThreadMarker) -> Self {
        Self {
            dark: Frames::new(Ink::Dark),
            light: Frames::new(Ink::Light),
            ink: Ink::Dark,
        }
    }

    fn frames_ref(&self) -> &Frames {
        match self.ink {
            Ink::Dark => &self.dark,
            Ink::Light => &self.light,
        }
    }

    /// Switches the ink; returns whether it changed.
    pub fn set_ink(&mut self, ink: Ink) -> bool {
        std::mem::replace(&mut self.ink, ink) != ink
    }

    /// Idle pose: perched on a branch, wings folded.
    pub fn perched(&self) -> &NSImage {
        &self.frames_ref().perched
    }

    /// The flap cycle in the current ink, in playing order.
    pub fn flaps(&self) -> &[Retained<NSImage>] {
        &self.frames_ref().flaps
    }

    /// How long each flap frame should stay for a CPU load ratio in 0.0..=1.0;
    /// None below the idle threshold (~4%), which means "show perched, stop animating".
    ///
    /// About 0.25 s at 5 % load, 0.1 s at 20 %, and the 0.035 s floor from ~70 % up.
    pub fn frame_interval(cpu_ratio: f64) -> Option<Duration> {
        if cpu_ratio.is_nan() || cpu_ratio < IDLE_THRESHOLD {
            return None;
        }
        let load = cpu_ratio.min(1.0);
        let decay = (-SPEEDUP * (load - SLOW_LOAD)).exp();
        let seconds = FASTEST_INTERVAL + (SLOWEST_INTERVAL - FASTEST_INTERVAL) * decay;
        Some(Duration::from_secs_f64(seconds.min(SLOWEST_INTERVAL)))
    }

    /// Every frame in display order: perched first, then the flap cycle.
    fn frames(&self) -> impl Iterator<Item = &NSImage> {
        let set = self.frames_ref();
        std::iter::once(&*set.perched).chain(set.flaps.iter().map(|image| &**image))
    }
}

/// Debug helper: writes every frame as PNG into `dir` (`perched.png`, `flap_0.png`..),
/// plus sheet.png: all frames side by side, scaled ~8x, black on a white background,
/// so a human can eyeball the art.
///
/// # Errors
///
/// Returns an error when `dir` cannot be created or written, or when AppKit fails to encode
/// a frame as PNG.
///
/// # Panics
///
/// Panics when called off the main thread.
pub fn dump_frames(dir: &Path) -> io::Result<()> {
    let mtm = MainThreadMarker::new().expect("dump_frames draws with AppKit on the main thread");
    let bird = Bird::new(mtm);
    fs::create_dir_all(dir)?;

    fs::write(dir.join("perched.png"), png_bytes(bird.perched())?)?;
    for (index, frame) in bird.frames_ref().flaps.iter().enumerate() {
        fs::write(dir.join(format!("flap_{index}.png")), png_bytes(frame)?)?;
    }
    fs::write(dir.join("sheet.png"), png_bytes(&contact_sheet(&bird))?)
}

/// Draws all frames side by side at [`SHEET_SCALE`], black on white, without smoothing.
fn contact_sheet(bird: &Bird) -> Retained<NSImage> {
    let count = bird.frames().count() as f64;
    let cell = (CANVAS_WIDTH + SHEET_GAP) * SHEET_SCALE;
    let size = NSSize::new(cell * count, CANVAS_HEIGHT * SHEET_SCALE);
    let sheet = NSImage::initWithSize(NSImage::alloc(), size);
    with_focus(&sheet, || {
        NSColor::whiteColor().setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, 0.0), size));
        if let Some(context) = NSGraphicsContext::currentContext() {
            context.setImageInterpolation(NSImageInterpolation::None);
        }
        for (index, frame) in bird.frames().enumerate() {
            let origin = NSPoint::new(index as f64 * cell, 0.0);
            let rect = NSRect::new(
                origin,
                NSSize::new(CANVAS_WIDTH * SHEET_SCALE, CANVAS_HEIGHT * SHEET_SCALE),
            );
            frame.drawInRect(rect);
        }
    });
    sheet
}

/// Encodes an image's bitmap as PNG.
fn png_bytes(image: &NSImage) -> io::Result<Vec<u8>> {
    let encode_error = || io::Error::other("AppKit could not encode the frame as PNG");
    let tiff = image.TIFFRepresentation().ok_or_else(encode_error)?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff).ok_or_else(encode_error)?;
    // SAFETY: an empty dictionary trivially has keys and values of the expected types.
    let png = unsafe { bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
        .ok_or_else(encode_error)?;
    Ok(png.to_vec())
}

/// Renders `draw` in `color` into a new image of the canvas size.
fn render(color: &NSColor, draw: impl FnOnce()) -> Retained<NSImage> {
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(CANVAS_WIDTH, CANVAS_HEIGHT));
    with_focus(&image, || {
        color.setFill();
        color.setStroke();
        draw();
    });
    image
}

/// Runs `draw` with `image` as the current drawing destination.
#[allow(deprecated)] // lockFocus is the simplest way to pre-render a small bitmap once.
fn with_focus(image: &NSImage, draw: impl FnOnce()) {
    image.lockFocus();
    draw();
    image.unlockFocus();
}

/// Draws the bird in flight with the wing at `pose`.
fn draw_flying(pose: FlapPose) {
    let center = (BODY_CENTER.0, BODY_CENTER.1 + pose.bob);
    with_transform(&translation(center), || {
        draw_body();
        draw_wing(pose.wing_deg, pose.wing_reach);
    });
}

/// Draws the bird sitting on a branch, wing folded along the body.
fn draw_perched() {
    let branch = NSBezierPath::bezierPath();
    branch.moveToPoint(NSPoint::new(0.5, BRANCH_Y));
    branch.lineToPoint(NSPoint::new(CANVAS_WIDTH - 0.5, BRANCH_Y));
    // A short twig pointing back-down, so the line reads as a branch.
    branch.moveToPoint(NSPoint::new(5.0, BRANCH_Y));
    branch.lineToPoint(NSPoint::new(2.5, BRANCH_Y - 1.6));
    branch.setLineWidth(BRANCH_WIDTH);
    branch.setLineCapStyle(NSLineCapStyle::Round);
    branch.stroke();

    let legs = NSBezierPath::bezierPath();
    for x in [9.6, 12.2] {
        legs.moveToPoint(NSPoint::new(x, 5.6));
        legs.lineToPoint(NSPoint::new(x - 0.4, BRANCH_Y));
    }
    legs.setLineWidth(1.0);
    legs.stroke();

    let pose = translation(PERCH_BODY_CENTER);
    pose.rotateByDegrees(PERCH_TILT_DEG);
    with_transform(&pose, || {
        draw_body();
        draw_wing(-8.0, 0.85);
    });
}

/// Draws tail, body, head, beak and the punched-out eye around the origin.
fn draw_body() {
    let (half_w, half_h) = (BODY_SIZE.0 / 2.0, BODY_SIZE.1 / 2.0);
    oval((0.0, 0.0), half_w, half_h).fill();

    let tail = NSBezierPath::bezierPath();
    tail.moveToPoint(NSPoint::new(-half_w + 2.0, 1.6));
    tail.lineToPoint(NSPoint::new(-half_w - 4.2, 3.0));
    tail.lineToPoint(NSPoint::new(-half_w - 3.2, 1.2));
    tail.lineToPoint(NSPoint::new(-half_w - 4.0, -0.4));
    tail.lineToPoint(NSPoint::new(-half_w + 2.0, -1.2));
    tail.closePath();
    tail.fill();

    let head = HEAD_OFFSET;
    oval(head, HEAD_RADIUS, HEAD_RADIUS).fill();

    let beak_base = head.0 + HEAD_RADIUS - 0.6;
    let beak = NSBezierPath::bezierPath();
    beak.moveToPoint(NSPoint::new(beak_base, head.1 + BEAK_HALF_HEIGHT));
    beak.lineToPoint(NSPoint::new(beak_base + BEAK_LENGTH, head.1 - 0.2));
    beak.lineToPoint(NSPoint::new(beak_base, head.1 - BEAK_HALF_HEIGHT));
    beak.closePath();
    beak.fill();

    let eye = (head.0 + EYE_OFFSET.0, head.1 + EYE_OFFSET.1);
    with_compositing(NSCompositingOperation::Clear, || {
        oval(eye, EYE_RADIUS, EYE_RADIUS).fill();
    });
}

/// Draws the wing from the shoulder, `angle_deg` above the backward horizontal, with a
/// transparent outline so it stays readable where it overlaps the body.
fn draw_wing(angle_deg: f64, reach: f64) {
    let wing = wing_path(angle_deg, reach);
    if angle_deg <= RAISED_WING_DEG {
        with_compositing(NSCompositingOperation::Clear, || {
            wing.setLineWidth(WING_OUTLINE_WIDTH * 2.0);
            wing.setLineJoinStyle(NSLineJoinStyle::Round);
            wing.stroke();
        });
    }
    wing.fill();
}

/// Builds the wing outline: a leaf pointing backwards (-x) with feather notches on the
/// trailing edge, rotated to `angle_deg` and moved to the shoulder.
fn wing_path(angle_deg: f64, reach: f64) -> Retained<NSBezierPath> {
    let length = WING_LENGTH * reach;
    let path = NSBezierPath::bezierPath();
    // Leading edge on +y, root at the origin, tip at -length.
    path.moveToPoint(NSPoint::new(1.0, 1.2));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(-length, 0.6),
        NSPoint::new(-length * 0.35, 3.2),
        NSPoint::new(-length * 0.8, 2.4),
    );
    // Trailing edge, two feather notches.
    path.lineToPoint(NSPoint::new(-length * 0.78, -1.0));
    path.lineToPoint(NSPoint::new(-length * 0.72, -0.2));
    path.lineToPoint(NSPoint::new(-length * 0.52, -2.0));
    path.lineToPoint(NSPoint::new(-length * 0.47, -0.8));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(1.0, -1.4),
        NSPoint::new(-length * 0.25, -2.4),
        NSPoint::new(-0.5, -2.2),
    );
    path.closePath();

    // NSAffineTransform applies the last call first: mirror, then rotate, then move.
    let transform = translation(SHOULDER_OFFSET);
    // Seen from the side, the leading edge faces forward: up-stroke wings rotate clockwise
    // from the backward horizontal, down-stroke wings counter-clockwise and mirrored.
    transform.rotateByDegrees(-angle_deg);
    if angle_deg < 0.0 {
        transform.scaleXBy_yBy(1.0, -1.0);
    }
    path.transformUsingAffineTransform(&transform);
    path
}

/// An oval path centred on `center`.
fn oval(center: (f64, f64), half_width: f64, half_height: f64) -> Retained<NSBezierPath> {
    let origin = NSPoint::new(center.0 - half_width, center.1 - half_height);
    let size = NSSize::new(half_width * 2.0, half_height * 2.0);
    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(origin, size))
}

/// A transform that moves the origin to `offset`.
fn translation(offset: (f64, f64)) -> Retained<NSAffineTransform> {
    let transform = NSAffineTransform::transform();
    transform.translateXBy_yBy(offset.0, offset.1);
    transform
}

/// Runs `draw` with `transform` concatenated onto the current context.
fn with_transform(transform: &NSAffineTransform, draw: impl FnOnce()) {
    let context = NSGraphicsContext::currentContext();
    if let Some(context) = &context {
        context.saveGraphicsState();
    }
    transform.concat();
    draw();
    if let Some(context) = &context {
        context.restoreGraphicsState();
    }
}

/// Runs `draw` with `operation` as the compositing mode, then restores the previous mode.
fn with_compositing(operation: NSCompositingOperation, draw: impl FnOnce()) {
    let Some(context) = NSGraphicsContext::currentContext() else {
        return;
    };
    let previous = context.compositingOperation();
    context.setCompositingOperation(operation);
    draw();
    context.setCompositingOperation(previous);
}
