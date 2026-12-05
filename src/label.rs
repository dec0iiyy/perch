//! Two stacked, color-coded lines of numbers next to the bird.
//!
//! A status item's text title is always vertically centered as one line, so the two lines are
//! drawn into an image instead. Idea and geometry adapted from featherbar (Apache-2.0,
//! github.com/nim444/featherbar).

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, Message};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSColor, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSFontWeightRegular, NSForegroundColorAttributeName, NSImage,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSMutableAttributedString, NSPoint, NSSize, NSString,
};

/// Menu-bar label font size, SF Mono.
const FONT_SIZE: f64 = 10.0;
/// Gap between the two lines, in points.
const LINE_GAP: f64 = 1.0;
/// Image height: the menu bar's usable content height.
const HEIGHT: f64 = 22.0;
/// Menu font size for the detail lines in the dropdown.
const MENU_FONT_SIZE: f64 = 12.0;

/// How alarming a value is; picks its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Neutral,
    Good,
    Warn,
    Crit,
}

impl Level {
    /// Green below `warn`, orange below `crit`, red above.
    pub fn of(value: f64, warn: f64, crit: f64) -> Self {
        match value {
            v if v < warn => Self::Good,
            v if v < crit => Self::Warn,
            _ => Self::Crit,
        }
    }

    fn color(self) -> Retained<NSColor> {
        match self {
            Self::Neutral => NSColor::labelColor(),
            Self::Good => NSColor::systemGreenColor(),
            Self::Warn => NSColor::systemOrangeColor(),
            Self::Crit => NSColor::systemRedColor(),
        }
    }
}

/// One run of text in one color.
#[derive(Debug, Clone)]
pub struct Seg {
    pub text: String,
    pub level: Level,
}

impl Seg {
    pub fn new(text: impl Into<String>, level: Level) -> Self {
        Self { text: text.into(), level }
    }
}

type Attrs = Retained<NSDictionary<NSString, AnyObject>>;

fn attrs(font: &NSFont, color: &NSColor) -> Attrs {
    // SAFETY: the attribute name statics are immutable NSStrings provided by AppKit.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    NSDictionary::from_retained_objects(
        &keys,
        &[
            Retained::into_super(Retained::into_super(font.retain())),
            Retained::into_super(Retained::into_super(color.retain())),
        ],
    )
}

/// Draws the two-line label; fonts and attributes are built once.
pub struct Label {
    attrs: [Attrs; 4],
    y_top: f64,
    y_bottom: f64,
}

impl Label {
    pub fn new() -> Self {
        // SAFETY: NSFontWeightMedium is an immutable AppKit constant.
        let font = NSFont::monospacedSystemFontOfSize_weight(FONT_SIZE, unsafe { NSFontWeightMedium });
        let attrs = [Level::Neutral, Level::Good, Level::Warn, Level::Crit]
            .map(|level| attrs(&font, &level.color()));

        // Our text is digits and capitals, no descenders: center the cap-height ink of both lines.
        let cap = font.capHeight();
        let descent = -font.descender();
        let margin = (HEIGHT - 2.0 * cap - LINE_GAP) / 2.0;
        Self {
            attrs,
            y_bottom: margin - descent,
            y_top: margin + cap + LINE_GAP - descent,
        }
    }

    fn line(&self, segs: &[Seg]) -> Retained<NSMutableAttributedString> {
        let line = NSMutableAttributedString::new();
        for seg in segs {
            // SAFETY: the dictionary holds valid NSAttributedString attributes.
            let run = unsafe {
                NSAttributedString::new_with_attributes(
                    &NSString::from_str(&seg.text),
                    &self.attrs[seg.level as usize],
                )
            };
            line.appendAttributedString(&run);
        }
        line
    }

    /// Renders both lines into a fresh image sized to the wider one.
    #[allow(deprecated, reason = "lockFocus is the simplest Retina-correct path without blocks")]
    pub fn render(&self, top: &[Seg], bottom: &[Seg]) -> Retained<NSImage> {
        let (top, bottom) = (self.line(top), self.line(bottom));
        let width = top.size().width.max(bottom.size().width).ceil();
        let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(width, HEIGHT));
        image.lockFocus();
        bottom.drawAtPoint(NSPoint::new(0.0, self.y_bottom));
        top.drawAtPoint(NSPoint::new(0.0, self.y_top));
        image.unlockFocus();
        image
    }
}

/// Monospaced attributed title for a detail line in the dropdown menu.
pub fn menu_line(text: &str, secondary: bool) -> Retained<NSAttributedString> {
    // SAFETY: NSFontWeightRegular is an immutable AppKit constant.
    let font = NSFont::monospacedSystemFontOfSize_weight(MENU_FONT_SIZE, unsafe { NSFontWeightRegular });
    let color = if secondary { NSColor::secondaryLabelColor() } else { NSColor::labelColor() };
    // SAFETY: the dictionary holds valid NSAttributedString attributes.
    unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(text), &attrs(&font, &color)) }
}
