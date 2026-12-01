//! Animations (#33): text in and out (spec section 10), clips in, out and in a loop (section 5),
//! as a [`Clip`](crate::clip::Clip)'s [`Animation`]. Each is a function of time, so preview and
//! export, which draw every frame from the same values, show it identically.
//!
//! Clip animations move, scale, turn and fade the whole clip ([`Animations::motion`]). Text
//! animations move the letters but not a text card's colour, so the text renderer draws them
//! ([`Animations::text_motion`]).
//!
//! Ported from the mobile `Animations.kt`.

use std::f64::consts::PI;

use crate::clip::{Animation, Transform};
use crate::kotlin::{coerce_in, pow};

pub struct Animations;

/// A clip's place and opacity at a moment, its animations applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub transform: Transform,
    pub opacity: f32,
}

/// What a text clip's letters are doing at a moment, or `None` when they are still.
#[derive(Clone, Debug, PartialEq)]
pub struct TextMotion {
    pub id: String,
    pub progress: f32,
    pub exit: bool,
}

impl TextMotion {
    pub fn new(id: impl Into<String>, progress: f32, exit: bool) -> Self {
        Self {
            id: id.into(),
            progress,
            exit,
        }
    }
}

impl Animations {
    /// Text in, after None (spec section 10).
    pub const TEXT_IN: [&'static str; 7] = [
        "typewriter",
        "fade_up",
        "pop",
        "slide",
        "bounce",
        "wave",
        "glitch",
    ];

    /// Text out, after None.
    pub const TEXT_OUT: [&'static str; 3] = ["fade", "pop", "slide"];

    /// Clip in, out and loop, after None (spec section 5).
    pub const CLIP_IN: [&'static str; 4] = ["fade", "zoom_in", "slide_up", "spin"];
    pub const CLIP_OUT: [&'static str; 3] = ["fade", "zoom_out", "slide_down"];
    pub const CLIP_LOOP: [&'static str; 3] = ["ken_burns", "shake", "pulse"];

    pub const LENGTH_US: i64 = 600_000;
    const ZOOM_FROM: f32 = 0.6;
    const SLIDE: f32 = 0.6;
    const SPIN: f32 = 180.0;
    const KEN_BURNS_ZOOM: f32 = 0.12;
    const KEN_BURNS_PAN: f32 = 0.03;
    const SHAKE: f32 = 0.012;
    const SHAKE_TURN: f32 = 0.8;
    const PULSE: f32 = 0.04;
    const PULSE_HZ: f32 = 1.2;

    /// The shortest In or Out that can be set (desktop).
    pub const MIN_LENGTH_US: i64 = 100_000;

    /// How long an animation in or out lasts: 0.6 s, or half a shorter clip.
    pub fn length_us(clip_duration_us: i64) -> i64 {
        Self::LENGTH_US.min(clip_duration_us / 2).max(1)
    }

    /// How long `animation`'s In lasts on a clip `duration_us` long: [`Self::length_us`], or,
    /// desktop, the length set for it (at least 0.1 s), at most half the clip when it also goes
    /// out and at most the whole clip when it doesn't.
    pub fn enter_length_us(animation: &Animation, duration_us: i64) -> i64 {
        Self::length_set(animation.enter_us, animation.exit.is_some(), duration_us)
    }

    /// How long `animation`'s Out lasts: as [`Self::enter_length_us`], with In the other side.
    pub fn exit_length_us(animation: &Animation, duration_us: i64) -> i64 {
        Self::length_set(animation.exit_us, animation.enter.is_some(), duration_us)
    }

    /// `animation` with In (Out when `out`) set to last `length_us` on a clip `duration_us` long,
    /// kept to what it can last there (desktop).
    pub fn with_length(
        animation: &Animation,
        out: bool,
        length_us: i64,
        duration_us: i64,
    ) -> Animation {
        let mut a = animation.clone();
        if out {
            a.exit_us = Some(length_us);
            a.exit_us = Some(Self::exit_length_us(&a, duration_us));
        } else {
            a.enter_us = Some(length_us);
            a.enter_us = Some(Self::enter_length_us(&a, duration_us));
        }
        a
    }

    fn length_set(set_us: Option<i64>, both_ways: bool, duration_us: i64) -> i64 {
        let Some(set_us) = set_us else {
            return Self::length_us(duration_us);
        };
        let room = if both_ways {
            duration_us / 2
        } else {
            duration_us
        };
        set_us.max(Self::MIN_LENGTH_US).min(room).max(1)
    }

    /// The clip's `base` transform and full opacity, `offset_us` into a clip `duration_us`
    /// long, with its animation in, out and loop applied.
    pub fn motion(
        animation: Option<&Animation>,
        base: Transform,
        offset_us: i64,
        duration_us: i64,
    ) -> Motion {
        let Some(animation) = animation else {
            return Motion {
                transform: base,
                opacity: 1.0,
            };
        };
        let mut t = base;
        let mut opacity = 1.0f32;
        let length = Self::enter_length_us(animation, duration_us);
        if let Some(enter) = animation.enter.as_deref()
            && offset_us < length
        {
            let p = coerce_in(offset_us as f32 / length as f32, 0.0, 1.0);
            let e = Self::ease_out(p);
            match enter {
                "fade" => opacity *= p,
                "zoom_in" => {
                    t.scale *= lerp(Self::ZOOM_FROM, 1.0, e);
                    opacity *= e;
                }
                "slide_up" => t.y += Self::SLIDE * (1.0 - e),
                "spin" => {
                    t.rotation -= Self::SPIN * (1.0 - e);
                    t.scale *= lerp(0.5, 1.0, e);
                    opacity *= e;
                }
                _ => {}
            }
        }
        let length = Self::exit_length_us(animation, duration_us);
        let exit_from = duration_us - length;
        if let Some(exit) = animation.exit.as_deref()
            && offset_us > exit_from
        {
            let q = coerce_in((offset_us - exit_from) as f32 / length as f32, 0.0, 1.0);
            let e = Self::ease_in(q);
            match exit {
                "fade" => opacity *= 1.0 - q,
                "zoom_out" => {
                    t.scale *= lerp(1.0, Self::ZOOM_FROM, e);
                    opacity *= 1.0 - e;
                }
                "slide_down" => t.y += Self::SLIDE * e,
                _ => {}
            }
        }
        let seconds = offset_us as f32 / 1_000_000.0;
        match animation.r#loop.as_deref() {
            // A slow push in and pan over the whole clip.
            Some("ken_burns") => {
                let k = coerce_in(offset_us as f32 / duration_us.max(1) as f32, 0.0, 1.0);
                t.scale *= 1.0 + Self::KEN_BURNS_ZOOM * k;
                t.x += Self::KEN_BURNS_PAN * k;
            }
            Some("shake") => {
                let s = seconds as f64;
                t.x += Self::SHAKE * (2.0 * PI * 7.0 * s).sin() as f32;
                t.y += Self::SHAKE * 0.8 * (2.0 * PI * 9.0 * s + 1.0).sin() as f32;
                t.rotation += Self::SHAKE_TURN * (2.0 * PI * 5.0 * s).sin() as f32;
            }
            Some("pulse") => {
                let beat = (2.0 * PI * Self::PULSE_HZ as f64 * seconds as f64).sin() as f32;
                t.scale *= 1.0 + Self::PULSE * beat;
            }
            _ => {}
        }
        Motion {
            transform: t,
            opacity: coerce_in(opacity, 0.0, 1.0),
        }
    }

    /// The text animation `offset_us` into a clip `duration_us` long, if one is playing.
    pub fn text_motion(
        animation: Option<&Animation>,
        offset_us: i64,
        duration_us: i64,
    ) -> Option<TextMotion> {
        let animation = animation?;
        let length = Self::enter_length_us(animation, duration_us);
        if let Some(enter) = &animation.enter
            && offset_us < length
        {
            let progress = coerce_in(offset_us as f32 / length as f32, 0.0, 1.0);
            return Some(TextMotion::new(enter.clone(), progress, false));
        }
        let length = Self::exit_length_us(animation, duration_us);
        let exit_from = duration_us - length;
        if let Some(exit) = &animation.exit
            && offset_us >= exit_from
        {
            let progress = coerce_in((offset_us - exit_from) as f32 / length as f32, 0.0, 1.0);
            return Some(TextMotion::new(exit.clone(), progress, true));
        }
        None
    }

    pub fn ease_out(p: f32) -> f32 {
        1.0 - pow(1.0 - p, 3.0)
    }

    pub fn ease_in(p: f32) -> f32 {
        pow(p, 3.0)
    }

    /// Past the target and back, as a pop.
    pub fn back_out(p: f32) -> f32 {
        let c = 1.70158f32;
        let x = p - 1.0;
        1.0 + (c + 1.0) * x * x * x + c * x * x
    }

    /// Falling and bouncing to rest.
    pub fn bounce_out(p: f32) -> f32 {
        let n = 7.5625f32;
        let d = 2.75f32;
        if p < 1.0 / d {
            n * p * p
        } else if p < 2.0 / d {
            let it = p - 1.5 / d;
            n * it * it + 0.75
        } else if p < 2.5 / d {
            let it = p - 2.25 / d;
            n * it * it + 0.9375
        } else {
            let it = p - 2.625 / d;
            n * it * it + 0.984375
        }
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
