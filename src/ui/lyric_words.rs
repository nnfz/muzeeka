// SPDX-License-Identifier: GPL-3.0-or-later
//
// Word-by-word karaoke animation ported from Sonora
// (https://github.com/sonorahq/sonora, crates/views/src/chrome/aside/verse.rs).
// The timing, curves and constants are Sonora's. The painting is rewritten for
// gpui-ce: glyph transforms, content mask fades and filter layers.

//! A fill with a soft edge crosses each row. Words rise as it reaches them, held
//! syllables glow, and long ones swell letter by letter.

use gpui::{
    ease_in_out, point, px, Bounds, ContentMask, Corners, Edges, Filter, Hsla, Pixels,
    SharedString, TextAlign, Window,
};

/// Width of the soft edge of the fill, relative to the font size.
const REVEAL: f32 = 1.2;
/// How far a sung word stands above its line, relative to the font size.
const LETTER_RISE: f32 = 0.07;
/// The shortest time a word takes to rise.
const RISE_LEAST: f64 = 1100.0;
/// A syllable held this long starts to glow, and one held `GLOW_LONG` glows fully.
const GLOW_SHORT: f64 = 600.0;
const GLOW_LONG: f64 = 1200.0;
const GLOW: f32 = 0.25;
const GLOW_BLUR: f32 = 0.14;
const GLOW_BLUR_LEAST: f32 = 4.0;
/// A syllable held this long brightens over the first half of its hold.
const GLOW_LONGEST: f64 = 2200.0;
const GLOW_MOST: f32 = 0.35;
/// How see-through a glowing letter turns at `GLOW_MOST`.
const GLOW_SEE: f32 = 0.12;
const GLOW_FADE: f64 = 400.0;
/// A syllable held this long starts to swell, and one held `SWELL_LONG` swells fully.
const SWELL_SHORT: f64 = 1500.0;
const SWELL_LONG: f64 = 2500.0;
const SWELL: f32 = 0.1;
/// How far a swollen word inside its row may reach past either end, relative to
/// the font size.
const SWELL_ROOM: f32 = 0.1;
/// Distance from the middle of the line down to the baseline, relative to the
/// font size. A swollen letter grows up from its baseline.
const BASELINE: f32 = 0.35;
const SWELL_SETTLE: f64 = 700.0;
const SWELL_GROW: f64 = 0.5;
const SWELL_SPREAD: f64 = 0.35;
const SWELL_WAVE: f64 = 150.0;
/// How much faster than the song's median word the fill may run.
const PACE_HEADROOM: f64 = 2.0;
/// Letters a second the pace limit never drops below.
const PACE_LEAST: f64 = 10.0;
/// The furthest the fill may fall behind the singing to keep to the limit.
const PACE_LAG: f64 = 400.0;
/// Room around a letter so its clip never cuts it, relative to the font size.
const BLEED: f32 = 0.5;

/// When something is sung, start and end in milliseconds.
pub type Span = (f64, f64);

/// The window the fill crosses a word in. A rest after the word ends it there.
pub fn window_of(word: Span, next_start: Option<f64>, line_start: Option<f64>) -> Span {
    let start = line_start.map_or(word.0, |line| line.min(word.0));
    let sung = word.1.max(start);
    let end = match next_start {
        Some(next) if sung > start => next.max(start).min(sung),
        Some(next) => next.max(start),
        None => sung,
    };
    (start, end)
}

fn letters_in(text: &str) -> usize {
    text.trim().chars().count().max(1)
}

/// The fastest the fill may run in this song, in letters a second.
pub fn pace_limit<'a>(words: impl Iterator<Item = (&'a str, Span)>) -> f64 {
    let mut paces: Vec<f64> = words
        .map(|(text, (from, to))| letters_in(text) as f64 / ((to - from) / 1000.0).max(0.01))
        .collect();
    if paces.is_empty() {
        return f64::INFINITY;
    }
    let middle = paces.len() / 2;
    let (_, median, _) = paces.select_nth_unstable_by(middle, f64::total_cmp);
    (*median * PACE_HEADROOM).max(PACE_LEAST)
}

/// Retimes windows so a word timed too fast spreads into the words after it.
pub fn paced(windows: &mut [Span], texts: &[&str], pace: f64) {
    if !pace.is_finite() {
        return;
    }
    let mut free = 0.0f64;
    for ((start, end), text) in windows.iter_mut().zip(texts) {
        let begin = start.max(free).min(*start + PACE_LAG);
        let least = letters_in(text) as f64 / pace * 1000.0;
        let finish = (begin + least).min(*end + PACE_LAG).max(*end).max(begin);
        free = finish;
        (*start, *end) = (begin, finish);
    }
}

fn progress(start: f64, end: f64, now: f64) -> f32 {
    if now < start {
        0.0
    } else if now >= end {
        1.0
    } else {
        ((now - start) / (end - start)).clamp(0.0, 1.0) as f32
    }
}

fn rising(start: f64, end: f64, now: f64) -> f32 {
    let p = progress(start, start + (end - start).max(RISE_LEAST), now);
    1.0 - (1.0 - p) * (1.0 - p)
}

fn glowing(start: f64, end: f64, held: f64, now: f64) -> f32 {
    let weight = ((held - GLOW_SHORT) / (GLOW_LONG - GLOW_SHORT)).clamp(0.0, 1.0) as f32;
    if weight <= 0.0 || now < start {
        return 0.0;
    }
    let sung = (end - start).max(0.0);
    let gone = ease_in_out(progress(end, end + (sung / 3.0).min(GLOW_FADE), now));
    let longer =
        ease_in_out(((held - GLOW_LONG) / (GLOW_LONGEST - GLOW_LONG)).clamp(0.0, 1.0) as f32);
    let brighten = ease_in_out(progress(start, start + sung / 2.0, now));
    (GLOW * weight + (GLOW_MOST - GLOW) * longer * brighten) * (1.0 - gone)
}

fn swelling(start: f64, end: f64, held: f64, now: f64, letter: usize, letters: usize) -> f32 {
    let weight =
        ease_in_out(((held - SWELL_SHORT) / (SWELL_LONG - SWELL_SHORT)).clamp(0.0, 1.0) as f32);
    if weight <= 0.0 {
        return 0.0;
    }
    let sung = (end - start).max(0.0);
    let along = letter as f64 / letters.max(1) as f64;
    let from = start + sung * SWELL_SPREAD * along;
    let grow = ease_in_out(progress(from, from + sung * SWELL_GROW, now));
    let back = end + SWELL_WAVE * along;
    let settle = ease_in_out(progress(back, back + SWELL_SETTLE, now));
    SWELL * weight * grow * (1.0 - settle)
}

/// The value at `at` of a monotone cubic through rising (time, x) pairs.
fn monotone(keys: &[(f64, f32)], at: f64) -> f32 {
    let (Some(&(first, _)), Some(&(end, last))) = (keys.first(), keys.last()) else {
        return 0.0;
    };
    if at <= first {
        return 0.0;
    }
    if at >= end {
        return last;
    }
    let segment = keys.windows(2).position(|pair| at < pair[1].0).unwrap_or(0);
    let span = |i: usize| (keys[i + 1].0 - keys[i].0) as f32;
    let slope = |i: usize| (keys[i + 1].1 - keys[i].1) / span(i).max(f32::EPSILON);
    let tangent = |i: usize| {
        if i == 0 || i + 1 >= keys.len() {
            return 0.0;
        }
        let (before, after) = (slope(i - 1), slope(i));
        if before <= 0.0 || after <= 0.0 {
            return 0.0;
        }
        let (left, right) = (span(i - 1), span(i));
        let (w1, w2) = (2.0 * right + left, right + 2.0 * left);
        (w1 + w2) / (w1 / before + w2 / after)
    };
    let (t0, x0) = keys[segment];
    let x1 = keys[segment + 1].1;
    let h = span(segment).max(f32::EPSILON);
    let s = (((at - t0) as f32) / h).clamp(0.0, 1.0);
    let (s2, s3) = (s * s, s * s * s);
    (2.0 * s3 - 3.0 * s2 + 1.0) * x0
        + (s3 - 2.0 * s2 + s) * h * tangent(segment)
        + (-2.0 * s3 + 3.0 * s2) * x1
        + (s3 - s2) * h * tangent(segment + 1)
}

/// How far the fill has reached across one row.
#[derive(Clone, Copy)]
pub struct Reveal {
    /// Right end of the soft edge, from the start of the row.
    reach: f32,
    /// Where the fill is as the words are timed.
    front: f32,
    soft: f32,
}

/// `parts` are the timed pieces of a row: window, left x and right x.
pub fn reveal(parts: impl Iterator<Item = (Span, f32, f32)>, now: f64, font: f32) -> Reveal {
    let mut keys: Vec<(f64, f32)> = Vec::new();
    let mut width = 0.0f32;
    let mut key = |at: f64, x: f32| match keys.last_mut() {
        Some(last) if at <= last.0 => last.1 = last.1.max(x),
        _ => {
            let x = keys.last().map_or(0.0, |last| last.1).max(x);
            keys.push((at, x));
        }
    };
    for ((start, end), from, to) in parts {
        key(start, from);
        key(end.max(start), to);
        width = width.max(to);
    }
    let front = monotone(&keys, now);
    let soft = font * REVEAL;
    // Stretched so the soft edge starts before the first letter and ends past the last.
    let reach = if width > 0.0 {
        front * (width + soft) / width
    } else {
        0.0
    };
    Reveal { reach, front, soft }
}

/// One timed piece of a word.
pub struct Piece {
    pub text: SharedString,
    pub window: Span,
    pub width: f32,
}

/// What a karaoke word needs while its line is sung.
#[derive(Clone, Copy)]
pub struct Singing {
    pub now: f64,
    pub reveal: Reveal,
    /// Left edge of the word from the start of its row.
    pub x: f32,
    /// The last word of a row swells into the free room after it.
    pub ends_row: bool,
    /// Color of sung letters. Its alpha fades as the line is left behind.
    pub lit: Hsla,
    /// Scales the rise and swell down with that fade.
    pub settle: f32,
}

/// A word of a word-synced line. It takes the same box whether or not it is being
/// sung, so a line never moves when its karaoke starts or ends.
pub struct Word {
    pub pieces: Vec<Piece>,
    pub font: f32,
    pub line_height: f32,
    /// Color of letters that are not sung.
    pub base: Hsla,
    pub singing: Option<Singing>,
    /// Pulls the next word closer, for words written without a space.
    pub pull: f32,
}

struct Letter {
    text: SharedString,
    /// Left edge from the start of the word.
    x: f32,
    width: f32,
    /// When the rise of this letter's unit runs.
    unit: Span,
}

fn joins_letters(ch: char) -> bool {
    // Hebrew, Arabic and Indic scripts break apart when shaped letter by letter.
    matches!(ch as u32, 0x0590..=0x08FF | 0x0900..=0x0DFF | 0xFB1D..=0xFEFC)
}

fn combining(ch: char) -> bool {
    matches!(ch as u32, 0x0300..=0x036F | 0x200D | 0xFE00..=0xFE0F)
}

fn shape(window: &mut Window, text: SharedString, font: f32, color: Hsla) -> gpui::ShapedLine {
    let run = gpui::TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color,
        ..Default::default()
    };
    window.text_system().shape_line(text, px(font), &[run])
}

impl Word {
    fn width(&self) -> f32 {
        self.pieces.iter().map(|piece| piece.width).sum()
    }

    fn letters(&self, window: &mut Window) -> Vec<Letter> {
        let mut letters = Vec::new();
        let mut left = 0.0;
        for piece in &self.pieces {
            let text = piece.text.as_ref();
            let mut starts: Vec<usize> = if text.chars().any(joins_letters) {
                vec![0]
            } else {
                text.char_indices()
                    .filter(|&(i, ch)| i == 0 || !combining(ch))
                    .map(|(i, _)| i)
                    .collect()
            };
            starts.push(text.len());
            let count = starts.len() - 1;
            // CJK timed as one syllable rises character by character.
            let split = count > 1 && text.chars().all(|ch| ch as u32 >= 0x2E80);
            let mut width_of = |part: &str| {
                let part = SharedString::from(part.to_string());
                shape(window, part, self.font, self.base).width().as_f32()
            };
            // The text up to and including a letter, less the letter itself, keeps
            // the kerning against the letter before it ("Yo", "Ta").
            let xs: Vec<f32> = starts
                .windows(2)
                .map(|pair| match pair[0] {
                    0 => 0.0,
                    from => width_of(&text[..pair[1]]) - width_of(&text[from..pair[1]]),
                })
                .collect();
            for (n, pair) in starts.windows(2).enumerate() {
                let x = xs[n];
                let end = xs.get(n + 1).copied().unwrap_or(piece.width);
                let (start, stop) = piece.window;
                let step = (stop - start) / count as f64;
                letters.push(Letter {
                    text: SharedString::from(text[pair[0]..pair[1]].to_string()),
                    x: left + x,
                    width: end - x,
                    unit: if split {
                        (start + step * n as f64, start + step * (n + 1) as f64)
                    } else {
                        (0.0, 0.0)
                    },
                });
            }
            left += piece.width;
        }
        letters
    }

    fn paint_text(
        &self,
        text: &SharedString,
        origin: gpui::Point<Pixels>,
        color: Hsla,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let line = shape(window, text.clone(), self.font, color);
        // A glyph that fails to rasterize is skipped, as in gpui's own text element.
        let _ = line.paint(
            origin,
            px(self.line_height),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    fn paint_singing(
        &self,
        bounds: Bounds<Pixels>,
        singing: Singing,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let Singing {
            now,
            reveal,
            x: word_x,
            ends_row,
            lit,
            settle,
        } = singing;
        let letters = self.letters(window);
        let width = self.width();
        // A word sung in syllables rises, glows and swells once, as a whole.
        let (Some(first), Some(last)) = (self.pieces.first(), self.pieces.last()) else {
            return;
        };
        let (start, end) = (first.window.0, last.window.1);
        let held = self
            .pieces
            .iter()
            .map(|piece| piece.window.1 - piece.window.0)
            .fold(0.0, f64::max);
        let factor = window.scale_factor();
        let rise = (self.font * LETTER_RISE * factor).round().max(1.0) / factor;
        let glow = glowing(start, end, held, now);
        let bleed = self.font * BLEED;
        let left = bounds.origin.x.as_f32();
        let top = bounds.origin.y.as_f32();
        let anchor_x = left + if ends_row { 0.0 } else { width * 0.5 };
        let anchor_y = top + self.line_height * 0.5 + self.font * BASELINE;
        let room = if ends_row {
            1.0
        } else {
            (SWELL_ROOM * 2.0 * self.font / width.max(1.0) / SWELL).min(1.0)
        };
        let count = letters.len();
        // Per letter: scale, lift and glow.
        let moves: Vec<(f32, f32, f32)> = letters
            .iter()
            .enumerate()
            .map(|(n, letter)| {
                let (from, to) = if letter.unit.1 > letter.unit.0 {
                    letter.unit
                } else {
                    (start, end)
                };
                let scale = 1.0 + room * swelling(start, end, held, now, n, count) * settle;
                let lift = rise * rising(from, to, now) * settle;
                let crossed = if letter.width > 0.0 {
                    ((reveal.front - word_x - letter.x) / letter.width).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (scale, lift, glow * ease_in_out(crossed))
            })
            .collect();
        let transform = |scale: f32, lift: f32| {
            let at = |x: f32, y: f32| {
                point(
                    gpui::ScaledPixels(x * factor),
                    gpui::ScaledPixels(y * factor),
                )
            };
            gpui::TransformationMatrix::unit()
                .translate(at(anchor_x, anchor_y - lift))
                .scale(gpui::size(scale, scale))
                .translate(at(-anchor_x, -anchor_y))
        };
        let origin = |letter: &Letter| point(px(left + letter.x), px(top));

        if moves.iter().any(|&(_, _, glow)| glow > 0.0) {
            let blur = (self.font * GLOW_BLUR).max(GLOW_BLUR_LEAST);
            let halo = bounds.dilate(px(blur * 3.0));
            // A CSS shadow blur is twice the gaussian radius a filter takes.
            window.with_filter_layer(
                halo,
                Corners::default(),
                0.0,
                &[Filter::Blur(px(blur * 0.5))],
                |window| {
                    for (letter, &(scale, lift, glow)) in letters.iter().zip(&moves) {
                        if glow <= 0.0 {
                            continue;
                        }
                        let mut color = lit;
                        color.alpha *= glow;
                        window.with_glyph_transform(transform(scale, lift), |window| {
                            self.paint_text(&letter.text, origin(letter), color, window, cx);
                        });
                    }
                },
            );
        }

        for (letter, &(scale, lift, glow)) in letters.iter().zip(&moves) {
            let at = origin(letter);
            let reached = reveal.reach - word_x - letter.x;
            let full = reveal.reach > 0.0 && reached - reveal.soft >= letter.width + bleed;
            let partly = reveal.reach > 0.0 && !full && reached > -bleed;
            let mut color = lit;
            color.alpha *= 1.0 - GLOW_SEE * (glow / GLOW_MOST).min(1.0);
            window.with_glyph_transform(transform(scale, lift), |window| {
                self.paint_text(&letter.text, at, self.base, window, cx);
                if full {
                    self.paint_text(&letter.text, at, color, window, cx);
                } else if partly {
                    // The mask is not transformed, so it follows the swell by hand.
                    let edge = anchor_x + (at.x.as_f32() + reached - anchor_x) * scale;
                    let from = at.x.as_f32() - bleed * 2.0;
                    let mask = ContentMask {
                        bounds: Bounds::from_corners(
                            point(px(from), px(top - bleed)),
                            point(px(edge.max(from)), px(top + self.line_height + bleed)),
                        ),
                        fade_out: Edges {
                            right: px(reveal.soft * scale),
                            ..Default::default()
                        },
                    };
                    window.with_content_mask(Some(mask), |window| {
                        self.paint_text(&letter.text, at, color, window, cx);
                    });
                }
            });
        }
    }
}

impl gpui::IntoElement for Word {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Word {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        let mut style = gpui::Style::default();
        style.size.width = px(self.width()).into();
        style.size.height = px(self.line_height).into();
        style.flex_shrink = 0.0;
        style.margin.right = px(-self.pull).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout: &mut (),
        _window: &mut Window,
        _cx: &mut gpui::App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        match self.singing {
            Some(singing) => self.paint_singing(bounds, singing, window, cx),
            None => {
                let mut x = bounds.origin.x;
                for piece in &self.pieces {
                    let at = point(x, bounds.origin.y);
                    self.paint_text(&piece.text, at, self.base, window, cx);
                    x += px(piece.width);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rest_ends_the_fill_with_its_word() {
        assert_eq!(
            window_of((1000.0, 1200.0), Some(3000.0), None),
            (1000.0, 1200.0)
        );
        assert_eq!(
            window_of((1000.0, 1000.0), Some(1500.0), None),
            (1000.0, 1500.0)
        );
        assert_eq!(
            window_of((1000.0, 1200.0), None, Some(800.0)),
            (800.0, 1200.0)
        );
    }

    #[test]
    fn a_word_timed_too_fast_spreads_into_the_next() {
        let mut windows = [(0.0, 50.0), (50.0, 1000.0)];
        paced(&mut windows, &["hello", "you"], 10.0);
        assert_eq!(windows[0], (0.0, 450.0));
        assert_eq!(windows[1], (450.0, 1000.0));
    }

    #[test]
    fn the_fill_starts_dark_and_ends_past_the_row() {
        let parts = || [((1000.0, 2000.0), 0.0, 100.0)].into_iter();
        assert_eq!(reveal(parts(), 1000.0, 40.0).reach, 0.0);
        let done = reveal(parts(), 2000.0, 40.0);
        assert_eq!(done.reach - done.soft, 100.0);
    }

    #[test]
    fn only_held_syllables_glow_and_swell() {
        assert_eq!(glowing(0.0, 500.0, 500.0, 250.0), 0.0);
        assert!(glowing(0.0, 2000.0, 2000.0, 1500.0) > 0.0);
        assert_eq!(swelling(0.0, 1000.0, 1000.0, 500.0, 0, 3), 0.0);
        assert!(swelling(0.0, 3000.0, 3000.0, 2000.0, 0, 3) > 0.0);
    }
}
