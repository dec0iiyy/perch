//! The menu-bar bird: pre-rendered template images for the perched pose and the flap cycle.
//!
//! Every frame is drawn once with `NSBezierPath` into a [`CANVAS_WIDTH`] x [`CANVAS_HEIGHT`]
//! point template image, so an animation tick only swaps which image is shown.

use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use objc2::rc::{Retained, autoreleasepool};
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

/// Ruffled: puffed-up body and head.
const PUFFED_BODY_SIZE: (f64, f64) = (13.6, 9.0);
const PUFFED_HEAD_RADIUS: f64 = 3.6;
/// The puffed body sits a little lower so the head tuft stays on the canvas.
const PUFFED_PERCH_BODY_CENTER: (f64, f64) = (10.5, 8.0);
/// Where the feather spikes stand on the body and the head, in degrees counter-clockwise from +x.
const BACK_SPIKES_DEG: [f64; 3] = [108.0, 132.0, 156.0];
const HEAD_SPIKES_DEG: [f64; 2] = [72.0, 108.0];
/// Spike length beyond the edge, half the angle its base covers, and how far its tip leans back.
const SPIKE_LENGTH: f64 = 2.0;
const SPIKE_HALF_BASE_DEG: f64 = 9.0;
const SPIKE_LEAN_DEG: f64 = 8.0;

/// Sleepy: a flatter perched pose with the head sunk into the shoulders.
const SLEEPY_TILT_DEG: f64 = 2.0;
const TUCKED_HEAD_OFFSET: (f64, f64) = (4.8, 0.8);
/// The sleeping bird fluffs up a little.
const SLEEPY_BODY_SIZE: (f64, f64) = (12.5, 7.8);
/// Width of the arc drawn for a shut eye.
const SHUT_EYE_WIDTH: f64 = 0.8;
/// The "z" floating above the sleeping head: bottom-left corner, size, stroke width.
const SNORE_ORIGIN: (f64, f64) = (18.6, 13.2);
const SNORE_SIZE: f64 = 3.2;
const SNORE_WIDTH: f64 = 0.9;

/// Hot: sweat drop centre relative to the head centre, and its radius.
const SWEAT_OFFSET: (f64, f64) = (-3.4, 3.3);
const SWEAT_RADIUS: f64 = 1.15;
/// Width of the transparent halo around the sweat drop and the bolt.
const HALO_WIDTH: f64 = 0.6;

/// Charging: the cable's height at both ends and the control height of its sag, and its width.
const CABLE_END_Y: f64 = 2.8;
const CABLE_SAG_Y: f64 = 1.4;
const CABLE_WIDTH: f64 = 1.0;
/// Where the cable ends, inside the bolt.
const CABLE_END_X: f64 = 19.8;
/// Lightning bolt outline and where it stands, under the beak.
const BOLT: [(f64, f64); 7] = [
    (3.0, 9.0),
    (0.0, 4.0),
    (2.2, 4.0),
    (1.2, 0.0),
    (5.0, 5.4),
    (2.8, 5.4),
    (4.6, 9.0),
];
const BOLT_ORIGIN: (f64, f64) = (18.0, 0.2);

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
    /// Both inks, in the order the frames are stored.
    const ALL: [Self; 2] = [Self::Dark, Self::Light];

    pub(crate) fn color(self) -> Retained<NSColor> {
        match self {
            Self::Dark => NSColor::blackColor(),
            Self::Light => NSColor::whiteColor(),
        }
    }
}

/// The bird's mood: which variant of the art the frames show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    /// The everyday bird.
    Calm,
    /// CPU very hot: panting with the beak open, a sweat drop by the head.
    Hot,
    /// Memory pressure: puffed up, feathers sticking out of the back and head.
    Ruffled,
    /// On the power adapter: perched on a cable with a lightning bolt.
    Charging,
    /// Night and idle: head tucked in, eye shut.
    Sleepy,
}

impl Mood {
    /// Every mood, in the order the frames are stored.
    pub const ALL: [Self; 5] = [Self::Calm, Self::Hot, Self::Ruffled, Self::Charging, Self::Sleepy];

    /// Lowercase name, used for the folders written by [`dump_frames`].
    fn name(self) -> &'static str {
        match self {
            Self::Calm => "calm",
            Self::Hot => "hot",
            Self::Ruffled => "ruffled",
            Self::Charging => "charging",
            Self::Sleepy => "sleepy",
        }
    }

    /// How the bird is drawn in this mood, `perched` or in flight.
    fn look(self, perched: bool) -> Look {
        let calm = Look {
            body: BODY_SIZE,
            head_offset: HEAD_OFFSET,
            head_radius: HEAD_RADIUS,
            beak_open: false,
            eye_shut: false,
            ruffled: false,
            sweat: false,
        };
        match self {
            Self::Calm | Self::Charging => calm,
            Self::Hot => Look {
                beak_open: true,
                sweat: true,
                ..calm
            },
            Self::Ruffled => Look {
                body: PUFFED_BODY_SIZE,
                head_radius: PUFFED_HEAD_RADIUS,
                ruffled: true,
                ..calm
            },
            Self::Sleepy if perched => Look {
                body: SLEEPY_BODY_SIZE,
                head_offset: TUCKED_HEAD_OFFSET,
                eye_shut: true,
                ..calm
            },
            Self::Sleepy => Look { eye_shut: true, ..calm },
        }
    }
}

/// Shape details that differ between moods.
#[derive(Debug, Clone, Copy)]
struct Look {
    /// Body oval width and height.
    body: (f64, f64),
    /// Head centre relative to the body centre.
    head_offset: (f64, f64),
    head_radius: f64,
    /// Panting: the beak is drawn as two parted halves.
    beak_open: bool,
    /// The eye is a short arc instead of a round hole.
    eye_shut: bool,
    /// Feather spikes on the back and the top of the head.
    ruffled: bool,
    /// A drop of sweat flies off the forehead.
    sweat: bool,
}

/// One full set of frames in one mood and one ink.
#[derive(Debug)]
struct Frames {
    perched: Retained<NSImage>,
    flaps: Vec<Retained<NSImage>>,
}

impl Frames {
    fn new(mood: Mood, ink: Ink) -> Self {
        let color = ink.color();
        let flaps = FLAP_CYCLE
            .iter()
            .map(|&pose| render(&color, || draw_flying(mood.look(false), pose)))
            .collect();
        Self {
            perched: render(&color, || draw_perched(mood)),
            flaps,
        }
    }
}

/// Pre-rendered bird frames for the status item, in every mood and both inks.
#[derive(Debug)]
pub struct Bird {
    /// Indexed by mood, then by ink, in [`Mood::ALL`] and [`Ink::ALL`] order.
    sets: [[Frames; 2]; Mood::ALL.len()],
    mood: Mood,
    ink: Ink,
}

impl Bird {
    /// Pre-renders every frame in every mood and both inks. Main thread only.
    pub fn new(_mtm: MainThreadMarker) -> Self {
        Self {
            sets: Mood::ALL.map(|mood| Ink::ALL.map(|ink| Frames::new(mood, ink))),
            mood: Mood::Calm,
            ink: Ink::Dark,
        }
    }

    fn frames_ref(&self) -> &Frames {
        &self.sets[self.mood as usize][self.ink as usize]
    }

    /// Switches the ink; returns whether it changed.
    pub fn set_ink(&mut self, ink: Ink) -> bool {
        std::mem::replace(&mut self.ink, ink) != ink
    }

    /// Switches the mood. Returns true when the mood changed (the caller then replays the frames).
    pub fn set_mood(&mut self, mood: Mood) -> bool {
        std::mem::replace(&mut self.mood, mood) != mood
    }

    /// Idle pose in the current mood and ink: perched, wings folded.
    pub fn perched(&self) -> &NSImage {
        &self.frames_ref().perched
    }

    /// The flap cycle in the current mood and ink, in playing order.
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

/// Debug helper: writes every frame of every mood as PNG into `dir/<mood>/` (`perched.png`,
/// `flap_0.png`..), plus `sheet.png` there: all frames side by side, scaled ~8x, black on a
/// white background, so a human can eyeball the art.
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
    let mut bird = Bird::new(mtm);
    for mood in Mood::ALL {
        bird.set_mood(mood);
        let dir = dir.join(mood.name());
        fs::create_dir_all(&dir)?;

        fs::write(dir.join("perched.png"), png_bytes(bird.perched())?)?;
        for (index, frame) in bird.flaps().iter().enumerate() {
            fs::write(dir.join(format!("flap_{index}.png")), png_bytes(frame)?)?;
        }
        fs::write(dir.join("sheet.png"), png_bytes(&contact_sheet(&bird))?)?;
    }
    Ok(())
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
pub(crate) fn png_bytes(image: &NSImage) -> io::Result<Vec<u8>> {
    let encode_error = || io::Error::other("AppKit could not encode the frame as PNG");
    let tiff = image.TIFFRepresentation().ok_or_else(encode_error)?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff).ok_or_else(encode_error)?;
    // SAFETY: an empty dictionary trivially has keys and values of the expected types.
    let png = unsafe { bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
        .ok_or_else(encode_error)?;
    Ok(png.to_vec())
}

/// Renders `draw` in `color` into a new image of the canvas size.
/// Drains its own pool, so a frame's drawing temporaries are gone before the next is drawn.
fn render(color: &NSColor, draw: impl FnOnce()) -> Retained<NSImage> {
    autoreleasepool(|_| {
        let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(CANVAS_WIDTH, CANVAS_HEIGHT));
        with_focus(&image, || {
            color.setFill();
            color.setStroke();
            draw();
        });
        image
    })
}

/// Runs `draw` with `image` as the current drawing destination.
#[allow(deprecated)] // lockFocus is the simplest way to pre-render a small bitmap once.
fn with_focus(image: &NSImage, draw: impl FnOnce()) {
    image.lockFocus();
    draw();
    image.unlockFocus();
}

/// Draws the bird in flight with the wing at `pose`.
fn draw_flying(look: Look, pose: FlapPose) {
    let center = (BODY_CENTER.0, BODY_CENTER.1 + pose.bob);
    with_transform(&translation(center), || {
        draw_body(look);
        draw_wing(pose.wing_deg, pose.wing_reach);
        if look.sweat {
            draw_sweat(look);
        }
    });
}

/// Draws the bird sitting on its perch in `mood`, wing folded along the body.
fn draw_perched(mood: Mood) {
    if mood == Mood::Charging {
        draw_cable();
    } else {
        draw_branch();
    }

    let legs = NSBezierPath::bezierPath();
    for x in [9.6, 12.2] {
        legs.moveToPoint(NSPoint::new(x, 5.6));
        legs.lineToPoint(NSPoint::new(x - 0.4, BRANCH_Y));
    }
    legs.setLineWidth(1.0);
    legs.stroke();

    let look = mood.look(true);
    let (center, tilt) = match mood {
        Mood::Ruffled => (PUFFED_PERCH_BODY_CENTER, PERCH_TILT_DEG),
        Mood::Sleepy => (PERCH_BODY_CENTER, SLEEPY_TILT_DEG),
        Mood::Calm | Mood::Hot | Mood::Charging => (PERCH_BODY_CENTER, PERCH_TILT_DEG),
    };
    let pose = translation(center);
    pose.rotateByDegrees(tilt);
    with_transform(&pose, || {
        draw_body(look);
        draw_wing(-8.0, 0.85);
        if look.sweat {
            draw_sweat(look);
        }
    });
    if mood == Mood::Sleepy {
        draw_snore();
    }
}

/// A small "z" above the sleeping head.
fn draw_snore() {
    let (x, y) = SNORE_ORIGIN;
    let snore = NSBezierPath::bezierPath();
    snore.moveToPoint(NSPoint::new(x, y + SNORE_SIZE));
    snore.lineToPoint(NSPoint::new(x + SNORE_SIZE, y + SNORE_SIZE));
    snore.lineToPoint(NSPoint::new(x, y));
    snore.lineToPoint(NSPoint::new(x + SNORE_SIZE, y));
    snore.setLineWidth(SNORE_WIDTH);
    snore.setLineJoinStyle(NSLineJoinStyle::Miter);
    snore.setLineCapStyle(NSLineCapStyle::Butt);
    snore.stroke();
}

/// The branch: a line across the canvas with a short twig.
fn draw_branch() {
    let branch = NSBezierPath::bezierPath();
    branch.moveToPoint(NSPoint::new(0.5, BRANCH_Y));
    branch.lineToPoint(NSPoint::new(CANVAS_WIDTH - 0.5, BRANCH_Y));
    // A short twig pointing back-down, so the line reads as a branch.
    branch.moveToPoint(NSPoint::new(5.0, BRANCH_Y));
    branch.lineToPoint(NSPoint::new(2.5, BRANCH_Y - 1.6));
    branch.setLineWidth(BRANCH_WIDTH);
    branch.setLineCapStyle(NSLineCapStyle::Round);
    branch.stroke();
}

/// The charging perch: a thin, slightly sagging cable with a lightning bolt under the beak.
fn draw_cable() {
    let cable = NSBezierPath::bezierPath();
    cable.moveToPoint(NSPoint::new(0.5, CABLE_END_Y));
    cable.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(CABLE_END_X, CABLE_END_Y),
        NSPoint::new(7.0, CABLE_SAG_Y),
        NSPoint::new(14.0, CABLE_SAG_Y),
    );
    cable.setLineWidth(CABLE_WIDTH);
    cable.setLineCapStyle(NSLineCapStyle::Round);
    cable.stroke();

    let bolt = polygon(&BOLT.map(|(x, y)| (x + BOLT_ORIGIN.0, y + BOLT_ORIGIN.1)));
    with_compositing(NSCompositingOperation::Clear, || {
        bolt.setLineWidth(HALO_WIDTH * 2.0);
        bolt.setLineJoinStyle(NSLineJoinStyle::Round);
        bolt.stroke();
    });
    bolt.fill();
}

/// A sweat drop flying back off the forehead, with a transparent halo so it never merges
/// with the wing or the body.
fn draw_sweat(look: Look) {
    let (head_x, head_y) = look.head_offset;
    let (x, y) = (head_x + SWEAT_OFFSET.0, head_y + SWEAT_OFFSET.1);
    let drop = oval((x, y), SWEAT_RADIUS, SWEAT_RADIUS);
    // The pointed end points straight up, a classic teardrop.
    let tip = polygon(&[
        (x - SWEAT_RADIUS * 0.9, y + SWEAT_RADIUS * 0.45),
        (x - SWEAT_RADIUS * 0.2, y + SWEAT_RADIUS * 2.3),
        (x + SWEAT_RADIUS * 0.9, y + SWEAT_RADIUS * 0.45),
    ]);
    drop.appendBezierPath(&tip);
    with_compositing(NSCompositingOperation::Clear, || {
        drop.setLineWidth(HALO_WIDTH * 2.0);
        drop.stroke();
        tip.setLineWidth(HALO_WIDTH * 2.0);
        tip.setLineJoinStyle(NSLineJoinStyle::Round);
        tip.stroke();
    });
    drop.fill();
}

/// Draws tail, body, head, beak and the punched-out eye around the origin.
fn draw_body(look: Look) {
    let (half_w, half_h) = (look.body.0 / 2.0, look.body.1 / 2.0);
    oval((0.0, 0.0), half_w, half_h).fill();
    if look.ruffled {
        for angle in BACK_SPIKES_DEG {
            spike((0.0, 0.0), (half_w, half_h), angle).fill();
        }
    }

    let tail = NSBezierPath::bezierPath();
    tail.moveToPoint(NSPoint::new(-half_w + 2.0, 1.6));
    tail.lineToPoint(NSPoint::new(-half_w - 4.2, 3.0));
    tail.lineToPoint(NSPoint::new(-half_w - 3.2, 1.2));
    tail.lineToPoint(NSPoint::new(-half_w - 4.0, -0.4));
    tail.lineToPoint(NSPoint::new(-half_w + 2.0, -1.2));
    tail.closePath();
    tail.fill();

    let head = look.head_offset;
    let radius = look.head_radius;
    oval(head, radius, radius).fill();
    if look.ruffled {
        for angle in HEAD_SPIKES_DEG {
            spike(head, (radius, radius), angle).fill();
        }
    }

    let beak_base = head.0 + radius - 0.6;
    let beak = if look.beak_open {
        // Upper and lower halves parted around the mouth corner.
        polygon(&[
            (beak_base, head.1 + BEAK_HALF_HEIGHT + 0.2),
            (beak_base + BEAK_LENGTH, head.1 + 0.5),
            (beak_base + 0.7, head.1 - 0.3),
            (beak_base + BEAK_LENGTH - 0.6, head.1 - 2.3),
            (beak_base - 0.2, head.1 - BEAK_HALF_HEIGHT - 0.4),
        ])
    } else {
        polygon(&[
            (beak_base, head.1 + BEAK_HALF_HEIGHT),
            (beak_base + BEAK_LENGTH, head.1 - 0.2),
            (beak_base, head.1 - BEAK_HALF_HEIGHT),
        ])
    };
    beak.fill();

    let eye = (head.0 + EYE_OFFSET.0, head.1 + EYE_OFFSET.1);
    with_compositing(NSCompositingOperation::Clear, || {
        if look.eye_shut {
            // A short downward arc: a closed, sleeping eye.
            let lid = NSBezierPath::bezierPath();
            lid.moveToPoint(NSPoint::new(eye.0 - 1.1, eye.1 + 0.2));
            lid.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(eye.0 + 1.1, eye.1 + 0.2),
                NSPoint::new(eye.0 - 0.6, eye.1 - 0.7),
                NSPoint::new(eye.0 + 0.6, eye.1 - 0.7),
            );
            lid.setLineWidth(SHUT_EYE_WIDTH);
            lid.setLineCapStyle(NSLineCapStyle::Round);
            lid.stroke();
        } else {
            oval(eye, EYE_RADIUS, EYE_RADIUS).fill();
        }
    });
}

/// A feather spike on the edge of the oval at `center` with half sizes `half`: based on the
/// edge around `angle_deg` (counter-clockwise from +x), leaning back towards the tail.
fn spike(center: (f64, f64), half: (f64, f64), angle_deg: f64) -> Retained<NSBezierPath> {
    let on_edge = |deg: f64, grow: f64| {
        let rad = deg.to_radians();
        (
            center.0 + (half.0 + grow) * rad.cos(),
            center.1 + (half.1 + grow) * rad.sin(),
        )
    };
    polygon(&[
        on_edge(angle_deg - SPIKE_HALF_BASE_DEG, -0.4),
        on_edge(angle_deg + SPIKE_LEAN_DEG, SPIKE_LENGTH),
        on_edge(angle_deg + SPIKE_HALF_BASE_DEG, -0.4),
    ])
}

/// A closed path through `points`.
fn polygon(points: &[(f64, f64)]) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    for (index, &(x, y)) in points.iter().enumerate() {
        let point = NSPoint::new(x, y);
        if index == 0 {
            path.moveToPoint(point);
        } else {
            path.lineToPoint(point);
        }
    }
    path.closePath();
    path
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
pub(crate) fn oval(center: (f64, f64), half_width: f64, half_height: f64) -> Retained<NSBezierPath> {
    let origin = NSPoint::new(center.0 - half_width, center.1 - half_height);
    let size = NSSize::new(half_width * 2.0, half_height * 2.0);
    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(origin, size))
}

/// A transform that moves the origin to `offset`.
pub(crate) fn translation(offset: (f64, f64)) -> Retained<NSAffineTransform> {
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
