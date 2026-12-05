//! Plays the bird's frames with Core Animation on a bare sublayer of the status bar button.
//!
//! On macOS 26+ every change to `NSStatusBarButton.image` (or any `NSView` in it) makes AppKit
//! snapshot the item for the menu bar: ~0.8 % CPU per frame per second. A keyframe animation on
//! a raw `CALayer` is played by the render server and never triggers that snapshot, so frames
//! cost our process nothing; changing the speed is one small commit. Technique from RunCat Neo
//! (Apache-2.0, <https://github.com/runcat-dev/RunCatNeo>).
//!
//! The layer animates only on the display whose menu bar is active; the other displays show a
//! snapshot of the button's own image. So the button also holds a still template image, and on
//! the active display an "eraser" layer under the bird cuts it out with a source-out Core Image
//! background filter, so the still and the animation never overlap (also from RunCat Neo).

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSButton, NSImage, NSStatusBarButton};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_image::{CIColor, CIFilter, CIImage};
use objc2_foundation::{NSArray, NSCopying, NSObjectNSKeyValueCoding, NSString};
use objc2_quartz_core::{
    CACurrentMediaTime, CAKeyframeAnimation, CALayer, CAMediaTiming, CATransaction, kCAAnimationDiscrete,
};

/// Frames per second the animation plays at speed 1.0; `set_fps` scales from here.
const BASE_FPS: f64 = 2.0;
/// Animation key on the layer.
const KEY: &str = "flap";

/// The bird's layer inside the status bar button.
pub struct Runner {
    button: Retained<NSStatusBarButton>,
    item_width: f64,
    eraser: Retained<CALayer>,
    layer: Retained<CALayer>,
}

/// Runs `body` in a transaction without implicit animations.
fn quietly(body: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    body();
    CATransaction::commit();
}

fn as_object(image: &NSImage) -> &AnyObject {
    image
}

/// A layer that erases whatever the button drew beneath it: a source-out composite against an
/// opaque image leaves nothing behind.
fn eraser() -> Retained<CALayer> {
    let layer = CALayer::layer();
    // SAFETY: plain Core Image constructors; `inputBackgroundImage` is a CIImage-valued key of
    // CISourceOutCompositing, and a CALayer on macOS takes CIFilters as background filters.
    unsafe {
        if let Some(filter) = CIFilter::filterWithName(&NSString::from_str("CISourceOutCompositing")) {
            let opaque = CIImage::imageWithColor(&CIColor::colorWithRed_green_blue(0.0, 0.0, 1.0))
                .imageByCroppingToRect(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(600.0, 44.0)));
            filter.setValue_forKey(Some(&opaque), &NSString::from_str("inputBackgroundImage"));
            let filters = NSArray::from_retained_slice(&[filter]);
            layer.setBackgroundFilters(Some(NSArray::cast_unchecked(&filters)));
        }
    }
    layer
}

impl Runner {
    /// Adds the layer to `button`, sized `width` × `height` points and centered in `item_width`.
    pub fn new(button: Retained<NSStatusBarButton>, item_width: f64, width: f64, height: f64) -> Self {
        button.setWantsLayer(true);
        let eraser = eraser();
        let layer = CALayer::layer();
        layer.setContentsScale(2.0);
        if let Some(host) = button.layer() {
            host.addSublayer(&eraser);
            host.addSublayer(&layer);
        }
        let runner = Self {
            button,
            item_width,
            eraser,
            layer,
        };
        runner.set_size(width, height);
        runner
    }

    /// Resizes the picture to `width` × `height` points, centered in the item.
    pub fn set_size(&self, width: f64, height: f64) {
        let bar_height = self.button.bounds().size.height;
        let origin = CGPoint::new(
            ((self.item_width - width) / 2.0).round(),
            ((bar_height - height) / 2.0).round(),
        );
        let frame = CGRect::new(origin, CGSize::new(width, height));
        quietly(|| {
            self.eraser.setFrame(frame);
            self.layer.setFrame(frame);
        });
    }

    /// The still image other displays show; only its alpha matters, it is drawn as a template.
    /// Changing it makes macOS snapshot the item, so call it only when the picture changes.
    pub fn set_fallback(&self, image: &NSImage) {
        let still = image.copy();
        still.setTemplate(true);
        NSButton::setImage(&self.button, Some(&still));
    }

    /// Shows one still image and stops any animation.
    pub fn show_still(&self, image: &NSImage) {
        quietly(|| {
            self.layer.removeAllAnimations();
            self.layer.setSpeed(1.0);
            self.layer.setTimeOffset(0.0);
            self.layer.setBeginTime(0.0);
            // SAFETY: an NSImage is a valid `contents` object for a CALayer on macOS.
            unsafe { self.layer.setContents(Some(as_object(image))) };
        });
    }

    /// Loops `frames` forever at `fps`, replacing whatever was showing.
    pub fn play(&self, frames: &[Retained<NSImage>], fps: f64) {
        let values: Vec<&AnyObject> = frames.iter().map(|f| as_object(f)).collect();
        let values = NSArray::from_slice(&values);
        let animation = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("contents")));
        // SAFETY: every value is an NSImage, valid for the `contents` key path.
        unsafe { animation.setValues(Some(&values)) };
        // SAFETY: kCAAnimationDiscrete is an immutable Core Animation constant.
        animation.setCalculationMode(unsafe { kCAAnimationDiscrete });
        animation.setDuration(frames.len() as f64 / BASE_FPS);
        animation.setRepeatCount(f32::INFINITY);
        animation.setRemovedOnCompletion(false);
        quietly(|| {
            self.layer.removeAllAnimations();
            self.layer
                .addAnimation_forKey(&animation, Some(&NSString::from_str(KEY)));
        });
        self.set_fps(fps);
    }

    /// Changes the playing speed without restarting the cycle.
    pub fn set_fps(&self, fps: f64) {
        quietly(|| {
            let now = CACurrentMediaTime();
            self.layer.setTimeOffset(self.layer.convertTime_fromLayer(now, None));
            self.layer.setBeginTime(now);
            self.layer.setSpeed((fps / BASE_FPS) as f32);
        });
    }
}
