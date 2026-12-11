use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    canvas, div, img, linear_color_stop, linear_gradient, point, prelude::*, px, AnimationExt,
    AnyElement, BoxShadow, Context, Hsla, Image, MouseButton, ObjectFit, SharedString,
    SpringAnimation, SpringConfig, Window, WindowControlArea,
};

use crate::ui::components::LikeButton;
use crate::ui::cover::cover_art;
use crate::ui::icons::{self, icon};
use crate::ui::lyric_motion::{self, LineMotion};
use crate::ui::lyric_words;
use crate::ui::lyrics::{self, LyricLine, Lyrics, SyncType};
use crate::ui::main_window::MainWindow;
use crate::ui::session::{self, TrackId};
use crate::ui::theme;

const APPEAR_SEC: f32 = 0.48;
const CLOSE_SEC: f32 = 0.32;
const CHROME_IDLE: Duration = Duration::from_millis(1800);
const PANEL_LINGER: Duration = Duration::from_millis(900);
const PANEL_SLIDE_PX: f32 = 196.;
const BACKDROP_FADE_SEC: f32 = 0.7;
const TOP_BAR_H: f32 = 48.;
const BOTTOM_CHROME_H: f32 = 128.;

const WHEEL_MOVE_SEC: f32 = 0.28;
const USER_HOLD: Duration = Duration::from_secs(3);
const COLUMN_TOP_PAD: f32 = 80.;
const CLOCK_LATE_S: f64 = 0.06;

/// Braccato `--blyrics-line-height`.
const LINE_HEIGHT: f32 = 1.2;
const BACKGROUND_SCALE: f32 = 0.65;
/// Backing under a lead line. A line that is only backing keeps the line alpha.
const BACKGROUND_OPACITY: f32 = 0.7;
/// `--blyrics-padding: 2rem`. Two lines leave twice this much air between them.
const LINE_PAD: f32 = 18.;
/// Padding of the hover box around a lyric line's own text. The row keeps the
/// rest of `LINE_PAD`, so line spacing and text position do not change.
const LINE_HOVER_PAD_X: f32 = 14.;
const LINE_HOVER_PAD_Y: f32 = 8.;
const WORD_SPACE_EM: f32 = 0.26;
/// Blur in px for a line this many rows from the sung one, capped at the last.
const BLUR_BY_DISTANCE: [f32; 4] = [0.0, 0.9, 1.8, 2.6];
const BLUR_EASE_MS: f64 = 380.0;
/// A blur below this is not worth an offscreen pass.
const BLUR_MIN_PX: f32 = 0.2;
/// Share of the lyric column's height over which lines fade at the top and bottom.
const EDGE_FADE: f32 = 0.2;
/// Credits under the lyrics.
const CREDIT_H: f32 = 72.;

pub(crate) struct Fullscreen {
    open: bool,
    opened_at: Instant,
    closing_at: Option<Instant>,
    close_from: f32,
    show_lyrics: bool,
    panel_toggled: Instant,
    last_move: Instant,
    chrome_hover: bool,
    lyrics: HashMap<TrackId, LyricsEntry>,
    loading: HashSet<TrackId>,
    backdrop: Backdrop,
    scroll: LyricScroll,
    measure: Rc<RefCell<Measure>>,
    clock: Clock,
    drift: f64,
    drift_at: Instant,
    full_covers: HashMap<PathBuf, PathBuf>,
    groups: GroupCache,
    /// Frames left to lay out off-screen rows in full instead of as placeholders.
    full_frames: u8,
    scale_track: Option<TrackId>,
    scales: Vec<ScaleAnim>,
    blurs: Vec<ScaleAnim>,
}

#[derive(Clone)]
struct ScaleAnim {
    from: f32,
    to: f32,
    started: Instant,
}

#[derive(Default)]
struct GroupCache {
    key: Option<(TrackId, usize)>,
    lines: Vec<(Vec<Group>, Vec<Group>)>,
    /// Quantized font and column width the row breaks were measured at.
    wrap_key: Option<(i32, i32)>,
    wraps: Vec<LineWrap>,
}

struct LineWrap {
    main_track: Option<Track>,
    back_track: Option<Track>,
    main: Vec<Vec<usize>>,
    back: Vec<Vec<usize>>,
}

#[cfg_attr(not(test), allow(dead_code))]
fn scale_value(anim: &ScaleAnim, now: Instant) -> f32 {
    eased_value(anim, now, lyric_motion::LINE_SCALE_MS)
}

fn eased_value(anim: &ScaleAnim, now: Instant, dur_ms: f64) -> f32 {
    let t = now.saturating_duration_since(anim.started).as_secs_f64() / (dur_ms / 1000.0);
    let t = t.clamp(0.0, 1.0) as f32;
    anim.from + (anim.to - anim.from) * lyric_motion::EASE.at(t)
}

/// Eases `anims[index]` toward `target` over `dur_ms`. A new target starts from
/// the value on screen, so a change mid-ease does not jump.
fn step_anim(
    anims: &mut Vec<ScaleAnim>,
    index: usize,
    target: f32,
    now: Instant,
    dur_ms: f64,
) -> f32 {
    if index >= anims.len() {
        anims.resize(
            index + 1,
            ScaleAnim {
                from: target,
                to: target,
                started: now - Duration::from_secs(1),
            },
        );
    }
    if (anims[index].to - target).abs() > 0.0008 {
        let shown = eased_value(&anims[index], now, dur_ms);
        anims[index] = ScaleAnim {
            from: shown,
            to: target,
            started: now,
        };
    }
    eased_value(&anims[index], now, dur_ms)
}

impl Fullscreen {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            open: false,
            opened_at: now,
            closing_at: None,
            close_from: 1.0,
            show_lyrics: true,
            panel_toggled: now,
            last_move: now,
            chrome_hover: false,
            lyrics: HashMap::new(),
            loading: HashSet::new(),
            backdrop: Backdrop::default(),
            scroll: LyricScroll::default(),
            measure: Rc::new(RefCell::new(Measure::default())),
            clock: Clock::default(),
            drift: 0.0,
            drift_at: now,
            full_covers: HashMap::new(),
            groups: GroupCache::default(),
            full_frames: 3,
            scale_track: None,
            scales: Vec::new(),
            blurs: Vec::new(),
        }
    }

    /// Paint scale follows the target over [`lyric_motion::LINE_SCALE_MS`].
    /// A seek changes the target at once, and the line still eases instead of jumping.
    fn step_scale(&mut self, index: usize, target: f32, now: Instant) -> f32 {
        step_anim(
            &mut self.scales,
            index,
            target,
            now,
            lyric_motion::LINE_SCALE_MS,
        )
    }

    /// Blur radius follows the line's distance from the sung one, easing so a
    /// line change does not pop the blur.
    fn step_blur(&mut self, index: usize, target: f32, now: Instant) -> f32 {
        step_anim(&mut self.blurs, index, target, now, BLUR_EASE_MS)
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    fn appear(&self, now: Instant) -> f32 {
        match self.closing_at {
            Some(at) => {
                let t = (now.duration_since(at).as_secs_f32() / CLOSE_SEC).min(1.0);
                self.close_from * (1.0 - ease_out_cubic(t))
            }
            None => {
                let t = (now.duration_since(self.opened_at).as_secs_f32() / APPEAR_SEC).min(1.0);
                ease_out_cubic(t)
            }
        }
    }

    fn line_offsets(
        &mut self,
        track: TrackId,
        lines: &[LyricLine],
        scroll_time: f64,
        untimed: bool,
    ) -> Option<Vec<f32>> {
        let now = Instant::now();
        let count = lines.len();
        let measure = self.measure.clone();
        let mut m = measure.borrow_mut();
        let s = &mut self.scroll;
        if s.track != Some(track) || s.count != count {
            *s = LyricScroll {
                track: Some(track),
                count,
                ..LyricScroll::default()
            };
            m.tops = vec![0.; count];
            m.heights = vec![0.; count];
        }
        if !m.valid(count) {
            m.applied = vec![0.; count];
            return None;
        }
        if s.shifts.len() != count {
            s.shifts = (0..count).map(|_| Vec::new()).collect();
        }
        for row in &mut s.shifts {
            row.retain(|shift| shift.alive(now));
        }
        if untimed {
            if !s.placed {
                s.glide = Glide::rest(0.0);
                s.placed = true;
            }
            let values = s.visuals(now);
            m.applied = values.clone();
            return Some(values);
        }

        let resume = s.user.is_some_and(|at| now.duration_since(at) > USER_HOLD);
        let held = s.user.is_some() && !resume;
        if held && s.placed {
            s.last_time = Some(scroll_time);
            let values = s.visuals(now);
            m.applied = values.clone();
            return Some(values);
        }
        if resume {
            s.user = None;
        }

        let boxes: Vec<lyric_motion::LyricBox> = (0..count)
            .map(|index| lyric_motion::LyricBox {
                time: lines[index].start_ms as f64 / 1000.0,
                duration: lines[index].duration_ms as f64 / 1000.0,
                top: m.tops[index],
                height: m.heights[index],
            })
            .collect();
        let jumped = s
            .last_time
            .is_some_and(|previous| (scroll_time - previous).abs() > 0.5);
        let force = s.force || jumped || resume;
        let Some(plan) =
            lyric_motion::plan_scroll(&boxes, scroll_time, m.view_h, &s.group, s.pinned, force)
        else {
            return None;
        };
        let current = s.glide.pos(now);
        if !s.placed {
            s.glide = Glide::rest(plan.target);
            s.group = plan.active;
            s.pinned = plan.pin;
            s.placed = true;
            s.force = false;
        } else if plan.commit {
            let delta = plan.target - current;
            // The scroll position jumps, and each visible line starts translated by
            // the same distance so the picture does not move. The translation then
            // eases to zero on its own duration. A later scroll adds another
            // translation instead of restarting the one already running.
            if delta.abs() > 2.0 {
                let distance = delta.abs();
                let step = lyric_motion::neighbor_step(&boxes, plan.focus);
                let view_h = m.view_h;
                for index in 0..count {
                    let line = &boxes[index];
                    if !lyric_motion::line_crosses_scroll(
                        line.top,
                        line.height,
                        current,
                        plan.target,
                        view_h,
                    ) {
                        continue;
                    }
                    let relative = index as i32 - plan.focus as i32;
                    s.shifts[index].push(Shift {
                        from: delta,
                        start: now,
                        dur: lyric_motion::line_shift_ms(
                            relative,
                            delta,
                            distance,
                            step,
                            plan.natural,
                        ) / 1000.0,
                    });
                }
            }
            s.glide = Glide::rest(plan.target);
            s.group = plan.active;
            s.pinned = plan.pin;
            s.force = false;
        } else if s.group == plan.active
            && s.shifts.iter().all(|row| row.is_empty())
            && s.glide.done(now)
            && (plan.target - current).abs() > 8.0
        {
            // The lookahead already moves the target. Following it here snapped
            // the line change instead of letting the commit slide. A drift with
            // the same group is the layout changing under a scroll that is done.
            s.glide = Glide::rest(plan.target);
        }
        s.last_time = Some(scroll_time);
        let values = s.visuals(now);
        m.applied = values.clone();
        Some(values)
    }

    fn wheel(&mut self, delta: f32, untimed: bool) {
        let m = self.measure.borrow();
        let count = m.tops.len();
        if !m.valid(count) || self.scroll.count != count || !self.scroll.placed {
            return;
        }
        let now = Instant::now();
        let (lo, hi) = scroll_range(&m, untimed);
        let s = &mut self.scroll;
        let current = s.glide.pos(now);
        s.glide = Glide {
            from: current,
            to: (current - delta).clamp(lo, hi),
            start: now,
            dur: WHEEL_MOVE_SEC,
        };
        s.user = Some(now);
    }
}

struct LyricsEntry {
    lyrics: Option<Arc<Lyrics>>,
    stamp: Option<(PathBuf, Option<SystemTime>)>,
    checked: Instant,
}

fn stamp_of(path: Option<&Path>) -> Option<(PathBuf, Option<SystemTime>)> {
    path.map(|path| {
        let modified = std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok();
        (path.to_path_buf(), modified)
    })
}

#[derive(Default)]
struct Clock {
    shown: f64,
    real: f64,
    at: Option<Instant>,
    track: Option<TrackId>,
    playing: bool,
}

impl Clock {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn time(&mut self, track: Option<TrackId>, real: f64, playing: bool) -> f64 {
        let now = Instant::now();
        let switched = self.at.is_none() || self.track != track || self.playing != playing;
        let dt = self
            .at
            .map(|at| now.saturating_duration_since(at).as_secs_f64().min(0.25))
            .unwrap_or(0.0);
        if !playing || switched {
            self.shown = real;
        } else if real != self.real {
            let predicted = self.shown + dt;
            let error = real - predicted;
            // A sample that arrives a little late must not pull the lyric clock backwards.
            // A seek, or a sample that is ahead, is taken whole.
            if error < -0.001 && error > -CLOCK_LATE_S {
                self.shown = predicted + error * 0.15;
            } else {
                self.shown = real;
            }
        } else {
            self.shown += dt;
        }
        self.real = real;
        self.track = track;
        self.playing = playing;
        self.at = Some(now);
        self.shown
    }
}

#[derive(Clone, Copy)]
struct Glide {
    from: f32,
    to: f32,
    start: Instant,
    dur: f32,
}

impl Default for Glide {
    fn default() -> Self {
        Self::rest(0.0)
    }
}

impl Glide {
    fn rest(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start: Instant::now(),
            dur: 0.0,
        }
    }

    fn pos(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32();
        if self.dur <= 0.0 || t >= self.dur {
            return self.to;
        }
        self.from + (self.to - self.from) * ease_out_cubic(t / self.dur)
    }

    fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start).as_secs_f32() >= self.dur
    }
}

struct Shift {
    from: f32,
    start: Instant,
    dur: f32,
}

impl Shift {
    fn value(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32();
        if self.dur <= 0.0 || t >= self.dur {
            return 0.0;
        }
        self.from * (1.0 - lyric_motion::SCROLL_EASE.at(t / self.dur))
    }

    fn alive(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start).as_secs_f32() < self.dur
    }
}

#[derive(Default)]
struct LyricScroll {
    track: Option<TrackId>,
    count: usize,
    glide: Glide,
    shifts: Vec<Vec<Shift>>,
    group: Vec<usize>,
    pinned: Option<usize>,
    last_time: Option<f64>,
    user: Option<Instant>,
    force: bool,
    placed: bool,
}

impl LyricScroll {
    fn visuals(&self, now: Instant) -> Vec<f32> {
        (0..self.count)
            .map(|index| {
                let extra: f32 = self.shifts[index]
                    .iter()
                    .map(|shift| shift.value(now))
                    .sum();
                self.glide.pos(now) - extra
            })
            .collect()
    }

    fn animating(&self, now: Instant) -> bool {
        !self.glide.done(now)
            || self
                .shifts
                .iter()
                .any(|row| row.iter().any(|shift| shift.alive(now)))
    }
}

#[derive(Default)]
struct Measure {
    view_top: f32,
    view_h: f32,
    tops: Vec<f32>,
    heights: Vec<f32>,
    applied: Vec<f32>,
    /// Height of the credit block after the last line, zero without one.
    credit_h: f32,
    /// Lyric line under the pointer. It is shown without blur.
    hovered: Option<usize>,
}

impl Measure {
    fn valid(&self, count: usize) -> bool {
        count > 0
            && self.view_h > 0.0
            && self.tops.len() == count
            && self.heights.len() == count
            && self.heights.iter().all(|height| *height > 0.0)
    }

    fn content_h(&self) -> f32 {
        match (self.tops.last(), self.heights.last()) {
            (Some(top), Some(height)) => top + height,
            _ => 0.0,
        }
    }
}

fn scroll_range(m: &Measure, untimed: bool) -> (f32, f32) {
    let content = m.content_h();
    if untimed || m.tops.is_empty() {
        let end = if m.credit_h > 0.0 {
            content + m.credit_h - m.view_h
        } else {
            content - m.view_h * 0.7
        };
        return (0.0, end.max(0.0));
    }
    let place = |index: usize| {
        m.tops[index] + m.heights[index] * 0.5 - m.view_h * lyric_motion::TARGET_RATIO
    };
    let lo = place(0);
    let mut hi = place(m.tops.len() - 1).max(lo);
    if m.credit_h > 0.0 {
        hi = hi.max(content + m.credit_h - m.view_h);
    }
    (lo, hi)
}

#[derive(Default)]
struct Backdrop {
    key: Option<PathBuf>,
    current: Option<(Arc<Image>, Instant)>,
    previous: Option<Arc<Image>>,
    cache: HashMap<PathBuf, Option<Arc<Image>>>,
    pending: HashSet<PathBuf>,
}

impl Backdrop {
    fn fade(&self, now: Instant) -> f32 {
        self.current
            .as_ref()
            .map(|(_, at)| {
                let t = (now.duration_since(*at).as_secs_f32() / BACKDROP_FADE_SEC).min(1.0);
                ease_out_cubic(t)
            })
            .unwrap_or(1.0)
    }
}

fn blur_cover(path: &Path) -> Option<Arc<Image>> {
    let source = image::open(path).ok()?;
    let small = source.resize_exact(72, 72, image::imageops::FilterType::Triangle);
    let blurred = small.blur(6.0).to_rgb8();
    let mut bytes = Vec::new();
    blurred
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .ok()?;
    Some(Arc::new(Image::from_bytes(gpui::ImageFormat::Png, bytes)))
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Group opacity only while it is actually partial. GPUI composites any
/// `opacity` below 1 through a full-viewport offscreen pass, including 0, so a
/// resting element is either painted plainly or not painted at all.
fn group_alpha<E: Styled>(el: E, alpha: f32) -> E {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha >= 0.999 {
        el
    } else if alpha <= 0.001 {
        el.invisible()
    } else {
        el.opacity(alpha)
    }
}

fn white_a(a: f32) -> Hsla {
    gpui::hsla(0., 0., 1., a)
}

fn black_a(a: f32) -> Hsla {
    gpui::hsla(0., 0., 0., a)
}

fn duration_secs(duration: f64) -> Option<u32> {
    (duration.is_finite() && duration > 0.0).then(|| duration.round() as u32)
}

fn duration_ms(duration: f64) -> u32 {
    if duration.is_finite() && duration > 0.0 {
        (duration * 1000.0).round() as u32
    } else {
        0
    }
}

struct Part {
    text: String,
    start_ms: f64,
    /// `None` when the file does not time this word on its own.
    end_ms: Option<f64>,
}

/// What word-by-word animation needs about one block of text: the window and
/// width of every part, group by group.
struct Track {
    windows: Vec<Vec<lyric_words::Span>>,
    widths: Vec<Vec<f32>>,
}

struct Group {
    parts: Vec<Part>,
    space_after: bool,
}

#[derive(Clone, Copy)]
enum Align {
    Start,
    Center,
    End,
}

#[derive(Clone, Copy)]
struct LineView {
    motion: LineMotion,
    now_ms: f64,
    base: f32,
    detailed: bool,
    /// Multiplied into the text color. An element `opacity` below 1 costs a
    /// full-viewport offscreen pass in GPUI, so fades are painted as ink alpha.
    alpha: f32,
    /// Viewport y of the top of this block's first text row, for the edge fade.
    y0: f32,
    /// Height of the lyric viewport. Zero turns the edge fade off.
    view_h: f32,
}

/// How visible text is at `y` in the viewport: it fades out toward the top and
/// bottom edges of the lyric column.
fn edge_alpha(y: f32, view_h: f32) -> f32 {
    if view_h <= 0.0 {
        return 1.0;
    }
    smoothstep(0.0, view_h * EDGE_FADE, y.min(view_h - y))
}

fn is_cjk(ch: char) -> bool {
    ch as u32 >= 0x2E80
}

fn groups_of(parts: Vec<Part>) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut current: Option<Group> = None;
    for part in parts {
        if part.text.starts_with(char::is_whitespace) {
            if let Some(mut group) = current.take() {
                group.space_after = true;
                groups.push(group);
            }
        }
        let ends_group = part.text.ends_with(char::is_whitespace);
        let core = part.text.trim().to_string();
        let split = core.chars().last().is_some_and(is_cjk);
        if !core.is_empty() {
            current
                .get_or_insert_with(|| Group {
                    parts: Vec::new(),
                    space_after: false,
                })
                .parts
                .push(Part { text: core, ..part });
        }
        if ends_group || split {
            if let Some(mut group) = current.take() {
                group.space_after = ends_group;
                groups.push(group);
            }
        }
    }
    groups.extend(current);
    groups
}

fn line_parts(text: &str, start_ms: f64) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut token = String::new();
    for ch in text.chars() {
        token.push(ch);
        if ch.is_whitespace() || is_cjk(ch) {
            parts.push(Part {
                text: std::mem::take(&mut token),
                start_ms,
                end_ms: None,
            });
        }
    }
    if !token.is_empty() {
        parts.push(Part {
            text: token,
            start_ms,
            end_ms: None,
        });
    }
    parts
}

fn backing_is_the_line(line: &LyricLine, backs: &[Part]) -> bool {
    if backs.is_empty() || line.parts.iter().any(|part| !part.background) {
        return false;
    }
    let backing: String = backs.iter().map(|part| part.text.as_str()).collect();
    let backing = backing.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = line.words.split_whitespace().collect::<Vec<_>>().join(" ");
    words.is_empty() || words == backing
}

fn line_groups(line: &LyricLine) -> (Vec<Group>, Vec<Group>) {
    let timed = |background: bool| -> Vec<Part> {
        line.parts
            .iter()
            .filter(|part| part.background == background)
            .map(|part| Part {
                text: part.words.clone(),
                start_ms: part.start_ms as f64,
                end_ms: Some(part.start_ms as f64 + part.duration_ms as f64),
            })
            .collect()
    };
    let backs = timed(true);
    let sung = timed(false);
    let main = if backing_is_the_line(line, &backs) {
        Vec::new()
    } else if !sung.is_empty() {
        // Word-by-word text: each word and syllable lights at its own time.
        groups_of(sung)
    } else {
        groups_of(line_parts(&line.words, line.start_ms as f64))
    };
    (main, groups_of(backs))
}

/// Fill windows of each timed part, or `None` when any part has no timing of its own.
fn word_windows(groups: &[Group], line_start: Option<f64>) -> Option<Vec<lyric_words::Span>> {
    let parts: Vec<&Part> = groups.iter().flat_map(|group| &group.parts).collect();
    if parts.is_empty() {
        return None;
    }
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            Some(lyric_words::window_of(
                (part.start_ms, part.end_ms?),
                parts.get(index + 1).map(|next| next.start_ms),
                line_start.filter(|_| index == 0),
            ))
        })
        .collect()
}

fn song_pace(lines: &[(Vec<Group>, Vec<Group>)]) -> f64 {
    lyric_words::pace_limit(lines.iter().flat_map(|(main, _)| {
        main.iter()
            .flat_map(|group| &group.parts)
            .map(|part| part.text.as_str())
            .zip(word_windows(main, None).unwrap_or_default())
    }))
}

fn track_of(
    window: &mut Window,
    groups: &[Group],
    line_start: f64,
    pace: f64,
    font_px: f32,
    weight: gpui::FontWeight,
) -> Option<Track> {
    let mut windows = word_windows(groups, Some(line_start))?;
    let texts: Vec<&str> = groups
        .iter()
        .flat_map(|group| &group.parts)
        .map(|part| part.text.as_str())
        .collect();
    lyric_words::paced(&mut windows, &texts, pace);
    let mut windows = windows.into_iter();
    Some(Track {
        windows: groups
            .iter()
            .map(|group| windows.by_ref().take(group.parts.len()).collect())
            .collect(),
        widths: groups
            .iter()
            .map(|group| {
                group
                    .parts
                    .iter()
                    .map(|part| text_width(window, &part.text, font_px, weight))
                    .collect()
            })
            .collect(),
    })
}

/// A row of a word-synced line. Its words are animated by [`lyric_words`].
fn karaoke_row(
    groups: &[Group],
    indices: &[usize],
    track: &Track,
    view: LineView,
    font: f32,
) -> gpui::Div {
    let gap = font * WORD_SPACE_EM;
    // Left edge of every word, matching the flex layout below.
    let mut lefts = Vec::with_capacity(indices.len());
    let mut x = 0.0;
    for &index in indices {
        lefts.push(x);
        x += track.widths[index].iter().sum::<f32>();
        if groups[index].space_after {
            x += gap;
        }
    }
    let reveal = lyric_words::reveal(
        indices.iter().zip(&lefts).flat_map(|(&index, &left)| {
            track.windows[index].iter().zip(&track.widths[index]).scan(
                left,
                |x, (&span, &width)| {
                    let from = *x;
                    *x += width;
                    Some((span, from, *x))
                },
            )
        }),
        view.now_ms,
        font,
    );
    let last = indices.len().saturating_sub(1);
    div()
        .flex()
        .flex_row()
        .gap_x(px(gap))
        .children(indices.iter().enumerate().map(|(place, &index)| {
            let group = &groups[index];
            lyric_words::Word {
                pieces: group
                    .parts
                    .iter()
                    .zip(&track.windows[index])
                    .zip(&track.widths[index])
                    .map(|((part, &window), &width)| lyric_words::Piece {
                        text: part.text.clone().into(),
                        window,
                        width,
                    })
                    .collect(),
                font,
                line_height: font * LINE_HEIGHT,
                base: white_a(view.base * view.alpha),
                singing: view.detailed.then(|| lyric_words::Singing {
                    now: view.now_ms,
                    reveal,
                    x: lefts[place],
                    ends_row: place == last,
                    lit: white_a(view.motion.highlight * view.alpha),
                    settle: view.motion.highlight,
                }),
                pull: if !group.space_after && place < last {
                    gap
                } else {
                    0.0
                },
            }
        }))
}

fn part_ink(start: f64, view: LineView) -> f32 {
    if view.detailed {
        let since = (view.now_ms - start) as f32;
        let fade = lyric_motion::line_synced_fade(since) * view.motion.highlight;
        fade + view.base * (1.0 - fade)
    } else {
        view.base
    }
}

fn group_element(group: &Group, view: LineView, font: f32, pull_next: bool) -> AnyElement {
    if group.parts.len() > 1 {
        // A word sung in syllables: each syllable brightens on its own time.
        return div()
            .flex()
            .flex_row()
            .whitespace_nowrap()
            .when(pull_next, |el| el.mr(px(font * -WORD_SPACE_EM)))
            .children(group.parts.iter().map(|part| {
                div()
                    .text_color(white_a(part_ink(part.start_ms, view) * view.alpha))
                    .child(part.text.clone())
            }))
            .into_any_element();
    }
    let text: String = group.parts.iter().map(|part| part.text.as_str()).collect();
    let start = group.parts.first().map(|part| part.start_ms).unwrap_or(0.0);
    div()
        .text_color(white_a(part_ink(start, view) * view.alpha))
        .whitespace_nowrap()
        .when(pull_next, |el| el.mr(px(font * -WORD_SPACE_EM)))
        .child(text)
        .into_any_element()
}

fn word_row(
    groups: &[Group],
    indices: &[usize],
    view: LineView,
    font: f32,
    align: Align,
    track: Option<&Track>,
) -> gpui::Div {
    let last = indices.len().saturating_sub(1);
    let row = match track {
        Some(track) => karaoke_row(groups, indices, track, view, font),
        None => div()
            .flex()
            .flex_row()
            .gap_x(px(font * WORD_SPACE_EM))
            .children(indices.iter().enumerate().filter_map(|(place, index)| {
                let group = groups.get(*index)?;
                let pull_next = !group.space_after && place < last;
                Some(group_element(group, view, font, pull_next))
            })),
    };
    match align {
        Align::Start => row.justify_start(),
        Align::Center => row.justify_center(),
        Align::End => row.justify_end(),
    }
}

/// Breaks chosen at the full font size. Later paint, including the 0.95 scale,
/// keeps these rows, so a growing line does not wrap again and jump.
fn pack_rows(widths: &[f32], gap_before: &[f32], max_w: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut row: Vec<usize> = Vec::new();
    let mut used = 0.0;
    for (index, &width) in widths.iter().enumerate() {
        let gap = if row.is_empty() {
            0.0
        } else {
            gap_before.get(index).copied().unwrap_or(0.0)
        };
        if !row.is_empty() && used + gap + width > max_w {
            rows.push(std::mem::take(&mut row));
            used = 0.0;
        }
        let gap = if row.is_empty() { 0.0 } else { gap };
        used += gap + width;
        row.push(index);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

fn resolved_rows(count: usize, planned: &[Vec<usize>]) -> Vec<Vec<usize>> {
    if count == 0 {
        return Vec::new();
    }
    if planned.is_empty() {
        return vec![(0..count).collect()];
    }
    planned.to_vec()
}

fn text_width(window: &mut Window, text: &str, font_px: f32, weight: gpui::FontWeight) -> f32 {
    if text.is_empty() || font_px <= 0.0 {
        return 0.0;
    }
    let mut font = gpui::font(theme::FONT_FAMILY);
    font.weight = weight;
    let run = gpui::TextRun {
        len: text.len(),
        font,
        ..Default::default()
    };
    window
        .text_system()
        .shape_line(SharedString::from(text), px(font_px), &[run])
        .width()
        .as_f32()
}

fn group_width(window: &mut Window, group: &Group, font_px: f32, weight: gpui::FontWeight) -> f32 {
    group
        .parts
        .iter()
        .map(|part| text_width(window, &part.text, font_px, weight))
        .sum()
}

fn measure_rows(
    window: &mut Window,
    groups: &[Group],
    font_px: f32,
    weight: gpui::FontWeight,
    max_w: f32,
) -> Vec<Vec<usize>> {
    if groups.is_empty() {
        return Vec::new();
    }
    let gap_px = font_px * WORD_SPACE_EM;
    let widths: Vec<f32> = groups
        .iter()
        .map(|group| group_width(window, group, font_px, weight))
        .collect();
    let gap_before: Vec<f32> = groups
        .iter()
        .enumerate()
        .map(|(index, _)| {
            if index > 0 && groups[index - 1].space_after {
                gap_px
            } else {
                0.0
            }
        })
        .collect();
    pack_rows(&widths, &gap_before, max_w)
}

/// Where a scaled line shrinks toward: its aligned edge, at mid height.
fn scale_anchor(bounds: gpui::Bounds<gpui::Pixels>, align: Align) -> (f32, f32) {
    let left = bounds.origin.x.as_f32();
    let width = bounds.size.width.as_f32();
    let x = match align {
        Align::Start => left,
        Align::Center => left + width * 0.5,
        Align::End => left + width,
    };
    (
        x,
        bounds.origin.y.as_f32() + bounds.size.height.as_f32() * 0.5,
    )
}

/// Paints the child's text scaled on the GPU, the way `transform: scale()` does.
/// Layout and hit testing keep the full-size box, and the glyphs keep the one
/// size they were rasterized at, so an animated scale never reshapes text,
/// never re-rasterizes it and moves in sub-pixel steps.
struct GlyphScale {
    child: AnyElement,
    scale: f32,
    align: Align,
}

fn glyph_scale(child: AnyElement, scale: f32, align: Align) -> GlyphScale {
    GlyphScale {
        child,
        scale,
        align,
    }
}

impl IntoElement for GlyphScale {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for GlyphScale {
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
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        _layout: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let factor = window.scale_factor();
        let (x, y) = scale_anchor(bounds, self.align);
        let (x, y) = (x * factor, y * factor);
        let transform = gpui::TransformationMatrix::unit()
            .translate(point(gpui::ScaledPixels(x), gpui::ScaledPixels(y)))
            .scale(gpui::size(self.scale, self.scale))
            .translate(point(gpui::ScaledPixels(-x), gpui::ScaledPixels(-y)));
        let child = &mut self.child;
        window.with_glyph_transform(transform, |window| child.paint(window, cx));
    }
}

fn text_block(
    groups: &[Group],
    planned: &[Vec<usize>],
    view: LineView,
    font: f32,
    align: Align,
    track: Option<&Track>,
) -> gpui::Div {
    let rows = resolved_rows(groups.len(), planned);
    let pitch = font * LINE_HEIGHT;
    div()
        .flex()
        .flex_col()
        .children(rows.iter().enumerate().map(|(place, row)| {
            let fade = edge_alpha(view.y0 + (place as f32 + 0.5) * pitch, view.view_h);
            let row_view = LineView {
                alpha: view.alpha * fade,
                ..view
            };
            word_row(groups, row, row_view, font, align, track)
        }))
}

fn lyric_line(
    main: &[Group],
    back: &[Group],
    wrap: &LineWrap,
    view: LineView,
    font: f32,
    align: Align,
) -> AnyElement {
    let back_font = font * BACKGROUND_SCALE;
    let (main_rows, back_rows) = (&wrap.main, &wrap.back);
    let main_track = wrap.main_track.as_ref();
    let back_track = wrap.back_track.as_ref();
    let main_height = if main.is_empty() {
        0.0
    } else {
        resolved_rows(main.len(), main_rows).len() as f32 * font * LINE_HEIGHT + font * 0.1
    };
    let back_view = LineView {
        alpha: if main.is_empty() {
            view.alpha
        } else {
            view.alpha * BACKGROUND_OPACITY
        },
        y0: view.y0 + main_height,
        ..view
    };
    div()
        .flex()
        .flex_col()
        .when(matches!(align, Align::Start), |column| column.items_start())
        .when(matches!(align, Align::Center), |column| {
            column.items_center()
        })
        .when(matches!(align, Align::End), |column| column.items_end())
        .when(!main.is_empty(), |column| {
            column.child(text_block(main, main_rows, view, font, align, main_track))
        })
        .when(!back.is_empty(), |column| {
            column.child(
                text_block(back, back_rows, back_view, back_font, align, back_track)
                    .when(!main.is_empty(), |row| row.mt(px(font * 0.1)))
                    .text_size(px(back_font))
                    .line_height(px(back_font * LINE_HEIGHT))
                    .font_weight(gpui::FontWeight::MEDIUM),
            )
        })
        .into_any_element()
}

/// Opacity and paint scale for a line this many rows from the one being sung.
/// GPUI cannot blur text, so a far line is smaller and dimmer.
fn line_depth(distance: i32) -> (f32, f32) {
    match distance {
        0 => (1.0, 1.0),
        1 => (0.45, 0.99),
        _ => (0.3, 0.98),
    }
}

/// Ink before the line brightens. The current line starts at the neighbor's
/// brightness, so the fade up does not dip through a darker gray first.
fn line_ink(distance: i32) -> f32 {
    if distance == 0 {
        line_depth(1).0
    } else {
        line_depth(distance).0
    }
}

fn pause_factor(phase: f32) -> f32 {
    0.88 + 0.12 * phase.clamp(0.0, 1.0)
}

/// The break dots keep a full-size layout box and are drawn as vector circles at
/// fractional sizes. Rounded quads snap to whole device pixels, so a dot drawn
/// as a quad grew in visible one-pixel steps.
fn break_dots(
    progress: f32,
    phase: f32,
    font: f32,
    pulse: f32,
    fade: f32,
    scale: f32,
    align: Align,
) -> AnyElement {
    let dot = font * 0.32;
    let gap = dot * 0.7;
    let alphas: [f32; 3] = std::array::from_fn(|k| {
        let lit = (progress * 3.0 - k as f32).clamp(0.0, 1.0);
        let on = 0.25 + 0.75 * lit;
        (0.25 + (on - 0.25) * phase) * (1.0 - (1.0 - pulse) * phase) * fade
    });
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (ax, ay) = scale_anchor(bounds, align);
            let radius = dot * 0.5 * scale;
            for (k, alpha) in alphas.into_iter().enumerate() {
                if alpha <= 0.002 || radius <= 0.0 {
                    continue;
                }
                let cx = bounds.origin.x.as_f32() + dot * 0.5 + k as f32 * (dot + gap);
                let cx = ax + (cx - ax) * scale;
                let cy = ay;
                let mut path = gpui::PathBuilder::fill();
                path.move_to(point(px(cx + radius), px(cy)));
                let radii = point(px(radius), px(radius));
                path.arc_to(radii, px(0.), false, true, point(px(cx - radius), px(cy)));
                path.arc_to(radii, px(0.), false, true, point(px(cx + radius), px(cy)));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, white_a(alpha));
                }
            }
        },
    )
    .w(px(dot * 3.0 + gap * 2.0))
    .h(px(font * 1.15))
    .into_any_element()
}

impl MainWindow {
    pub(crate) fn open_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.read(cx).current.is_none() {
            return;
        }
        let fs = &mut self.fullscreen;
        if fs.open && fs.closing_at.is_none() {
            return;
        }
        let now = Instant::now();
        fs.open = true;
        fs.opened_at = now;
        fs.closing_at = None;
        fs.last_move = now;
        fs.drift_at = now;
        fs.chrome_hover = false;
        fs.clock.reset();
        fs.scroll = LyricScroll::default();
        self.armed_ui = None;
        self.hovered_cover = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn close_fullscreen(&mut self, cx: &mut Context<Self>) {
        let fs = &mut self.fullscreen;
        if !fs.open || fs.closing_at.is_some() {
            return;
        }
        let now = Instant::now();
        fs.close_from = fs.appear(now);
        fs.closing_at = Some(now);
        fs.chrome_hover = false;
        cx.notify();
    }

    pub(crate) fn fullscreen_covered(&self) -> bool {
        let fs = &self.fullscreen;
        fs.open && fs.closing_at.is_none() && fs.opened_at.elapsed().as_secs_f32() >= APPEAR_SEC
    }

    fn ensure_lyrics(&mut self, id: TrackId, cx: &mut Context<Self>) {
        if self.fullscreen.loading.contains(&id) {
            return;
        }
        let Some(track) = self.session.read(cx).track(id).cloned() else {
            return;
        };
        let now = Instant::now();
        if let Some(entry) = self.fullscreen.lyrics.get_mut(&id) {
            if now.duration_since(entry.checked) < Duration::from_secs(1) {
                return;
            }
            entry.checked = now;
            if entry.stamp == stamp_of(track.lyrics.as_deref()) {
                return;
            }
        }
        self.fullscreen.loading.insert(id);
        cx.spawn(async move |this, cx| {
            let (parsed, fetched) = cx
                .background_executor()
                .spawn(async move {
                    let cached = track
                        .lyrics
                        .as_deref()
                        .and_then(|path| std::fs::read_to_string(path).ok());
                    let (text, fetched) = match cached {
                        Some(text) => {
                            let path = track
                                .lyrics
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_default();
                            eprintln!(
                                "[lyrics] \"{}\" — {} · cache file {path} · {} chars",
                                track.title,
                                track.artist,
                                text.len()
                            );
                            (Some(text), false)
                        }
                        None => {
                            let text = crate::ui::lyrics_store::load_or_fetch(
                                &track.title,
                                &track.artist,
                                Some(track.album.as_str()),
                                duration_secs(track.duration),
                            );
                            let fetched = text.is_some();
                            (text, fetched)
                        }
                    };
                    let parsed =
                        text.and_then(|text| lyrics::parse(&text, duration_ms(track.duration)));
                    (parsed, fetched)
                })
                .await;
            this.update(cx, |view, cx| {
                view.fullscreen.loading.remove(&id);
                if fetched {
                    view.session.update(cx, |session, cx| {
                        session.refresh_lyrics(id);
                        cx.notify();
                    });
                }
                let source = view
                    .session
                    .read(cx)
                    .track(id)
                    .and_then(|track| track.lyrics.clone());
                view.fullscreen.lyrics.insert(
                    id,
                    LyricsEntry {
                        lyrics: parsed.map(Arc::new),
                        stamp: stamp_of(source.as_deref()),
                        checked: Instant::now(),
                    },
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ensure_backdrop(&mut self, cover: Option<PathBuf>, cx: &mut Context<Self>) {
        let backdrop = &mut self.fullscreen.backdrop;
        if backdrop.key == cover {
            return;
        }
        let Some(path) = cover else {
            backdrop.key = None;
            backdrop.previous = backdrop.current.take().map(|(image, _)| image);
            return;
        };
        if let Some(image) = backdrop.cache.get(&path).cloned() {
            let previous = backdrop.current.take().map(|(image, _)| image);
            if previous.is_some() {
                backdrop.previous = previous;
            }
            backdrop.current = image.map(|image| (image, Instant::now()));
            backdrop.key = Some(path);
            return;
        }
        if !backdrop.pending.insert(path.clone()) {
            return;
        }
        if backdrop.cache.len() > 48 {
            backdrop.cache.clear();
        }
        let source = path.clone();
        cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { blur_cover(&source) })
                .await;
            this.update(cx, |view, cx| {
                let backdrop = &mut view.fullscreen.backdrop;
                backdrop.pending.remove(&path);
                backdrop.cache.insert(path, image);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn full_cover(&mut self, thumb: &Path) -> PathBuf {
        if let Some(full) = self.fullscreen.full_covers.get(thumb) {
            return full.clone();
        }
        let full = thumb
            .to_str()
            .and_then(|path| path.strip_suffix("-thumb.webp"))
            .map(|stem| PathBuf::from(format!("{stem}-full.jpg")))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| thumb.to_path_buf());
        self.fullscreen
            .full_covers
            .insert(thumb.to_path_buf(), full.clone());
        full
    }

    pub(crate) fn fullscreen_layer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.fullscreen.open {
            return None;
        }
        let now = Instant::now();
        let appear = self.fullscreen.appear(now);
        if self.fullscreen.closing_at.is_some() && appear <= 0.001 {
            self.fullscreen.open = false;
            self.fullscreen.closing_at = None;
            return None;
        }

        let snapshot = {
            let session = self.session.read(cx);
            session.current_track().cloned().map(|track| {
                let upcoming: Vec<TrackId> = session
                    .upcoming_ids(track.id)
                    .into_iter()
                    .filter(|id| *id != track.id)
                    .take(2)
                    .collect();
                let time_label = if self.show_remaining {
                    session::format_remaining(session.position, track.duration)
                } else {
                    session::format_time(session.position)
                };
                (
                    track,
                    upcoming,
                    session.position,
                    session.playing,
                    session.progress(),
                    time_label,
                    if session.shuffle {
                        Some(session.order_mode)
                    } else {
                        None
                    },
                    session.repeat,
                    session.volume,
                )
            })
        };
        let Some((track, upcoming, real, playing, progress, time_label, order, repeat, volume)) =
            snapshot
        else {
            self.close_fullscreen(cx);
            return None;
        };
        let id = track.id;
        let duration_label = session::format_time(track.duration);

        self.ensure_lyrics(id, cx);
        for next in upcoming {
            self.ensure_lyrics(next, cx);
        }
        self.ensure_backdrop(track.cover.clone(), cx);

        let fs = &mut self.fullscreen;
        let time = fs.clock.time(Some(id), real, playing);
        let dt = now.duration_since(fs.drift_at).as_secs_f64().min(0.1);
        fs.drift_at = now;
        if playing {
            fs.drift += dt;
        }
        let drift = fs.drift;
        let lyrics_now = fs.lyrics.get(&id).and_then(|entry| entry.lyrics.clone());
        let has_lyrics = lyrics_now.is_some();
        let show = fs.show_lyrics && has_lyrics;
        let show_toggle = fs.show_lyrics;
        let panel_mounted = has_lyrics && (show || fs.panel_toggled.elapsed() < PANEL_LINGER);
        let idle = now.duration_since(fs.last_move) > CHROME_IDLE;
        let chrome_on = !playing || !idle || fs.chrome_hover;
        let backdrop_fade = fs.backdrop.fade(now);
        let backdrop_current = fs.backdrop.current.as_ref().map(|(image, _)| image.clone());
        let backdrop_previous = fs.backdrop.previous.clone();
        if backdrop_fade >= 1.0 {
            fs.backdrop.previous = None;
        }

        let viewport = window.viewport_size();
        let vw = viewport.width.as_f32();
        let vh = viewport.height.as_f32();
        let area_h = (vh - TOP_BAR_H - BOTTOM_CHROME_H).max(200.);

        let (panel, panel_ready) = match (&lyrics_now, panel_mounted) {
            (Some(lyr), true) => {
                let (panel, ready) = self.lyrics_panel(id, lyr.clone(), time, vw, window, cx);
                (Some(panel), ready)
            }
            _ => (None, true),
        };
        let cover = self.fullscreen_cover(&track, area_h, vw, playing, cx);

        let caption = self.header_buttons(window, cx).into_any_element();
        let close_button = self.close_fullscreen_button(cx);
        let progress_el = self
            .progress_bar(progress, &time_label, &duration_label, cx)
            .into_any_element();
        let controls = self
            .transport_controls(playing, true, order, repeat, cx)
            .into_any_element();
        let toggle = self.glyph_button(
            "fs-lyrics",
            icons::LYRICS,
            Some((icons::LYRICS_OFF, !show_toggle)),
            34.,
            18.,
            if has_lyrics {
                theme::text()
            } else {
                theme::text_muted()
            },
            cx,
            |this, _, cx| {
                this.fullscreen.show_lyrics = !this.fullscreen.show_lyrics;
                this.fullscreen.panel_toggled = Instant::now();
                cx.notify();
            },
        );
        let volume_el = self.volume_control(volume, cx).into_any_element();

        let scroll_moving = self.fullscreen.scroll.animating(now);
        if appear < 1.0
            || playing
            || scroll_moving
            || backdrop_fade < 1.0
            || !panel_ready
            || self.fullscreen.closing_at.is_some()
        {
            window.request_animation_frame();
        }

        let mut backdrop_layers: Vec<AnyElement> = Vec::new();
        if let Some(previous) = backdrop_previous.filter(|_| backdrop_fade < 1.0) {
            backdrop_layers.extend(backdrop_layer(previous, 1.0, vw, vh, drift));
        }
        if let Some(current) = backdrop_current {
            backdrop_layers.extend(backdrop_layer(current, backdrop_fade, vw, vh, drift));
        }

        let content_shift = (1.0 - appear) * 28.0;
        let content = div()
            .absolute()
            .top(px((vh - area_h) / 2. + content_shift))
            .left(px(0.))
            .w(px(vw))
            .h(px(area_h))
            .with_spring(
                "fs-split",
                SpringAnimation::new(SpringConfig::new(120.0, 22.0, 1.0)).to(show),
                move |el, phase| {
                    let p = phase.0;
                    let shown = p.clamp(0.0, 1.0);
                    let cover_w = vw * (1.0 - 0.5 * p);
                    el.child(
                        div()
                            .absolute()
                            .top(px(0.))
                            .left(px(0.))
                            .h(px(area_h))
                            .w(px(cover_w))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cover),
                    )
                    .when_some(panel, |el, panel| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .h(px(area_h))
                                .left(px(vw * 0.5 + PANEL_SLIDE_PX * (1.0 - p)))
                                .w(px((vw * 0.5 - 56.).max(200.)))
                                .map(|el| group_alpha(el, shown))
                                .child(panel),
                        )
                    })
                },
            );

        let top_bar = div()
            .id("fs-top")
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .h(px(TOP_BAR_H))
            .px(px(8.))
            .flex()
            .items_center()
            .justify_end()
            .gap(px(6.))
            .window_control_area(WindowControlArea::Drag)
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.fullscreen.chrome_hover = *over;
                cx.notify();
            }))
            .child(close_button)
            .child(caption)
            .with_spring(
                "fs-top-chrome",
                Self::smooth_spring(chrome_on),
                |el, phase| group_alpha(el, phase.0),
            );

        let bottom = div()
            .id("fs-bottom")
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .px(px(16.))
            .pt(px(16.))
            .pb(px(8.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .occlude()
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.fullscreen.chrome_hover = *over;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex().flex_1().items_center().child(toggle))
                    .child(controls)
                    .child(volume_el),
            )
            .child(progress_el)
            .with_spring(
                "fs-bottom-chrome",
                Self::smooth_spring(chrome_on),
                |el, phase| group_alpha(el, phase.0),
            );

        Some(
            div()
                .id("fs-root")
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
                .overflow_hidden()
                .bg(theme::bg_deep())
                .opacity(appear)
                .on_mouse_move(cx.listener(|this, _: &gpui::MouseMoveEvent, _, cx| {
                    let was_idle = this.fullscreen.last_move.elapsed() > CHROME_IDLE;
                    this.fullscreen.last_move = Instant::now();
                    if was_idle {
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
                )
                .on_scroll_wheel(
                    cx.listener(|_, _: &gpui::ScrollWheelEvent, _, cx| cx.stop_propagation()),
                )
                .children(backdrop_layers)
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .bg(black_a(0.38)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(black_a(0.0), 0.55),
                            linear_color_stop(black_a(0.6), 1.0),
                        )),
                )
                .child(
                    div()
                        .id("fs-drag")
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .window_control_area(WindowControlArea::Drag),
                )
                .child(content)
                .child(top_bar)
                .child(bottom)
                .into_any_element(),
        )
    }

    fn close_fullscreen_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("fs-close")
            .flex()
            .items_center()
            .justify_center()
            .size(px(32.))
            .rounded_md()
            .cursor_pointer()
            .occlude()
            .child(icon(
                icons::CLOSE_FULLSCREEN,
                theme::text_secondary(),
                px(16.),
            ))
            .hover_style(|style| style.bg(white_a(0.1)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.arm("fs-close", false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed("fs-close") {
                        this.close_fullscreen(cx);
                    }
                }),
            )
            .into_any_element()
    }

    fn fullscreen_cover(
        &mut self,
        track: &session::Track,
        area_h: f32,
        vw: f32,
        playing: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = track.id;
        let size = (area_h - 90.).min(vw * 0.36).clamp(160., 560.);
        let full = track.cover.as_deref().map(|thumb| self.full_cover(thumb));
        let title = track.title.clone();
        let artist = track.artist.clone();
        let liked = track.liked;
        let like = LikeButton::new(SharedString::from(format!("fs-like-{}", id.0)), liked)
            .slot(40.)
            .icon_size(22.)
            .idle(theme::text())
            .track(self, id, cx);
        let on_cover_menu = cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
            cx.stop_propagation();
            this.open_track_menu(id, event.position, window, cx);
        });
        let on_meta_menu = cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
            cx.stop_propagation();
            this.open_track_menu(id, event.position, window, cx);
        });
        div()
            .flex()
            .flex_col()
            .items_center()
            .child(div().with_spring(
                "fs-cover-pause",
                SpringAnimation::new(SpringConfig::new(170.0, 22.0, 1.0)).to(playing),
                move |card, phase| {
                    // Only the artwork and its shadow scale. Text keeps one font size,
                    // since every new size reshapes the glyphs and moves the ellipsis,
                    // and it rides the artwork's bottom edge. The card keeps its
                    // full-size layout box, so the column around it holds still.
                    let s = pause_factor(phase.0);
                    let box_size = size * s;
                    let inset = (size - box_size) * 0.5;
                    let radius = 12. * s;
                    let picture = match &full {
                        Some(path) => img(path.clone())
                            .size(px(box_size))
                            .rounded(px(radius))
                            .object_fit(ObjectFit::Cover)
                            .into_any_element(),
                        None => cover_art(None, box_size),
                    };
                    card.flex()
                        .flex_col()
                        .items_center()
                        .w(px(size))
                        .child(
                            div()
                                .size(px(size))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .id("fs-cover")
                                        .size(px(box_size))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(radius))
                                        .shadow(vec![BoxShadow {
                                            color: black_a(0.45).into(),
                                            offset: point(px(0.), px(18. * s)),
                                            blur_radius: px(48. * s),
                                            spread_radius: px(0.),
                                            inset: false,
                                        }])
                                        .on_mouse_down(MouseButton::Right, on_cover_menu)
                                        .child(picture),
                                ),
                        )
                        .child(
                            div()
                                .relative()
                                .top(px(-inset))
                                .w(px(box_size))
                                .mt(px(22.))
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .on_mouse_down(MouseButton::Right, on_meta_menu)
                                        .child(
                                            div()
                                                .text_size(px(26.))
                                                .line_height(px(32.))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme::white())
                                                .truncate()
                                                .child(title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(16.))
                                                .line_height(px(22.))
                                                .text_color(white_a(0.6))
                                                .truncate()
                                                .child(artist.clone()),
                                        ),
                                )
                                .child(div().occlude().child(like)),
                        )
                },
            ))
            .into_any_element()
    }

    fn lyrics_panel(
        &mut self,
        id: TrackId,
        lyr: Arc<Lyrics>,
        time: f64,
        vw: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, bool) {
        let untimed = lyr.sync == SyncType::None;
        let lines = &lyr.lines;
        let lead_ms = lyric_motion::LINE_LEAD_MS;
        let now_ms = time * 1000.0 + lead_ms;
        let scroll_time = time + lead_ms as f64 / 1000.0 + lyric_motion::SCROLL_LEAD_SEC;
        let current = lyrics::active_lines(lines, now_ms / 1000.0);
        let offsets = self
            .fullscreen
            .line_offsets(id, lines, scroll_time, untimed);
        let ready = offsets.is_some();
        let offsets = offsets.unwrap_or_else(|| vec![0.; lines.len()]);
        let (tops, heights, view_h, hovered_line) = {
            let m = self.fullscreen.measure.borrow();
            (m.tops.clone(), m.heights.clone(), m.view_h, m.hovered)
        };
        let font = (vw * 0.026).clamp(26., 44.);
        let pulse = 0.82 + 0.18 * ((time * 3.0).sin() as f32 * 0.5 + 0.5);
        let measure = self.fullscreen.measure.clone();

        let key = (id, Arc::as_ptr(&lyr) as usize);
        let mut groups = std::mem::take(&mut self.fullscreen.groups);
        if groups.key != Some(key) {
            groups.key = Some(key);
            groups.lines = lines.iter().map(line_groups).collect();
            groups.wrap_key = None;
        }
        let text_w = ((vw * 0.5 - 56.).max(200.) - 28.).max(80.);
        let wrap_key = ((font * 10.0).round() as i32, (text_w * 2.0).round() as i32);
        if groups.wrap_key != Some(wrap_key) || groups.wraps.len() != groups.lines.len() {
            let rich = lyr.sync == SyncType::Rich;
            let pace = song_pace(&groups.lines);
            groups.wraps = groups
                .lines
                .iter()
                .zip(lines.iter())
                .map(|((main, back), line)| LineWrap {
                    main_track: track_of(
                        window,
                        main,
                        line.start_ms as f64,
                        pace,
                        font,
                        gpui::FontWeight::BOLD,
                    )
                    .filter(|_| rich),
                    back_track: track_of(
                        window,
                        back,
                        line.start_ms as f64,
                        pace,
                        font * BACKGROUND_SCALE,
                        gpui::FontWeight::MEDIUM,
                    )
                    .filter(|_| rich),
                    main: measure_rows(window, main, font, gpui::FontWeight::BOLD, text_w),
                    back: measure_rows(
                        window,
                        back,
                        font * BACKGROUND_SCALE,
                        gpui::FontWeight::MEDIUM,
                        text_w,
                    ),
                })
                .collect();
            groups.wrap_key = Some(wrap_key);
            // Heights measured at the old wrap are stale. Lay every row out in
            // full until the probes have measured the new ones.
            self.fullscreen.full_frames = 3;
        }
        let full_frames = self.fullscreen.full_frames;

        let sung_anchor = if current.is_empty() {
            lines
                .iter()
                .enumerate()
                .rev()
                .find(|(_, line)| now_ms >= line.start_ms as f64)
                .map(|(index, _)| index)
        } else {
            None
        };
        let wall = Instant::now();
        if self.fullscreen.scale_track != Some(id) {
            self.fullscreen.scale_track = Some(id);
            self.fullscreen.scales.clear();
            self.fullscreen.blurs.clear();
        }
        let mut rows: Vec<AnyElement> = Vec::with_capacity(lines.len());
        for (index, line) in lines.iter().enumerate() {
            let offset = offsets[index];
            let center = tops.get(index).copied().unwrap_or(0.)
                + heights.get(index).copied().unwrap_or(0.) / 2.
                - offset;
            let edge = if view_h > 0.0 {
                smoothstep(0.0, view_h * 0.14, center.min(view_h - center))
            } else {
                1.0
            };
            // Text fades per row, so a tall line dims only where it nears the edge.
            let line_top = tops.get(index).copied().unwrap_or(0.) - offset;
            let line_h = heights.get(index).copied().unwrap_or(0.);
            let text_y0 = line_top + LINE_PAD;
            let text_h = (line_h - LINE_PAD * 2.0).max(0.0);
            let line_edge = edge_alpha(text_y0 + font * LINE_HEIGHT * 0.5, view_h)
                .max(edge_alpha(text_y0 + text_h * 0.5, view_h))
                .max(edge_alpha(
                    text_y0 + text_h - font * LINE_HEIGHT * 0.5,
                    view_h,
                ));
            let centered = line.agent.as_deref() == Some("v1000");
            let right = !centered && matches!(line.agent.as_deref(), Some("v2") | Some("v3"));
            let seekable = !untimed;
            let seek = line.start_ms as f64 / 1000.0;
            let arm_id = SharedString::from(format!("fs-lyric-{index}"));
            let release_id = arm_id.clone();
            let probe = {
                let measure = measure.clone();
                canvas(
                    move |bounds, window, _| {
                        let mut m = measure.borrow_mut();
                        if m.tops.len() <= index {
                            m.tops.resize(index + 1, 0.);
                            m.heights.resize(index + 1, 0.);
                        }
                        let applied = m.applied.get(index).copied().unwrap_or(0.);
                        let natural = bounds.origin.y.as_f32() - m.view_top + applied;
                        let height = bounds.size.height.as_f32();
                        if (m.tops[index] - natural).abs() > 2.0
                            || (m.heights[index] - height).abs() > 2.0
                        {
                            m.tops[index] = natural;
                            m.heights[index] = height;
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
            };
            let align = if centered {
                Align::Center
            } else if right {
                Align::End
            } else {
                Align::Start
            };
            let distance = if untimed {
                0
            } else if !current.is_empty() {
                current
                    .iter()
                    .map(|active| (index as i32 - *active as i32).abs())
                    .min()
                    .unwrap_or(0)
            } else {
                sung_anchor
                    .map(|anchor| (index as i32 - anchor as i32).abs())
                    .unwrap_or(2)
            };
            let (depth_opacity, size_mult) = line_depth(distance);
            // Far lines stay on the full layout box. Only the paint shrinks.
            // The target flips on a click; the shown scale eases over the same
            // 166ms the playback grow uses, so the line does not pop.
            let grow_end = {
                let own =
                    line.start_ms as f64 + line.duration_ms as f64 + lyric_motion::LINE_SETTLE_MS;
                lines
                    .get(index + 1)
                    .map(|next| (next.start_ms as f64).max(own))
                    .unwrap_or(own)
            };
            let grown = if untimed || (now_ms >= line.start_ms as f64 && now_ms < grow_end) {
                1.0
            } else {
                lyric_motion::LINE_REST_SCALE
            };
            let paint = self.fullscreen.step_scale(index, grown * size_mult, wall);
            let blur_target = if untimed || line.instrumental || hovered_line == Some(index) {
                0.0
            } else {
                BLUR_BY_DISTANCE[(distance.max(0) as usize).min(BLUR_BY_DISTANCE.len() - 1)]
            };
            let blur = self.fullscreen.step_blur(index, blur_target, wall);
            let text_line = !untimed && !line.instrumental;
            let row_alpha = if text_line {
                1.0
            } else if !untimed {
                edge * depth_opacity
            } else {
                edge
            };
            let hidden = if text_line {
                line_edge <= 0.002
            } else {
                row_alpha <= 0.002
            };
            // An off-screen row keeps only its measured box. Building and laying out
            // every word of every line each frame cost more than painting them.
            let height = heights.get(index).copied().unwrap_or(0.);
            if hidden && ready && full_frames == 0 && height > 0.0 {
                // A placeholder has no hover probe to clear this itself.
                let mut m = measure.borrow_mut();
                if m.hovered == Some(index) {
                    m.hovered = None;
                }
                drop(m);
                rows.push(
                    div()
                        .relative()
                        .top(px(-offset))
                        .w_full()
                        .h(px(height))
                        .child(probe)
                        .into_any_element(),
                );
                continue;
            }
            let content: AnyElement = if untimed {
                div()
                    .text_color(white_a(row_alpha))
                    .child(line.words.clone())
                    .into_any_element()
            } else if line.instrumental {
                let progress = lyrics::break_progress(lines, index, time);
                let active = current.contains(&index);
                div()
                    .min_h(px(font * 1.15))
                    .flex()
                    .items_center()
                    .with_spring(
                        SharedString::from(format!("fs-line-{}-{index}", id.0)),
                        SpringAnimation::new(SpringConfig::new(170.0, 26.0, 1.0)).to(active),
                        move |el, phase| {
                            let phase = phase.0.clamp(0.0, 1.0);
                            el.child(break_dots(
                                progress, phase, font, pulse, row_alpha, paint, align,
                            ))
                        },
                    )
                    .into_any_element()
            } else {
                let start_ms = line.start_ms as f64;
                let end_ms = (lyrics::line_until_sec(lines, index) * 1000.0)
                    .max((line.start_ms + line.duration_ms) as f64 + lyric_motion::LINE_SETTLE_MS);
                let motion = lyric_motion::line_motion(start_ms, end_ms, now_ms);
                let view = LineView {
                    motion,
                    now_ms,
                    base: line_ink(distance),
                    detailed: !motion.still,
                    alpha: row_alpha,
                    y0: text_y0,
                    view_h,
                };
                let (main, back) = &groups.lines[index];
                let wrap = &groups.wraps[index];
                // Always under the transform, even at 1.0: glyphs inside it render
                // in grayscale, and a switch to subpixel at full size read as the
                // text changing weight.
                let line = glyph_scale(
                    lyric_line(main, back, wrap, view, font, align),
                    paint,
                    align,
                );
                div()
                    .when(blur >= BLUR_MIN_PX, |el| el.blur(px(blur)))
                    .child(line)
                    .into_any_element()
            };
            // Checked on every layout, not on mouse events: the lyrics also scroll
            // under a pointer that does not move.
            let hover_probe = {
                let measure = measure.clone();
                canvas(
                    move |bounds, window, _| {
                        let over = bounds.contains(&window.mouse_position());
                        let mut m = measure.borrow_mut();
                        if over != (m.hovered == Some(index)) {
                            m.hovered = over.then_some(index);
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
            };
            // The hover box, click target and cursor hug the line's own text. The
            // row around it keeps the full width and the rest of the padding.
            let line_box = div()
                .id(arm_id.clone())
                .relative()
                .max_w_full()
                .flex()
                .flex_col()
                .px(px(LINE_HOVER_PAD_X))
                .py(px(LINE_HOVER_PAD_Y))
                .rounded(px(14.))
                .when(right, |el| el.text_right())
                .when(centered, |el| el.text_center())
                .child(content)
                .when(seekable, |row| row.child(hover_probe))
                .when(seekable, |row| {
                    row.cursor_pointer()
                        .hover_style(|style| style.bg(white_a(0.06)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.arm(arm_id.clone(), false);
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                                if !this.armed(&release_id) {
                                    return;
                                }
                                this.fullscreen.scroll.user = None;
                                this.fullscreen.scroll.force = true;
                                this.fullscreen.clock.reset();
                                this.session.update(cx, |session, cx| {
                                    session.seek_to(seek);
                                    cx.notify();
                                });
                                cx.notify();
                            }),
                        )
                });
            let row = div()
                .relative()
                .top(px(-offset))
                .w_full()
                .flex()
                .flex_row()
                .py(px(LINE_PAD - LINE_HOVER_PAD_Y))
                .when(matches!(align, Align::Start), |el| el.justify_start())
                .when(matches!(align, Align::Center), |el| el.justify_center())
                .when(matches!(align, Align::End), |el| el.justify_end())
                // Off-screen rows keep their layout and the probe still measures
                // them in prepaint; only their paint is skipped.
                .when(hidden, |row| row.invisible())
                .child(probe)
                .child(line_box);
            rows.push(row.into_any_element());
        }
        self.fullscreen.groups = groups;
        if self.fullscreen.blurs.iter().any(|blur| {
            wall.saturating_duration_since(blur.started).as_millis() < BLUR_EASE_MS as u128 + 30
        }) {
            window.request_animation_frame();
        }
        if self.fullscreen.full_frames > 0 {
            self.fullscreen.full_frames -= 1;
            window.request_animation_frame();
        }

        let viewport_probe = {
            let measure = measure.clone();
            canvas(
                move |bounds, window, _| {
                    let mut m = measure.borrow_mut();
                    m.view_top = bounds.origin.y.as_f32();
                    let height = bounds.size.height.as_f32();
                    if (m.view_h - height).abs() > 2.0 {
                        m.view_h = height;
                        window.request_animation_frame();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
        };

        let credit = {
            let mut bits: Vec<String> = Vec::new();
            if let Some(source) = lyr.source.as_deref() {
                bits.push(format!("Source: {source}"));
            }
            if !lyr.writers.is_empty() {
                bits.push(format!("Written by {}", lyr.writers.join(", ")));
            }
            (!bits.is_empty()).then(|| bits.join("  ·  "))
        };

        let last_offset = offsets.last().copied().unwrap_or(0.0);
        self.fullscreen.measure.borrow_mut().credit_h =
            if credit.is_some() { CREDIT_H } else { 0.0 };
        let panel = div()
            .id("fs-lyrics")
            .relative()
            .size_full()
            .overflow_hidden()
            .occlude()
            .on_scroll_wheel(
                cx.listener(move |this, event: &gpui::ScrollWheelEvent, _, cx| {
                    cx.stop_propagation();
                    let delta = match event.delta {
                        gpui::ScrollDelta::Lines(lines) => lines.y * 48.,
                        gpui::ScrollDelta::Pixels(pixels) => pixels.y.as_f32(),
                    };
                    if delta == 0.0 {
                        return;
                    }
                    this.fullscreen.wheel(delta, untimed);
                    cx.notify();
                }),
            )
            .child(viewport_probe)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .pt(px(COLUMN_TOP_PAD))
                    .text_size(px(font))
                    .line_height(px(font * LINE_HEIGHT))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme::white())
                    .when(!ready, |column| column.invisible())
                    .children(rows)
                    .when_some(credit, |column, text| {
                        // The credit is the last thing in the column, so it
                        // appears when the lyrics are scrolled to the end.
                        column.child(
                            div()
                                .relative()
                                .top(px(-last_offset))
                                .w_full()
                                .h(px(CREDIT_H))
                                .pt(px(CREDIT_H - 30.))
                                .px(px(LINE_HOVER_PAD_X))
                                .flex()
                                .items_start()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(white_a(0.4))
                                .child(text),
                        )
                    }),
            )
            .into_any_element();
        (panel, ready)
    }
}

fn backdrop_layer(image: Arc<Image>, alpha: f32, vw: f32, vh: f32, drift: f64) -> Vec<AnyElement> {
    let t = drift as f32;
    let layer = |scale: f32, speed: f32, phase: f32, opacity: f32| {
        let side = vw.max(vh) * scale;
        let dx = (t * speed + phase).sin() * vw * 0.08;
        let dy = (t * speed * 0.8 + phase * 1.7).cos() * vh * 0.08;
        div()
            .absolute()
            .left(px((vw - side) / 2. + dx))
            .top(px((vh - side) / 2. + dy))
            .size(px(side))
            .child(
                img(image.clone())
                    .size(px(side))
                    .object_fit(ObjectFit::Cover)
                    .image_opacity(alpha * opacity),
            )
            .into_any_element()
    };
    vec![layer(1.5, 0.05, 0.0, 1.0), layer(1.9, 0.035, 2.4, 0.55)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(text: &str) -> Part {
        Part {
            text: text.into(),
            start_ms: 0.0,
            end_ms: None,
        }
    }

    #[test]
    fn syllables_join_into_words_at_spaces() {
        let groups = groups_of(vec![part("Hel"), part("lo "), part("world")]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].parts.len(), 2);
        assert_eq!(groups[0].parts[1].text, "lo");
        assert!(groups[0].space_after);
        assert!(!groups[1].space_after);
    }

    #[test]
    fn leading_space_starts_a_new_word() {
        let groups = groups_of(vec![part("Привет"), part(" мир")]);
        assert_eq!(groups.len(), 2);
        assert!(groups[0].space_after);
    }

    #[test]
    fn cjk_syllables_stay_separate_so_lines_wrap() {
        let groups = groups_of(vec![part("夜"), part("に"), part("駆")]);
        assert_eq!(groups.len(), 3);
        assert!(groups.iter().all(|group| !group.space_after));
    }

    #[test]
    fn line_synced_text_splits_into_words() {
        let groups = groups_of(line_parts("Hello big 世界", 0.0));
        let words: Vec<String> = groups
            .iter()
            .map(|group| group.parts.iter().map(|part| part.text.as_str()).collect())
            .collect();
        assert_eq!(words, vec!["Hello", "big", "世", "界"]);
    }

    #[test]
    fn word_synced_lines_keep_each_words_own_start() {
        let line = LyricLine {
            start_ms: 1000,
            duration_ms: 3000,
            words: "Hello world".into(),
            parts: vec![
                lyrics::LyricPart {
                    start_ms: 1000,
                    duration_ms: 500,
                    words: "Hello ".into(),
                    background: false,
                },
                lyrics::LyricPart {
                    start_ms: 2500,
                    duration_ms: 500,
                    words: "world".into(),
                    background: false,
                },
            ],
            instrumental: false,
            agent: None,
        };
        let (main, back) = line_groups(&line);
        assert!(back.is_empty());
        assert_eq!(main.len(), 2);
        assert_eq!(main[0].parts[0].start_ms, 1000.0);
        assert_eq!(main[1].parts[0].start_ms, 2500.0);
    }

    #[test]
    fn text_fades_toward_the_column_edges() {
        assert_eq!(edge_alpha(0.0, 600.0), 0.0);
        assert!(edge_alpha(40.0, 600.0) < 1.0);
        assert_eq!(edge_alpha(300.0, 600.0), 1.0);
        assert!(edge_alpha(590.0, 600.0) < edge_alpha(500.0, 600.0));
    }

    #[test]
    fn a_late_position_sample_does_not_rewind_the_lyric_clock() {
        let mut clock = Clock::default();
        let start = clock.time(Some(TrackId(1)), 10.0, true);
        assert!((start - 10.0).abs() < 1e-9);
        let held = clock.time(Some(TrackId(1)), 9.98, true);
        assert!(held > 9.99, "{held}");
        let seek = clock.time(Some(TrackId(1)), 30.0, true);
        assert!((seek - 30.0).abs() < 1e-9);
    }

    #[test]
    fn words_wrap_before_they_are_painted() {
        let widths = [30.0, 30.0, 30.0, 80.0];
        let gaps = [0.0, 8.0, 8.0, 8.0];
        let rows = pack_rows(&widths, &gaps, 80.0);
        assert_eq!(rows, vec![vec![0, 1], vec![2], vec![3]]);
        let wide = pack_rows(&[200.0, 10.0], &[0.0, 4.0], 80.0);
        assert_eq!(wide, vec![vec![0], vec![1]]);
        assert_eq!(pack_rows(&[], &[], 80.0), Vec::<Vec<usize>>::new());
    }

    #[test]
    fn lines_farther_from_the_sung_one_are_smaller_and_dimmer() {
        assert_eq!(line_depth(0), (1.0, 1.0));
        assert_eq!(line_depth(1), (0.45, 0.99));
        assert_eq!(line_depth(2), (0.3, 0.98));
        assert_eq!(line_depth(5), (0.3, 0.98));
    }

    #[test]
    fn a_line_synced_line_does_not_dip_when_it_brightens() {
        let neighbor = line_ink(1);
        let active = line_ink(0);
        assert_eq!(active, neighbor);
    }

    #[test]
    fn a_clicked_line_eases_to_its_new_size() {
        let start = Instant::now();
        let anim = ScaleAnim {
            from: lyric_motion::LINE_REST_SCALE,
            to: 1.0,
            started: start,
        };
        assert!((scale_value(&anim, start) - lyric_motion::LINE_REST_SCALE).abs() < 1e-4);
        let mid = start + Duration::from_millis((lyric_motion::LINE_SCALE_MS * 0.5) as u64);
        let at = scale_value(&anim, mid);
        assert!(at > lyric_motion::LINE_REST_SCALE && at < 1.0);
        let done = start + Duration::from_millis(lyric_motion::LINE_SCALE_MS as u64 + 5);
        assert!((scale_value(&anim, done) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_scroll_commit_holds_the_picture_still() {
        let now = Instant::now();
        let delta = 120.0;
        let glide = Glide::rest(500.0 + delta);
        let shift = Shift {
            from: delta,
            start: now,
            dur: 0.8,
        };
        let visual = glide.pos(now) - shift.value(now);
        assert!((visual - 500.0).abs() < 0.01);
    }
}
