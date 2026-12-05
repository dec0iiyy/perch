//! Looks of the dropdown: name on the left, value right-aligned at a tab stop, details below in
//! small gray text; SF Symbols and app icons beside the rows.

use std::collections::VecDeque;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2_app_kit::{
    NSAttributedStringAttachmentConveniences, NSBezierPath, NSColor, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSFontWeightRegular, NSForegroundColorAttributeName, NSImage, NSLineJoinStyle, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSTextAlignment, NSTextAttachment, NSTextTab,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSCopying, NSDictionary, NSMutableAttributedString, NSPoint, NSRect, NSSize, NSString,
};

/// Where values line up, in points from the text's left edge.
const VALUE_TAB: f64 = 250.0;
const NAME_SIZE: f64 = 13.0;
const DETAIL_SIZE: f64 = 11.0;
/// Side of an icon beside a row.
const ICON_SIZE: f64 = 16.0;
/// Samples kept for a chart.
const HISTORY: usize = 40;
/// Size of a chart beside a value, in points.
const CHART: (f64, f64) = (72.0, 14.0);
/// Gap between a chart and its value.
const CHART_GAP: &str = "   ";

type Attrs = Retained<NSDictionary<NSString, AnyObject>>;

fn attrs(font: &NSFont, color: &NSColor, paragraph: &NSMutableParagraphStyle) -> Attrs {
    // SAFETY: the attribute name statics are immutable NSStrings provided by AppKit.
    let keys = unsafe {
        [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ]
    };
    NSDictionary::from_slices(&keys, &[font.as_ref(), color.as_ref(), paragraph.as_ref()])
}

/// Fonts and colors of the dropdown, built once.
pub struct Style {
    name: Attrs,
    value: Attrs,
    detail: Attrs,
}

impl Style {
    pub fn new() -> Self {
        // SAFETY: font weights are immutable AppKit constants.
        let (regular, medium) = unsafe { (NSFontWeightRegular, NSFontWeightMedium) };
        // SAFETY: an empty options dictionary is valid for NSTextTab.
        let tab = unsafe {
            NSTextTab::initWithTextAlignment_location_options(
                NSTextTab::alloc(),
                NSTextAlignment::Right,
                VALUE_TAB,
                &NSDictionary::new(),
            )
        };
        let paragraph = NSMutableParagraphStyle::new();
        paragraph.setTabStops(Some(&NSArray::from_retained_slice(&[tab])));
        paragraph.setLineSpacing(1.0);

        let label = NSColor::labelColor();
        let secondary = NSColor::secondaryLabelColor();
        Self {
            name: attrs(&NSFont::systemFontOfSize_weight(NAME_SIZE, regular), &label, &paragraph),
            value: attrs(
                &NSFont::monospacedDigitSystemFontOfSize_weight(NAME_SIZE, medium),
                &label,
                &paragraph,
            ),
            detail: attrs(
                &NSFont::systemFontOfSize_weight(DETAIL_SIZE, regular),
                &secondary,
                &paragraph,
            ),
        }
    }

    fn push(text: &NSMutableAttributedString, s: &str, attrs: &Attrs) {
        // SAFETY: the dictionary holds valid NSAttributedString attributes.
        let run = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(s), attrs) };
        text.appendAttributedString(&run);
    }

    /// `name ……… chart value`, then `detail` on a second, smaller line when given.
    pub fn row(
        &self,
        name: &str,
        value: &str,
        chart: Option<&NSImage>,
        detail: Option<&str>,
    ) -> Retained<NSAttributedString> {
        let text = NSMutableAttributedString::new();
        Self::push(&text, name, &self.name);
        Self::push(&text, "\t", &self.name);
        if let Some(chart) = chart {
            let attachment = NSTextAttachment::new();
            attachment.setImage(Some(chart));
            // Sits a little below the baseline, centered on the digits.
            attachment.setBounds(CGRect::new(CGPoint::new(0.0, -3.0), CGSize::new(CHART.0, CHART.1)));
            text.appendAttributedString(&NSAttributedString::attributedStringWithAttachment(&attachment));
            Self::push(&text, CHART_GAP, &self.value);
        }
        Self::push(&text, value, &self.value);
        if let Some(detail) = detail {
            Self::push(&text, "\n", &self.detail);
            Self::push(&text, detail, &self.detail);
        }
        Retained::into_super(text)
    }
}

/// A template SF Symbol sized for a menu row.
pub fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
}

/// An image resized for a menu row.
pub fn row_icon(image: &NSImage) -> Retained<NSImage> {
    let icon = image.copy();
    icon.setSize(NSSize::new(ICON_SIZE, ICON_SIZE));
    icon
}

/// A small area chart of the last samples, scaled to `max`, newest on the right. The color is
/// resolved when the menu draws, so it follows light and dark mode.
pub fn chart(history: &VecDeque<f64>, max: f64, color: Retained<NSColor>) -> Option<Retained<NSImage>> {
    if history.len() < 2 || max <= 0.0 {
        return None;
    }
    let samples: Vec<f64> = history.iter().map(|v| (v / max).clamp(0.0, 1.0)).collect();
    let draw = RcBlock::new(move |bounds: NSRect| {
        let (w, h) = (bounds.size.width, bounds.size.height);
        let step = w / (HISTORY - 1) as f64;
        let x0 = w - step * (samples.len() - 1) as f64;
        // 1 pt margins so the stroke isn't clipped.
        let point = |i: usize, v: f64| NSPoint::new(x0 + step * i as f64, 1.0 + v * (h - 2.0));
        let line = NSBezierPath::bezierPath();
        for (i, &v) in samples.iter().enumerate() {
            if i == 0 {
                line.moveToPoint(point(i, v))
            } else {
                line.lineToPoint(point(i, v))
            }
        }
        let area = line.copy();
        area.lineToPoint(NSPoint::new(w, 0.0));
        area.lineToPoint(NSPoint::new(x0, 0.0));
        area.closePath();
        color.colorWithAlphaComponent(0.22).setFill();
        area.fill();
        color.setStroke();
        line.setLineWidth(1.25);
        line.setLineJoinStyle(NSLineJoinStyle::Round);
        line.stroke();
        Bool::YES
    });
    Some(NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(CHART.0, CHART.1),
        false,
        &draw,
    ))
}

/// Appends `value`, keeping the last [`HISTORY`] samples.
pub fn record(history: &mut VecDeque<f64>, value: f64) {
    if history.len() == HISTORY {
        history.pop_front();
    }
    history.push_back(value);
}
