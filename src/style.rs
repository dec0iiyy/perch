//! Looks of the dropdown: name on the left, value right-aligned at a tab stop, details below in
//! small gray text; SF Symbols and app icons beside the rows.

use std::collections::VecDeque;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSColor, NSFont, NSFontAttributeName, NSFontWeightMedium, NSFontWeightRegular, NSForegroundColorAttributeName,
    NSImage, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSTextAlignment, NSTextTab,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSCopying, NSDictionary, NSMutableAttributedString, NSSize, NSString,
};

/// Where values line up, in points from the text's left edge.
const VALUE_TAB: f64 = 250.0;
const NAME_SIZE: f64 = 13.0;
const DETAIL_SIZE: f64 = 11.0;
/// Side of an icon beside a row.
pub const ICON_SIZE: f64 = 16.0;
/// Samples kept for a sparkline.
pub const HISTORY: usize = 20;
const SPARKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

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
    spark: Attrs,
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
            spark: attrs(
                &NSFont::monospacedSystemFontOfSize_weight(DETAIL_SIZE, regular),
                &NSColor::tertiaryLabelColor(),
                &paragraph,
            ),
        }
    }

    fn push(text: &NSMutableAttributedString, s: &str, attrs: &Attrs) {
        // SAFETY: the dictionary holds valid NSAttributedString attributes.
        let run = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(s), attrs) };
        text.appendAttributedString(&run);
    }

    /// `name ……… spark value`, then `detail` on a second, smaller line when given.
    pub fn row(&self, name: &str, value: &str, spark: &str, detail: Option<&str>) -> Retained<NSAttributedString> {
        let text = NSMutableAttributedString::new();
        Self::push(&text, name, &self.name);
        Self::push(&text, "\t", &self.name);
        if !spark.is_empty() {
            Self::push(&text, spark, &self.spark);
            Self::push(&text, "  ", &self.spark);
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

/// Bars for the last samples, scaled to `max`: `▁▂▄▆▅▃`.
pub fn sparkline(history: &VecDeque<f64>, max: f64) -> String {
    if history.len() < 2 || max <= 0.0 {
        return String::new();
    }
    let top = (SPARKS.len() - 1) as f64;
    history
        .iter()
        .map(|v| SPARKS[((v / max).clamp(0.0, 1.0) * top).round() as usize])
        .collect()
}

/// Appends `value`, keeping the last [`HISTORY`] samples.
pub fn record(history: &mut VecDeque<f64>, value: f64) {
    if history.len() == HISTORY {
        history.pop_front();
    }
    history.push_back(value);
}
