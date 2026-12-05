//! The phoenix skin: an ember egg that hatches into a fiery bird as the CPU heats up.
//!
//! Each [`Stage`] is a short loop drawn once with `NSBezierPath` into pre-colored 2× bitmaps of
//! [`PHOENIX_SIZE`] points, in both inks, so an animation tick only swaps which image is shown.
//! The fire keeps its colors on either menu bar; the ink only decides what keeps the silhouette
//! legible: a thin dark outline on a light bar, a soft warm glow on a dark one.

use std::f64::consts::TAU;
use std::fs;
use std::io;
use std::path::Path;
use std::ptr;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSImageInterpolation, NSLineCapStyle, NSLineJoinStyle,
};
use objc2_foundation::{NSAffineTransform, NSCopying, NSDictionary, NSPoint, NSRect, NSSize};

use crate::bird::Ink;

/// Size of every frame in points, width × height.
pub const PHOENIX_SIZE: (f64, f64) = (28.0, 18.0);
/// Pixels per point of the pre-rendered frames.
const PIXEL_SCALE: f64 = 2.0;

/// How the phoenix looks at a given CPU load, from idle to flat out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Idle: a glowing ember egg in a nest of ashes.
    Egg,
    /// Light load: the egg rocks and cracks, light and sparks leak out.
    Hatching,
    /// Medium load: the phoenix flies, its tail streaming behind.
    Flight,
    /// High load: the phoenix is fully ablaze and leaves a trail of sparks.
    Blaze,
}

/// Every stage, in order of rising load.
const STAGES: [Stage; 4] = [Stage::Egg, Stage::Hatching, Stage::Flight, Stage::Blaze];
/// Load ratios where the next stage begins: Hatching, Flight, Blaze.
const THRESHOLDS: [f64; 3] = [0.08, 0.25, 0.60];
/// How far past a threshold the load must go before the stage changes, either way.
const HYSTERESIS: f64 = 0.03;

impl Stage {
    /// Stage for CPU load 0.0..=1.0, with hysteresis around the thresholds so it doesn't flicker.
    #[cfg_attr(not(test), expect(dead_code, reason = "wired into app.rs later"))]
    pub fn for_cpu(cpu: f64, current: Stage) -> Stage {
        if cpu.is_nan() {
            return current;
        }
        let raised = Self::without_hysteresis(cpu - HYSTERESIS);
        let lowered = Self::without_hysteresis(cpu + HYSTERESIS);
        if raised.index() > current.index() {
            raised
        } else if lowered.index() < current.index() {
            lowered
        } else {
            current
        }
    }

    fn without_hysteresis(cpu: f64) -> Stage {
        let passed = THRESHOLDS.iter().filter(|&&threshold| cpu >= threshold).count();
        STAGES[passed]
    }

    fn index(self) -> usize {
        self as usize
    }

    fn name(self) -> &'static str {
        match self {
            Self::Egg => "egg",
            Self::Hatching => "hatching",
            Self::Flight => "flight",
            Self::Blaze => "blaze",
        }
    }

    fn frame_count(self) -> usize {
        match self {
            Self::Egg => 6,
            Self::Hatching | Self::Flight | Self::Blaze => 8,
        }
    }
}

/// The egg's pulse period is slow and steady, whatever the load.
const EGG_INTERVAL: f64 = 0.25;
/// Rocking speed of the hatching egg at the bottom and top of its load band.
const HATCHING_INTERVAL: (f64, f64) = (0.18, 0.12);
/// Flap speed across the flight band.
const FLIGHT_INTERVAL: (f64, f64) = (0.14, 0.09);
/// Flap speed across the blaze band; the end is the floor.
const BLAZE_INTERVAL: (f64, f64) = (0.09, 0.07);

/// One full set of frames in one ink, indexed by [`Stage`].
#[derive(Debug)]
struct Frames([Vec<Retained<NSImage>>; 4]);

impl Frames {
    fn new(ink: Ink) -> Self {
        Self(STAGES.map(|stage| {
            (0..stage.frame_count())
                .map(|frame| render(ink, &scene(stage, frame)))
                .collect()
        }))
    }
}

/// Pre-rendered phoenix frames for the status item: every stage in both inks.
#[derive(Debug)]
pub struct Phoenix {
    dark: Frames,
    light: Frames,
    ink: Ink,
}

impl Phoenix {
    /// Pre-renders every frame in both inks. Main thread only.
    pub fn new(_mtm: MainThreadMarker) -> Self {
        Self {
            dark: Frames::new(Ink::Dark),
            light: Frames::new(Ink::Light),
            ink: Ink::Dark,
        }
    }

    /// Switches the ink; returns true when the ink changed.
    #[expect(dead_code, reason = "wired into app.rs later")]
    pub fn set_ink(&mut self, ink: Ink) -> bool {
        std::mem::replace(&mut self.ink, ink) != ink
    }

    fn frames_for(&self, ink: Ink, stage: Stage) -> &[Retained<NSImage>] {
        let set = match ink {
            Ink::Dark => &self.dark,
            Ink::Light => &self.light,
        };
        &set.0[stage.index()]
    }

    /// The loop for `stage` in the current ink, in playing order.
    #[expect(dead_code, reason = "wired into app.rs later")]
    pub fn frames(&self, stage: Stage) -> &[Retained<NSImage>] {
        self.frames_for(self.ink, stage)
    }

    /// A still picture (the egg) for displays that can't show the animation.
    #[expect(dead_code, reason = "wired into app.rs later")]
    pub fn still(&self) -> &NSImage {
        &self.frames_for(self.ink, Stage::Egg)[0]
    }

    /// Frame time for a stage at this load: the egg pulses slowly (~0.25 s), flight speeds up
    /// with load, blaze is fastest (floor 0.07 s).
    #[cfg_attr(not(test), expect(dead_code, reason = "wired into app.rs later"))]
    pub fn frame_interval(stage: Stage, cpu: f64) -> Duration {
        let load = if cpu.is_nan() { 0.0 } else { cpu.clamp(0.0, 1.0) };
        let seconds = match stage {
            Stage::Egg => EGG_INTERVAL,
            Stage::Hatching => across(load, 0.0, THRESHOLDS[1], HATCHING_INTERVAL),
            Stage::Flight => across(load, THRESHOLDS[1], THRESHOLDS[2], FLIGHT_INTERVAL),
            Stage::Blaze => across(load, THRESHOLDS[2], 1.0, BLAZE_INTERVAL),
        };
        Duration::from_secs_f64(seconds)
    }
}

/// Interpolates `(from, to)` by where `load` sits in `low..=high`, clamped to the band.
fn across(load: f64, low: f64, high: f64, (from, to): (f64, f64)) -> f64 {
    let t = ((load - low) / (high - low)).clamp(0.0, 1.0);
    from + (to - from) * t
}

// ---------------------------------------------------------------------------------------------
// Palette

type Rgb = (f64, f64, f64);

const DEEP_RED: Rgb = (0.55, 0.06, 0.03);
const RED: Rgb = (0.86, 0.16, 0.04);
const FLAME: Rgb = (0.96, 0.32, 0.04);
const ORANGE: Rgb = (1.0, 0.50, 0.06);
const AMBER: Rgb = (1.0, 0.70, 0.12);
const YELLOW: Rgb = (1.0, 0.88, 0.32);
const WHITE_HOT: Rgb = (1.0, 0.98, 0.86);
const ASH: Rgb = (0.44, 0.40, 0.38);
const ASH_LIGHT: Rgb = (0.64, 0.60, 0.57);
/// Outline on a light menu bar, and the eye: a burnt, almost black red.
const SOOT: Rgb = (0.20, 0.04, 0.02);

/// Width of the outline (light bar) around the silhouette; half of it shows outside the fill.
const OUTLINE_WIDTH: f64 = 1.1;
/// Width and strength of the glow (dark bar) around the silhouette.
const GLOW_WIDTH: f64 = 1.6;
const GLOW_ALPHA: f64 = 0.35;

// ---------------------------------------------------------------------------------------------
// Scenes: a frame is a list of colored paths, drawn later in one ink.

#[derive(Debug, Clone, Copy)]
enum Paint {
    Fill,
    Stroke(f64),
}

#[derive(Debug)]
struct Shape {
    path: Retained<NSBezierPath>,
    color: Rgb,
    alpha: f64,
    paint: Paint,
    /// Part of the silhouette: gets the ink's outline or glow.
    silhouette: bool,
}

#[derive(Debug, Default)]
struct Scene {
    shapes: Vec<Shape>,
}

impl Scene {
    /// A filled part of the silhouette.
    fn body(&mut self, path: Retained<NSBezierPath>, color: Rgb) {
        self.push(path, color, 1.0, Paint::Fill, true);
    }

    /// A filled detail inside the silhouette, or a soft halo: no outline.
    fn detail(&mut self, path: Retained<NSBezierPath>, color: Rgb, alpha: f64) {
        self.push(path, color, alpha, Paint::Fill, false);
    }

    fn push(&mut self, path: Retained<NSBezierPath>, color: Rgb, alpha: f64, paint: Paint, silhouette: bool) {
        self.shapes.push(Shape {
            path,
            color,
            alpha,
            paint,
            silhouette,
        });
    }

    /// Moves every path drawn so far by `transform`.
    fn transform(&self, transform: &NSAffineTransform) {
        for shape in &self.shapes {
            shape.path.transformUsingAffineTransform(transform);
        }
    }

    fn append(&mut self, other: Scene) {
        self.shapes.extend(other.shapes);
    }

    /// Draws the silhouette's outline or glow first, then every shape in order on top.
    fn draw(&self, ink: Ink) {
        let (edge, edge_alpha, edge_width) = match ink {
            Ink::Dark => (SOOT, 0.9, OUTLINE_WIDTH),
            Ink::Light => (ORANGE, GLOW_ALPHA, GLOW_WIDTH),
        };
        for shape in self.shapes.iter().filter(|shape| shape.silhouette) {
            let width = match shape.paint {
                Paint::Fill => edge_width,
                Paint::Stroke(width) => width + edge_width,
            };
            color(edge, edge_alpha * shape.alpha).setStroke();
            shape.path.setLineWidth(width);
            shape.path.setLineJoinStyle(NSLineJoinStyle::Round);
            shape.path.setLineCapStyle(NSLineCapStyle::Round);
            shape.path.stroke();
        }
        for shape in &self.shapes {
            let ink = color(shape.color, shape.alpha);
            match shape.paint {
                Paint::Fill => {
                    ink.setFill();
                    shape.path.fill();
                }
                Paint::Stroke(width) => {
                    ink.setStroke();
                    shape.path.setLineWidth(width);
                    shape.path.setLineJoinStyle(NSLineJoinStyle::Round);
                    shape.path.setLineCapStyle(NSLineCapStyle::Round);
                    shape.path.stroke();
                }
            }
        }
    }
}

fn color((red, green, blue): Rgb, alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, alpha)
}

/// Builds frame `frame` of `stage`.
fn scene(stage: Stage, frame: usize) -> Scene {
    let phase = frame as f64 / stage.frame_count() as f64;
    match stage {
        Stage::Egg => egg_scene(phase),
        Stage::Hatching => hatching_scene(frame, phase),
        Stage::Flight => phoenix_scene(frame, phase, false),
        Stage::Blaze => phoenix_scene(frame, phase, true),
    }
}

// ---------------------------------------------------------------------------------------------
// Egg and hatching

/// Centre of the egg, and its half width and half height.
const EGG_CENTER: (f64, f64) = (14.0, 8.6);
const EGG_HALF: (f64, f64) = (4.3, 5.9);
/// Point the hatching egg rocks around: where it touches the nest.
const ROCK_PIVOT: (f64, f64) = (14.0, 2.8);
/// Rocking angle of each hatching frame, in degrees (positive leans left).
const ROCK_DEG: [f64; 8] = [0.0, 7.0, 11.0, 7.0, 0.0, -7.0, -11.0, -7.0];

fn egg_scene(phase: f64) -> Scene {
    // 0 → 1 → 0 over the loop.
    let pulse = (1.0 - (phase * TAU).cos()) / 2.0;
    let mut scene = Scene::default();
    let (cx, cy) = EGG_CENTER;
    let (hw, hh) = EGG_HALF;

    scene.detail(egg_path(cx, cy, hw + 1.6, hh + 1.4), ORANGE, 0.10 + 0.16 * pulse);
    scene.body(egg_path(cx, cy, hw, hh), RED);
    let glow = 0.82 + 0.18 * pulse;
    scene.detail(egg_path(cx, cy - 0.5, hw * 0.78 * glow, hh * 0.74 * glow), ORANGE, 1.0);
    scene.detail(egg_path(cx, cy - 0.9, hw * 0.52 * glow, hh * 0.5 * glow), AMBER, 1.0);
    scene.detail(egg_path(cx, cy - 1.2, hw * 0.3 * glow, hh * 0.3 * glow), YELLOW, 1.0);
    scene.detail(
        oval((cx, cy - 1.3), 0.9 * glow, 1.1 * glow),
        WHITE_HOT,
        0.4 + 0.6 * pulse,
    );
    // A glint on the shell that brightens and fades against the pulse.
    let glint = tilted_oval((cx - 2.2, cy + 3.2), 0.55, 1.2, 30.0);
    scene.detail(glint, WHITE_HOT, 0.25 + 0.55 * (1.0 - pulse));

    nest(&mut scene, phase);
    scene
}

fn hatching_scene(frame: usize, phase: f64) -> Scene {
    let mut egg = Scene::default();
    let (cx, cy) = EGG_CENTER;
    let (hw, hh) = EGG_HALF;
    let flicker = (1.0 - (phase * TAU * 2.0).cos()) / 2.0;

    egg.detail(egg_path(cx, cy, hw + 1.8, hh + 1.6), ORANGE, 0.12 + 0.12 * flicker);
    egg.body(egg_path(cx, cy, hw, hh), DEEP_RED);
    egg.detail(egg_path(cx, cy - 0.4, hw * 0.8, hh * 0.78), RED, 1.0);
    egg.detail(egg_path(cx, cy - 1.0, hw * 0.45, hh * 0.42), FLAME, 1.0);

    let crack = polyline(&[
        (9.9, 8.8),
        (11.3, 10.4),
        (12.5, 8.6),
        (14.0, 10.6),
        (15.4, 8.4),
        (16.8, 10.2),
        (18.2, 9.0),
    ]);
    crack.appendBezierPath(&polyline(&[(14.4, 14.3), (13.6, 12.7), (14.7, 11.6), (14.0, 10.6)]));
    crack.appendBezierPath(&polyline(&[(11.3, 10.4), (11.0, 12.0)]));
    egg.push(crack.copy(), ORANGE, 0.55 + 0.3 * flicker, Paint::Stroke(2.2), false);
    egg.push(crack.copy(), YELLOW, 1.0, Paint::Stroke(0.9), false);
    egg.push(crack, WHITE_HOT, 1.0, Paint::Stroke(0.4), false);

    let rock = translation(ROCK_PIVOT);
    rock.rotateByDegrees(ROCK_DEG[frame % ROCK_DEG.len()]);
    rock.translateXBy_yBy(-ROCK_PIVOT.0, -ROCK_PIVOT.1);
    egg.transform(&rock);

    let mut scene = Scene::default();
    scene.append(egg);
    // Sparks escape upwards from the crack.
    for (index, &(x, drift)) in [(11.0, -1.6), (14.5, 0.6), (17.0, 1.8)].iter().enumerate() {
        let t = (phase + index as f64 / 3.0).fract();
        let center = (x + drift * t, 11.0 + 6.5 * t);
        spark(&mut scene, center, 0.9 * (1.0 - t) + 0.35, 1.0 - t.powi(3));
    }
    nest(&mut scene, phase);
    scene
}

/// The front rim of a nest of ashes, with a few embers that glow in turn.
fn nest(scene: &mut Scene, phase: f64) {
    let twigs = NSBezierPath::bezierPath();
    for (from, to) in [
        ((7.5, 4.0), (4.6, 5.6)),
        ((20.5, 4.0), (23.6, 5.4)),
        ((9.5, 2.0), (6.2, 2.6)),
    ] {
        twigs.moveToPoint(point(from));
        twigs.lineToPoint(point(to));
    }
    scene.push(twigs, ASH, 1.0, Paint::Stroke(0.9), true);

    let rim = NSBezierPath::bezierPath();
    rim.moveToPoint(NSPoint::new(6.2, 4.8));
    rim.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(14.0, 0.5),
        NSPoint::new(6.4, 1.6),
        NSPoint::new(10.0, 0.5),
    );
    rim.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(21.8, 4.8),
        NSPoint::new(18.0, 0.5),
        NSPoint::new(21.6, 1.6),
    );
    rim.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(14.0, 3.6),
        NSPoint::new(19.5, 3.9),
        NSPoint::new(16.8, 3.6),
    );
    rim.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(6.2, 4.8),
        NSPoint::new(11.2, 3.6),
        NSPoint::new(8.5, 3.9),
    );
    rim.closePath();
    scene.body(rim, ASH);

    for &(x, y) in &[(9.0, 3.0), (12.6, 1.6), (16.4, 2.2), (19.4, 3.2)] {
        scene.detail(oval((x, y), 0.55, 0.4), ASH_LIGHT, 1.0);
    }
    for (index, &(x, y)) in [(11.0, 2.4), (14.6, 2.6), (18.0, 2.0)].iter().enumerate() {
        let glow = (((phase + index as f64 / 3.0) * TAU).cos() + 1.0) / 2.0;
        scene.detail(oval((x, y), 0.6, 0.5), ORANGE, 0.35 + 0.65 * glow);
    }
}

// ---------------------------------------------------------------------------------------------
// The bird in flight

/// One flap frame: wing angle above the backward horizontal (negative = below), how much of
/// the wing is visible, and the vertical body bob.
#[derive(Debug, Clone, Copy)]
struct FlapPose {
    wing_deg: f64,
    wing_reach: f64,
    bob: f64,
}

const fn pose(wing_deg: f64, wing_reach: f64, bob: f64) -> FlapPose {
    FlapPose {
        wing_deg,
        wing_reach,
        bob,
    }
}

/// Wings up, sweep down, back up; the body rises on the down-stroke.
const FLAP_CYCLE: [FlapPose; 8] = [
    pose(70.0, 1.0, -0.5),
    pose(45.0, 0.92, 0.0),
    pose(14.0, 0.8, 0.5),
    pose(-25.0, 0.85, 1.0),
    pose(-48.0, 0.85, 1.0),
    pose(-25.0, 0.85, 0.5),
    pose(14.0, 0.8, 0.0),
    pose(45.0, 0.92, -0.5),
];

/// Body centre in flight, and further right when ablaze to leave room for the spark trail.
const FLIGHT_CENTER: (f64, f64) = (15.2, 7.6);
const BLAZE_CENTER: (f64, f64) = (17.0, 7.4);
/// Wing root relative to the body centre.
const SHOULDER: (f64, f64) = (0.4, 1.0);
const WING_LENGTH: f64 = 8.6;
/// Wings raised higher than this clear the body and need no separating edge.
const RAISED_WING_DEG: f64 = 30.0;

fn phoenix_scene(frame: usize, phase: f64, blaze: bool) -> Scene {
    let pose = FLAP_CYCLE[frame % FLAP_CYCLE.len()];
    let wave = phase * TAU;
    let mut bird = Scene::default();

    if blaze {
        bird.detail(oval((-1.0, 0.8), 8.0, 5.2), ORANGE, 0.13);
        bird.detail(oval((0.0, 0.6), 5.4, 3.6), AMBER, 0.16);
    }

    // Three long tail feathers streaming back, each ending in a small flame.
    let tail_length = if blaze { 10.0 } else { 10.5 };
    for (index, color) in [RED, FLAME, RED].into_iter().enumerate() {
        let k = index as f64;
        let sway = (wave + k * 1.3).sin();
        let start = (-2.6, 0.5 - 0.6 * k);
        let end = (-2.6 - tail_length + 1.4 * k, 2.2 - 2.0 * k + 0.7 * sway);
        let path = ribbon(
            start,
            (start.0 - tail_length * 0.35, start.1 - 0.4 + 0.3 * sway),
            (end.0 + tail_length * 0.3, end.1 - 1.2 * sway),
            end,
            if index == 1 { 1.5 } else { 1.2 },
        );
        bird.body(path, color);
        let size = if blaze { 1.2 } else { 0.9 };
        let tip = flame_path(end, size, size * 2.4 + 0.4 * (wave * 2.0 + k).sin(), 0.5);
        rotate_around(&tip, end, 100.0 - 15.0 * sway);
        bird.body(tip, if blaze { YELLOW } else { ORANGE });
    }

    if blaze {
        // Flames licking up from the back, blown backwards by the flight.
        for (index, &(x, y)) in [(-2.8, 1.4), (-0.8, 1.9), (1.2, 1.9)].iter().enumerate() {
            let k = index as f64;
            let height = 3.0 + 0.9 * (wave * 2.0 + k * 2.1).sin();
            bird.body(flame_path((x, y), 1.8, height, -1.6), FLAME);
            bird.detail(flame_path((x + 0.1, y + 0.1), 0.9, height * 0.6, -1.0), YELLOW, 1.0);
        }
    }

    bird.body(oval((0.0, 0.0), 4.3, 2.3), if blaze { AMBER } else { ORANGE });
    bird.detail(oval((0.6, -0.7), 3.0, 1.1), if blaze { YELLOW } else { AMBER }, 1.0);
    if blaze {
        bird.detail(oval((1.4, -0.6), 1.1, 0.5), WHITE_HOT, 1.0);
    }

    // Head with a flickering two-tongue crest.
    let head = (4.4, 1.6);
    let crest_height = 2.4 + 0.4 * (wave * 2.0).sin();
    bird.body(flame_path((3.4, 2.6), 1.3, crest_height, -2.0), RED);
    bird.body(flame_path((4.3, 3.0), 1.1, crest_height * 0.75, -1.3), FLAME);
    bird.body(oval(head, 2.0, 2.0), if blaze { AMBER } else { ORANGE });
    bird.detail(oval((5.0, 1.3), 1.2, 1.1), if blaze { YELLOW } else { AMBER }, 1.0);
    bird.body(polygon(&[(5.9, 2.3), (8.3, 1.3), (5.9, 0.7)]), YELLOW);
    bird.detail(oval((5.0, 2.1), 0.5, 0.5), SOOT, 1.0);

    // The near wing.
    let length = if blaze { WING_LENGTH * 1.08 } else { WING_LENGTH } * pose.wing_reach;
    let wing = wing_path(length);
    let inner = wing_path(length * 0.5);
    let core = wing_path(length * 0.24);
    for path in [&wing, &inner, &core] {
        place_wing(path, pose.wing_deg);
    }
    if pose.wing_deg <= RAISED_WING_DEG {
        bird.push(wing.copy(), SOOT, 0.75, Paint::Stroke(0.8), false);
    }
    bird.body(wing, if blaze { ORANGE } else { FLAME });
    bird.detail(inner, if blaze { YELLOW } else { AMBER }, 1.0);
    bird.detail(core, YELLOW, 1.0);

    let center = if blaze { BLAZE_CENTER } else { FLIGHT_CENTER };
    bird.transform(&translation((center.0, center.1 + pose.bob)));

    let mut scene = Scene::default();
    if blaze {
        spark_trail(&mut scene, phase, center.1 + pose.bob);
    }
    scene.append(bird);
    scene
}

/// Sparks shed behind the blazing bird: each drifts back and up, shrinks and fades, and the
/// loop wraps so the trail flows without a seam.
fn spark_trail(scene: &mut Scene, phase: f64, height: f64) {
    const SPARKS: [(f64, f64); 7] = [
        (0.0, 1.2),
        (0.15, -2.6),
        (0.29, 3.0),
        (0.43, -0.8),
        (0.57, 4.0),
        (0.71, -3.4),
        (0.86, 2.0),
    ];
    for (offset, lift) in SPARKS {
        let t = (phase + offset).fract();
        let x = 7.5 - 8.5 * t;
        let y = height + lift + 1.2 * t + 0.4 * ((t + offset) * TAU * 2.0).sin();
        spark(scene, (x, y), 0.95 * (1.0 - t) + 0.3, 1.0 - t.powi(2));
    }
}

/// A round spark that cools from white-hot through yellow to red as it fades.
fn spark(scene: &mut Scene, center: (f64, f64), radius: f64, alpha: f64) {
    let hue = if alpha > 0.75 {
        YELLOW
    } else if alpha > 0.4 {
        ORANGE
    } else {
        RED
    };
    scene.push(oval(center, radius, radius), hue, alpha, Paint::Fill, true);
    if alpha > 0.6 {
        scene.detail(oval(center, radius * 0.45, radius * 0.45), WHITE_HOT, alpha);
    }
}

/// A flame-feathered wing pointing backwards (-x) from its root at the origin: a curved leading
/// edge and three flame tongues on the trailing edge.
fn wing_path(length: f64) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(1.0, 1.0));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(-length, 1.6),
        NSPoint::new(-length * 0.3, 3.2),
        NSPoint::new(-length * 0.75, 2.9),
    );
    let tongues = [(-0.68, 0.1), (-0.86, -1.5), (-0.46, -0.7), (-0.6, -2.7), (-0.26, -1.3)];
    for pair in tongues.chunks(2) {
        let (notch_x, notch_y) = pair[0];
        let notch = NSPoint::new(length * notch_x, notch_y);
        path.curveToPoint_controlPoint1_controlPoint2(
            notch,
            NSPoint::new(length * (notch_x - 0.12), notch_y + 0.6),
            NSPoint::new(length * (notch_x - 0.04), notch_y + 0.2),
        );
        if let Some(&(tip_x, tip_y)) = pair.get(1) {
            path.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(length * tip_x, tip_y),
                NSPoint::new(length * (notch_x - 0.06), notch_y - 0.6),
                NSPoint::new(length * (tip_x + 0.06), tip_y + 0.5),
            );
        }
    }
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(1.0, -0.9),
        NSPoint::new(-length * 0.12, -1.8),
        NSPoint::new(-0.4, -1.6),
    );
    path.closePath();
    path
}

/// Moves a wing built by [`wing_path`] to the shoulder at `angle_deg` above the backward
/// horizontal; down-stroke wings are mirrored so the leading edge keeps facing forward.
fn place_wing(path: &NSBezierPath, angle_deg: f64) {
    // NSAffineTransform applies the last call first: mirror, then rotate, then move.
    let transform = translation(SHOULDER);
    transform.rotateByDegrees(-angle_deg);
    if angle_deg < 0.0 {
        transform.scaleXBy_yBy(1.0, -1.0);
    }
    path.transformUsingAffineTransform(&transform);
}

// ---------------------------------------------------------------------------------------------
// Path helpers

fn point((x, y): (f64, f64)) -> NSPoint {
    NSPoint::new(x, y)
}

/// An oval path centred on `center`.
fn oval(center: (f64, f64), half_width: f64, half_height: f64) -> Retained<NSBezierPath> {
    let origin = NSPoint::new(center.0 - half_width, center.1 - half_height);
    let size = NSSize::new(half_width * 2.0, half_height * 2.0);
    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(origin, size))
}

/// An oval rotated by `degrees` around its centre.
fn tilted_oval(center: (f64, f64), half_width: f64, half_height: f64, degrees: f64) -> Retained<NSBezierPath> {
    let path = oval(center, half_width, half_height);
    rotate_around(&path, center, degrees);
    path
}

/// An egg standing upright: widest a little below the middle, narrower on top.
fn egg_path(cx: f64, cy: f64, half_width: f64, half_height: f64) -> Retained<NSBezierPath> {
    const KAPPA: f64 = 0.55;
    let waist = cy - half_height * 0.15;
    let below = half_height * 0.85 * KAPPA;
    let above = half_height * 1.15 * KAPPA;
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(cx, cy - half_height));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(cx + half_width, waist),
        NSPoint::new(cx + half_width * KAPPA, cy - half_height),
        NSPoint::new(cx + half_width, waist - below),
    );
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(cx, cy + half_height),
        NSPoint::new(cx + half_width, waist + above),
        NSPoint::new(cx + half_width * KAPPA, cy + half_height),
    );
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(cx - half_width, waist),
        NSPoint::new(cx - half_width * KAPPA, cy + half_height),
        NSPoint::new(cx - half_width, waist + above),
    );
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(cx, cy - half_height),
        NSPoint::new(cx - half_width, waist - below),
        NSPoint::new(cx - half_width * KAPPA, cy - half_height),
    );
    path.closePath();
    path
}

/// A flame tongue rising from `base`: `width` wide at a rounded bottom, `height` tall, its tip
/// pushed sideways by `lean`.
fn flame_path(base: (f64, f64), width: f64, height: f64, lean: f64) -> Retained<NSBezierPath> {
    let (x, y) = base;
    let half = width / 2.0;
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(x - half, y));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(x + lean, y + height),
        NSPoint::new(x - half, y + height * 0.45),
        NSPoint::new(x + lean * 0.4 - half * 0.2, y + height * 0.7),
    );
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(x + half, y),
        NSPoint::new(x + lean * 0.5 + half * 0.3, y + height * 0.55),
        NSPoint::new(x + half, y + height * 0.3),
    );
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(x - half, y),
        NSPoint::new(x + half, y - width * 0.55),
        NSPoint::new(x - half, y - width * 0.55),
    );
    path.closePath();
    path
}

/// A feather that tapers from `width` at `start` to a point at `end`, along a cubic curve.
fn ribbon(
    start: (f64, f64),
    control1: (f64, f64),
    control2: (f64, f64),
    end: (f64, f64),
    width: f64,
) -> Retained<NSBezierPath> {
    let half = width / 2.0;
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(start.0, start.1 + half));
    path.curveToPoint_controlPoint1_controlPoint2(
        point(end),
        NSPoint::new(control1.0, control1.1 + half * 0.7),
        NSPoint::new(control2.0, control2.1 + half * 0.3),
    );
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(start.0, start.1 - half),
        NSPoint::new(control2.0, control2.1 - half * 0.3),
        NSPoint::new(control1.0, control1.1 - half * 0.7),
    );
    path.closePath();
    path
}

fn polyline(points: &[(f64, f64)]) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    if let Some((&first, rest)) = points.split_first() {
        path.moveToPoint(point(first));
        for &next in rest {
            path.lineToPoint(point(next));
        }
    }
    path
}

fn polygon(points: &[(f64, f64)]) -> Retained<NSBezierPath> {
    let path = polyline(points);
    path.closePath();
    path
}

/// Rotates `path` in place by `degrees` (counter-clockwise) around `center`.
fn rotate_around(path: &NSBezierPath, center: (f64, f64), degrees: f64) {
    let transform = translation(center);
    transform.rotateByDegrees(degrees);
    transform.translateXBy_yBy(-center.0, -center.1);
    path.transformUsingAffineTransform(&transform);
}

/// A transform that moves the origin to `offset`.
fn translation(offset: (f64, f64)) -> Retained<NSAffineTransform> {
    let transform = NSAffineTransform::transform();
    transform.translateXBy_yBy(offset.0, offset.1);
    transform
}

// ---------------------------------------------------------------------------------------------
// Rendering

/// Renders `scene` in `ink` into a new 2× image of [`PHOENIX_SIZE`].
fn render(ink: Ink, scene: &Scene) -> Retained<NSImage> {
    let (width, height) = PHOENIX_SIZE;
    draw_bitmap(NSSize::new(width, height), PIXEL_SCALE, || scene.draw(ink))
}

/// Runs `draw` into a fresh transparent bitmap of `size` points at `scale` pixels per point.
fn draw_bitmap(size: NSSize, scale: f64, draw: impl FnOnce()) -> Retained<NSImage> {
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
// Debug dump

/// Scale of the debug contact sheets written by [`dump_frames`].
const SHEET_SCALE: f64 = 8.0;
/// Gap between frames on a contact sheet, in unscaled points.
const SHEET_GAP: f64 = 2.0;
/// Menu-bar backgrounds the sheet rows are drawn on: light bar for the dark ink, and back.
const LIGHT_BAR: Rgb = (0.94, 0.94, 0.95);
const DARK_BAR: Rgb = (0.16, 0.16, 0.18);

/// Debug helper: writes every frame of every stage as PNG into
/// `<dir>/<stage>/<ink>/frame_N.png`, plus `<dir>/<stage>/sheet.png`: the loop scaled ~8×,
/// dark ink on a light bar above light ink on a dark bar, so a human can eyeball the art.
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
    let phoenix = Phoenix::new(mtm);
    for stage in STAGES {
        let stage_dir = dir.join(stage.name());
        for (ink, ink_name) in [(Ink::Dark, "dark"), (Ink::Light, "light")] {
            let ink_dir = stage_dir.join(ink_name);
            fs::create_dir_all(&ink_dir)?;
            for (index, frame) in phoenix.frames_for(ink, stage).iter().enumerate() {
                fs::write(ink_dir.join(format!("frame_{index}.png")), png_bytes(frame)?)?;
            }
        }
        fs::write(stage_dir.join("sheet.png"), png_bytes(&contact_sheet(&phoenix, stage))?)?;
    }
    Ok(())
}

/// Draws one stage's loop side by side at [`SHEET_SCALE`], one row per ink, without smoothing.
fn contact_sheet(phoenix: &Phoenix, stage: Stage) -> Retained<NSImage> {
    let (width, height) = PHOENIX_SIZE;
    let cell = (width + SHEET_GAP) * SHEET_SCALE;
    let row = (height + SHEET_GAP) * SHEET_SCALE;
    let size = NSSize::new(cell * stage.frame_count() as f64, row * 2.0);
    draw_bitmap(size, 1.0, || {
        if let Some(context) = NSGraphicsContext::currentContext() {
            context.setImageInterpolation(NSImageInterpolation::None);
        }
        for (row_index, (ink, bar)) in [(Ink::Light, DARK_BAR), (Ink::Dark, LIGHT_BAR)].into_iter().enumerate() {
            let y = row_index as f64 * row;
            color(bar, 1.0).setFill();
            NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, y), NSSize::new(size.width, row)));
            for (index, frame) in phoenix.frames_for(ink, stage).iter().enumerate() {
                let origin = NSPoint::new(index as f64 * cell + SHEET_GAP * SHEET_SCALE / 2.0, y + SHEET_GAP * 4.0);
                frame.drawInRect(NSRect::new(
                    origin,
                    NSSize::new(width * SHEET_SCALE, height * SHEET_SCALE),
                ));
            }
        }
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_follow_load_with_hysteresis() {
        assert_eq!(Stage::for_cpu(0.0, Stage::Egg), Stage::Egg);
        assert_eq!(Stage::for_cpu(0.09, Stage::Egg), Stage::Egg);
        assert_eq!(Stage::for_cpu(0.12, Stage::Egg), Stage::Hatching);
        assert_eq!(Stage::for_cpu(0.06, Stage::Hatching), Stage::Hatching);
        assert_eq!(Stage::for_cpu(0.04, Stage::Hatching), Stage::Egg);
        assert_eq!(Stage::for_cpu(0.9, Stage::Egg), Stage::Blaze);
        assert_eq!(Stage::for_cpu(0.58, Stage::Blaze), Stage::Blaze);
        assert_eq!(Stage::for_cpu(0.5, Stage::Blaze), Stage::Flight);
        assert_eq!(Stage::for_cpu(0.03, Stage::Blaze), Stage::Egg);
        assert_eq!(Stage::for_cpu(f64::NAN, Stage::Flight), Stage::Flight);
    }

    #[test]
    fn frame_interval_speeds_up_with_load() {
        let flight_slow = Phoenix::frame_interval(Stage::Flight, 0.25);
        let flight_fast = Phoenix::frame_interval(Stage::Flight, 0.6);
        assert!(flight_fast < flight_slow);
        assert_eq!(
            Phoenix::frame_interval(Stage::Blaze, 1.0),
            Duration::from_secs_f64(0.07)
        );
        assert_eq!(Phoenix::frame_interval(Stage::Egg, 0.0), Duration::from_secs_f64(0.25));
    }
}
