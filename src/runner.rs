//! Plays the bird's frames with Core Animation on a bare sublayer of the status bar button.
//!
//! On macOS 26+ every change to `NSStatusBarButton.image` (or any `NSView` in it) makes AppKit
//! snapshot the item for the menu bar: ~0.8 % CPU per frame per second. A keyframe animation on
//! a raw `CALayer` is played by the render server and never triggers that snapshot, so frames
//! cost our process nothing; changing the speed is one small commit. Technique from RunCat Neo
//! (Apache-2.0, <https://github.com/runcat-dev/RunCatNeo>).
//!
//! Trade-off: the layer animates only on the display the menu bar is active on; replicas of the
//! item on other displays show the button's own (empty) image.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSImage, NSStatusBarButton};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_quartz_core::{
    CACurrentMediaTime, CAKeyframeAnimation, CALayer, CAMediaTiming, CATransaction, kCAAnimationDiscrete,
};

/// Frames per second the animation plays at speed 1.0; `set_fps` scales from here.
const BASE_FPS: f64 = 2.0;
/// Animation key on the layer.
const KEY: &str = "flap";

/// The bird's layer inside the status bar button.
pub struct Runner {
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

impl Runner {
    /// Adds the layer to `button`, sized `width` × `height` points and centered in `item_width`.
    pub fn new(button: &NSStatusBarButton, item_width: f64, width: f64, height: f64) -> Self {
        button.setImage(None);
        button.setWantsLayer(true);
        let layer = CALayer::layer();
        let bar_height = button.bounds().size.height;
        layer.setFrame(CGRect::new(
            CGPoint::new(
                ((item_width - width) / 2.0).round(),
                ((bar_height - height) / 2.0).round(),
            ),
            CGSize::new(width, height),
        ));
        layer.setContentsScale(2.0);
        if let Some(host) = button.layer() {
            host.addSublayer(&layer);
        }
        Self { layer }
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
