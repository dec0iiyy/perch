//! Two stacked, color-coded lines of numbers next to the bird (or one, centered).
//!
//! A status item's text title is always vertically centered as one line, so the two lines are
//! drawn into an image instead. Idea and geometry adapted from featherbar (Apache-2.0,
//! github.com/nim444/featherbar).

use block2::RcBlock;
use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSColor, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSForegroundColorAttributeName, NSImage,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSMutableAttributedString, NSPoint, NSRect, NSSize, NSString,
};

/// Menu-bar label font size, SF Mono.
const FONT_SIZE: f64 = 10.0;
/// Gap between the two lines, in points.
const LINE_GAP: f64 = 1.0;
/// Image height: the menu bar's usable content height.
const HEIGHT: f64 = 22.0;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    pub level: Level,
}

impl Seg {
    pub fn new(text: impl Into<String>, level: Level) -> Self {
        Self {
            text: text.into(),
            level,
        }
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

/// One line of the label; empty when everything on it is switched off.
pub type Line = Vec<Seg>;

/// Draws the two-line label and the dropdown's text; fonts and attributes are built once.
pub struct Label {
    /// Menu-bar attributes, indexed by [`Level`].
    attrs: [Attrs; 4],
    y_top: f64,
    y_bottom: f64,
    /// Baseline of a lone line, vertically centered.
    y_single: f64,
    /// The lines of the image handed out last, to skip redrawing identical numbers.
    shown: Option<(Line, Line)>,
}

impl Label {
    pub fn new() -> Self {
        // SAFETY: the font weights are immutable AppKit constants.
        let medium = unsafe { NSFontWeightMedium };
        let font = NSFont::monospacedSystemFontOfSize_weight(FONT_SIZE, medium);
        let attrs = [Level::Neutral, Level::Good, Level::Warn, Level::Crit].map(|level| attrs(&font, &level.color()));

        // Our text is digits and capitals, no descenders: center the cap-height ink of both lines.
        let cap = font.capHeight();
        let descent = -font.descender();
        let margin = (HEIGHT - 2.0 * cap - LINE_GAP) / 2.0;
        Self {
            attrs,
            y_bottom: margin - descent,
            y_top: margin + cap + LINE_GAP - descent,
            y_single: (HEIGHT - cap) / 2.0 - descent,
            shown: None,
        }
    }

    fn line(&self, segs: &[Seg]) -> Retained<NSMutableAttributedString> {
        let line = NSMutableAttributedString::new();
        for seg in segs {
            // SAFETY: the dictionary holds valid NSAttributedString attributes.
            let run = unsafe {
                NSAttributedString::new_with_attributes(&NSString::from_str(&seg.text), &self.attrs[seg.level as usize])
            };
            line.appendAttributedString(&run);
        }
        line
    }

    /// An image of both lines, sized to the wider one; `None` when they are the lines of the
    /// previous image, which is still good.
    ///
    /// The image draws itself each time it is shown, so the system colors follow the menu bar's
    /// current appearance instead of being baked in.
    pub fn render(&mut self, top: Line, bottom: Line) -> Option<Retained<NSImage>> {
        if self.shown.as_ref().is_some_and(|(t, b)| *t == top && *b == bottom) {
            return None;
        }
        let (top_text, bottom_text) = (self.line(&top), self.line(&bottom));
        let width = top_text.size().width.max(bottom_text.size().width).ceil();
        let (y_top, y_bottom) = match (top.is_empty(), bottom.is_empty()) {
            (false, false) => (self.y_top, self.y_bottom),
            _ => (self.y_single, self.y_single),
        };
        let draw = RcBlock::new(move |_bounds: NSRect| {
            bottom_text.drawAtPoint(NSPoint::new(0.0, y_bottom));
            top_text.drawAtPoint(NSPoint::new(0.0, y_top));
            Bool::YES
        });
        self.shown = Some((top, bottom));
        Some(NSImage::imageWithSize_flipped_drawingHandler(
            NSSize::new(width, HEIGHT),
            false,
            &draw,
        ))
    }

    /// Forget the last image so the next `render` draws even unchanged lines.
    pub fn invalidate(&mut self) {
        self.shown = None;
    }
}
