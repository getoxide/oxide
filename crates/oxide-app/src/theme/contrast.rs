//! WCAG contrast between theme colours (ADR-0030): text needs 4.5:1 against what it sits on,
//! icons, status marks and control boundaries 3:1.

use gpui_kit::{Hsla, Rgba};

/// WCAG AA contrast for text.
pub const MIN_TEXT: f32 = 4.5;
/// WCAG AA contrast for icons, status marks and boundaries.
pub const MIN_MARK: f32 = 3.0;

/// `top` painted over the opaque `bottom`.
pub fn over(top: Hsla, bottom: Hsla) -> Hsla {
    let (t, b) = (top.to_rgb(), bottom.to_rgb());
    Rgba {
        r: t.r * t.a + b.r * (1.0 - t.a),
        g: t.g * t.a + b.g * (1.0 - t.a),
        b: t.b * t.a + b.b * (1.0 - t.a),
        a: 1.0,
    }
    .into()
}

fn relative_luminance(color: Hsla) -> f32 {
    let c = color.to_rgb();
    let linear = |v: f32| {
        if v <= 0.039_28 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

/// The WCAG contrast ratio of `foreground` (painted over it) on the opaque `background`, from 1
/// to 21.
pub fn contrast_ratio(foreground: Hsla, background: Hsla) -> f32 {
    let (a, b) = (
        relative_luminance(over(foreground, background)),
        relative_luminance(background),
    );
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
