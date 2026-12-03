//! Text contrast (spec section 23, design-system.md, Accessibility): the text that says why an
//! option is unavailable has at least 4.5:1 (WCAG 2, 1.4.3) against every background it is drawn
//! on (#34). The colours come from the compiled UI, so a change to the tokens
//! (`design/tokens.json`, `cargo xtask theme`) or to `Disabled.reason` can't make the reason
//! faint again without this test saying so.
//!
//! The option's own name keeps `Theme.text-disabled`, under 4.5:1 on purpose: WCAG exempts the
//! text of a control that is disabled, and the name is what shows it is.

use clipra_ui::{AppWindow, Disabled, Theme};
use slint::{Color, ComponentHandle};

/// WCAG 2's minimum contrast for text under 18 pt (the reasons are 11 and 12 px).
const MINIMUM: f64 = 4.5;

/// An sRGB channel, linear (WCAG 2, relative luminance).
fn linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The relative luminance of an opaque colour (WCAG 2).
fn luminance(color: Color) -> f64 {
    0.2126 * linear(color.red()) + 0.7152 * linear(color.green()) + 0.0722 * linear(color.blue())
}

/// The contrast ratio of two opaque colours, 1 to 21 (WCAG 2).
fn contrast(a: Color, b: Color) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn the_formula_gives_wcags_numbers() {
    let black = Color::from_rgb_u8(0, 0, 0);
    let white = Color::from_rgb_u8(255, 255, 255);
    assert!((contrast(black, white) - 21.0).abs() < 1e-9);
    assert!((contrast(white, white) - 1.0).abs() < 1e-9);
    // WCAG's own example of a grey that just passes on white: #767676, 4.54:1.
    let grey = Color::from_rgb_u8(0x76, 0x76, 0x76);
    assert!((contrast(grey, white) - 4.54).abs() < 0.01);
}

#[test]
fn the_reason_an_option_is_disabled_is_readable() {
    i_slint_backend_testing::init_no_event_loop();
    let app = AppWindow::new().unwrap();
    let theme = app.global::<Theme>();
    let reason = app.global::<Disabled>().get_reason();
    // A translucent reason would mix with what is under it; the ratio is for opaque text.
    assert_eq!(reason.alpha(), 255, "Disabled.reason is opaque");

    // Where `Disabled.reason` is drawn (export.slint).
    let backgrounds = [
        // A codec this machine can't encode, on its card ("Not on this GPU", CodecCard).
        ("Theme.surface, a codec card", theme.get_surface()),
        // The same card chosen: H.264 stays the codec when this machine can't encode it either.
        (
            "Theme.accent-selected-background, the chosen codec card",
            theme.get_accent_selected_background(),
        ),
        // Why some resolutions are off, under them ("This GPU encodes HEVC up to …", #21).
        (
            "Theme.background, the export settings",
            theme.get_background(),
        ),
    ];
    for (name, background) in backgrounds {
        assert_eq!(background.alpha(), 255, "{name} is opaque");
        let ratio = contrast(reason, background);
        assert!(
            ratio >= MINIMUM,
            "a disabled option's reason has {ratio:.2}:1 on {name}, under {MINIMUM}:1"
        );
    }

    // The option itself still looks disabled: its name is dimmer than its reason.
    let surface = theme.get_surface();
    assert!(
        contrast(theme.get_text_disabled(), surface) < contrast(reason, surface),
        "a disabled option's name is dimmer than its reason"
    );
}
