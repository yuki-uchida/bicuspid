//! Shapes on a canvas. Positions are in the picture's own pixels; `Pen` moves
//! them to where the picture is in the window.

use std::f32::consts::{PI, TAU};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use crate::draw::hue;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn middle(self) -> At {
        At(self.x + self.w / 2., self.y + self.h / 2.)
    }

    pub fn left_middle(self) -> At {
        At(self.x, self.y + self.h / 2.)
    }

    pub fn right_middle(self) -> At {
        At(self.right(), self.y + self.h / 2.)
    }

    pub fn inset(self, by: f32) -> Self {
        Self::new(self.x + by, self.y + by, self.w - 2. * by, self.h - 2. * by)
    }

    pub fn toward(self, to: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self::new(
            mix(self.x, to.x),
            mix(self.y, to.y),
            mix(self.w, to.w),
            mix(self.h, to.h),
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct At(pub f32, pub f32);

/// A smooth line that leaves and arrives level, or upright.
#[derive(Debug, Clone, Copy)]
pub struct Curve {
    pub from: At,
    pub to: At,
    a: At,
    b: At,
}

impl Curve {
    pub fn level(from: At, to: At) -> Self {
        let half = (to.0 - from.0) / 2.;
        Self {
            from,
            to,
            a: At(from.0 + half, from.1),
            b: At(to.0 - half, to.1),
        }
    }

    pub fn upright(from: At, to: At) -> Self {
        let half = (to.1 - from.1) / 2.;
        Self {
            from,
            to,
            a: At(from.0, from.1 + half),
            b: At(to.0, to.1 - half),
        }
    }

    /// Up and over, like something thrown.
    pub fn over(from: At, to: At, height: f32) -> Self {
        let top = from.1.min(to.1) - height;
        Self {
            from,
            to,
            a: At(from.0 + (to.0 - from.0) * 0.2, top),
            b: At(from.0 + (to.0 - from.0) * 0.8, top),
        }
    }

    pub fn at(self, t: f32) -> At {
        let u = 1. - t;
        let (a, b, c, d) = (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t);
        At(
            a * self.from.0 + b * self.a.0 + c * self.b.0 + d * self.to.0,
            a * self.from.1 + b * self.a.1 + c * self.b.1 + d * self.to.1,
        )
    }
}

/// The colours of the theme, so that a canvas can use them later.
#[derive(Clone, Copy)]
pub struct Ink {
    pub paper: Hsla,
    pub text: Hsla,
    pub faint: Hsla,
    pub line: Hsla,
    pub fill: Hsla,
    pub good: Hsla,
    pub bad: Hsla,
    pub warn: Hsla,
    pub info: Hsla,
    pub unknown: Hsla,
    pub is_dark: bool,
    groups: [Hsla; 3],
}

impl Ink {
    pub fn of(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            paper: theme.background,
            text: theme.foreground,
            faint: theme.muted_foreground,
            line: theme.border,
            fill: theme.muted,
            good: theme.success,
            bad: theme.danger,
            warn: theme.warning,
            info: theme.info,
            unknown: theme.magenta,
            is_dark: theme.is_dark(),
            groups: ["main", "next", ""].map(|group| hue(group, cx)),
        }
    }

    pub fn group(&self, name: &str) -> Hsla {
        match name {
            "main" => self.groups[0],
            "next" => self.groups[1],
            _ => self.groups[2],
        }
    }

    pub fn mix(&self, color: Hsla, other: Hsla, t: f32) -> Hsla {
        color.blend(other.opacity(t.clamp(0., 1.)))
    }
}

pub struct Pen<'a> {
    pub window: &'a mut Window,
    pub origin: Point<Pixels>,
}

impl Pen<'_> {
    fn p(&self, at: At) -> Point<Pixels> {
        point(self.origin.x + px(at.0), self.origin.y + px(at.1))
    }

    fn b(&self, rect: Rect) -> Bounds<Pixels> {
        Bounds::new(
            self.p(At(rect.x, rect.y)),
            size(px(rect.w.max(0.)), px(rect.h.max(0.))),
        )
    }

    fn path(&mut self, builder: PathBuilder, color: impl Into<Background>) {
        // A path without an area has nothing to paint.
        if let Ok(path) = builder.build() {
            self.window.paint_path(path, color);
        }
    }

    pub fn dot(&mut self, at: At, radius: f32, color: Hsla) {
        let rect = Rect::new(at.0 - radius, at.1 - radius, radius * 2., radius * 2.);
        self.window
            .paint_quad(fill(self.b(rect), color).corner_radii(px(radius)));
    }

    pub fn ring(&mut self, at: At, radius: f32, width: f32, color: Hsla) {
        let rect = Rect::new(at.0 - radius, at.1 - radius, radius * 2., radius * 2.);
        self.window.paint_quad(quad(
            self.b(rect),
            px(radius),
            transparent_black(),
            px(width),
            color,
            BorderStyle::Solid,
        ));
    }

    pub fn plate(&mut self, rect: Rect, radius: f32, color: impl Into<Background>) {
        self.window
            .paint_quad(fill(self.b(rect), color).corner_radii(px(radius)));
    }

    pub fn frame(&mut self, rect: Rect, radius: f32, width: f32, color: Hsla, dashed: bool) {
        self.window.paint_quad(quad(
            self.b(rect),
            px(radius),
            transparent_black(),
            px(width),
            color,
            if dashed {
                BorderStyle::Dashed
            } else {
                BorderStyle::Solid
            },
        ));
    }

    pub fn line(&mut self, points: &[At], width: f32, color: Hsla, dashes: Option<f32>) {
        let mut path = PathBuilder::stroke(px(width));
        if let Some(dash) = dashes {
            path = path.dash_array(&[px(dash), px(dash)]);
        }
        for (index, at) in points.iter().enumerate() {
            let to = self.p(*at);
            if index == 0 {
                path.move_to(to);
            } else {
                path.line_to(to);
            }
        }
        self.path(path, color);
    }

    pub fn curve(&mut self, curve: Curve, width: f32, color: Hsla, dashes: Option<f32>) {
        let mut path = PathBuilder::stroke(px(width));
        if let Some(dash) = dashes {
            path = path.dash_array(&[px(dash), px(dash)]);
        }
        path.move_to(self.p(curve.from));
        path.cubic_bezier_to(self.p(curve.to), self.p(curve.a), self.p(curve.b));
        self.path(path, color);
    }

    /// A band whose width is an amount.
    pub fn band(&mut self, curve: Curve, from: f32, to: f32, color: Hsla) {
        let up = |at: At, by: f32| At(at.0, at.1 - by / 2.);
        let down = |at: At, by: f32| At(at.0, at.1 + by / 2.);
        let mut path = PathBuilder::fill();
        path.move_to(self.p(up(curve.from, from)));
        path.cubic_bezier_to(
            self.p(up(curve.to, to)),
            self.p(up(curve.a, from)),
            self.p(up(curve.b, to)),
        );
        path.line_to(self.p(down(curve.to, to)));
        path.cubic_bezier_to(
            self.p(down(curve.from, from)),
            self.p(down(curve.b, to)),
            self.p(down(curve.a, from)),
        );
        path.close();
        self.path(path, color);
    }

    pub fn shape(&mut self, points: &[At], color: impl Into<Background>) {
        let mut path = PathBuilder::fill();
        for (index, at) in points.iter().enumerate() {
            let to = self.p(*at);
            if index == 0 {
                path.move_to(to);
            } else {
                path.line_to(to);
            }
        }
        path.close();
        self.path(path, color);
    }

    /// The head of an arrow that arrives at `at` in the direction `angle`.
    pub fn head(&mut self, at: At, angle: f32, size: f32, color: Hsla) {
        let corner = |turn: f32, length: f32| {
            At(
                at.0 + (angle + turn).cos() * length,
                at.1 + (angle + turn).sin() * length,
            )
        };
        let points = [at, corner(PI - 0.5, size), corner(PI + 0.5, size)];
        self.shape(&points, color);
    }

    /// Liquid that stands `level` (0 to 1) high in a vessel.
    pub fn liquid(&mut self, vessel: Rect, level: f32, phase: f32, color: Hsla) {
        if level <= 0. {
            return;
        }
        let height = (vessel.h * level.min(1.)).max(3.);
        let top = vessel.bottom() - height;
        let radius = 5f32.min(height);
        // A full vessel has no room for waves, nor has an almost empty one.
        let wave = 2.2f32.min(height / 4.).min((vessel.h - height).max(0.));
        let surface = |x: f32| {
            let turn = (x - vessel.x) / vessel.w.max(1.) * TAU * 1.5 + phase * 2.;
            top + turn.sin() * wave
        };
        let mut path = PathBuilder::fill();
        path.move_to(self.p(At(vessel.x, surface(vessel.x))));
        for step in 1..=16 {
            let x = vessel.x + vessel.w * step as f32 / 16.;
            path.line_to(self.p(At(x, surface(x))));
        }
        path.line_to(self.p(At(vessel.right(), vessel.bottom() - radius)));
        path.curve_to(
            self.p(At(vessel.right() - radius, vessel.bottom())),
            self.p(At(vessel.right(), vessel.bottom())),
        );
        path.line_to(self.p(At(vessel.x + radius, vessel.bottom())));
        path.curve_to(
            self.p(At(vessel.x, vessel.bottom() - radius)),
            self.p(At(vessel.x, vessel.bottom())),
        );
        path.close();
        self.path(path, color);
    }
}

/// Where the dots of a round heap go: evenly, whatever their number.
pub fn heap(index: usize, count: usize, radius: f32) -> At {
    let turn = index as f32 * 2.399_963;
    let far = ((index as f32 + 0.5) / count.max(1) as f32).sqrt() * radius;
    At(far * turn.cos(), far * turn.sin())
}
