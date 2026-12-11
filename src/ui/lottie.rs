//! Bodymovin JSON, drawn the way Tayf draws it.
//!
//! ThorVG rasterizes the requested frame into a straight-alpha buffer. GPUI
//! uploads that buffer as an image. A small icon keeps every frame it has
//! shown, so the press replays from the cache. A large one keeps only the
//! frame on screen.
//!
//! Clips live on [`Stage`], a separate entity (`MainWindow.lottie`). The window
//! root stays borrowed for the whole draw, so the canvas updates that entity.
//! ThorVG itself is `third_party/thorvg-sys`, with the C calls written out so
//! the build does not run bindgen.

use std::collections::HashMap;
use std::ffi::CString;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    canvas, div, prelude::*, px, Bounds, Corners, Entity, MouseButton, MouseDownEvent, Pixels,
    RenderImage, Rgba, SharedString,
};
use image::{Frame, RgbaImage};
use thorvg_sys as sys;

use crate::ui::main_window::MainWindow;

const MAX_EDGE: u32 = 512;
/// At or below this, frames stay cached. Above it, only the visible frame does.
const CACHE_EDGE: u32 = 128;

static ENGINE_READY: AtomicBool = AtomicBool::new(false);

fn ensure_engine() -> bool {
    if ENGINE_READY.load(Ordering::Acquire) {
        return true;
    }
    unsafe {
        let result = sys::tvg_engine_init(0);
        if result == sys::Tvg_Result::TVG_RESULT_SUCCESS {
            ENGINE_READY.store(true, Ordering::Release);
            true
        } else {
            false
        }
    }
}

/// How a clip moves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Play {
    /// Once, forward, resting on the last frame.
    Press,
    /// Once, backward, resting on the first frame.
    Reverse,
    /// From the start, forever.
    Loop,
}

/// Still frame while nothing is playing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    First,
    Last,
}

/// One Lottie file on screen.
#[must_use = "call .show() to draw the animation"]
pub(crate) struct Lottie {
    id: SharedString,
    json: &'static [u8],
    size: f32,
    play: Play,
    rest: Rest,
    scale: f32,
    tint: Option<Rgba>,
}

impl Lottie {
    pub(crate) fn new(id: impl Into<SharedString>, json: &'static [u8]) -> Self {
        Self {
            id: id.into(),
            json,
            size: 22.,
            play: Play::Press,
            rest: Rest::First,
            scale: 1.,
            tint: None,
        }
    }

    /// Box size in pixels. The glyph is rasterized at the window scale.
    pub(crate) fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    /// Play continuously instead of once per click.
    pub(crate) fn looped(mut self) -> Self {
        self.play = Play::Loop;
        self
    }

    /// Frame to show while this id has no run. Used by [`Self::glyph`].
    pub(crate) fn rest(mut self, rest: Rest) -> Self {
        self.rest = rest;
        self
    }

    /// Draw the current frame smaller, around its center. 1 leaves it alone.
    ///
    /// The raster stays at the layout size, so a press shrink does not miss the cache.
    pub(crate) fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// Replace the file's color. Alpha is kept and multiplied by `color`'s alpha.
    pub(crate) fn tint(mut self, color: Rgba) -> Self {
        self.tint = Some(color);
        self
    }

    pub(crate) fn show(
        self,
        window: &MainWindow,
        cx: &mut gpui::Context<MainWindow>,
    ) -> impl IntoElement {
        let stage = window.lottie.clone();
        let stage_press = stage.clone();
        let press_id = self.id.clone();
        let play = self.play;
        let interactive = play == Play::Press;
        div()
            .id(self.id.clone())
            .relative()
            .flex_shrink_0()
            .size(px(self.size))
            .when(interactive, |button| {
                button.cursor_pointer().occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        stage_press.update(cx, |stage, _| {
                            stage.restart(press_id.clone(), Play::Press);
                        });
                        cx.notify();
                    }),
                )
            })
            .child(clip_canvas(stage, self, None))
    }

    /// Draw the clip and leave clicks to the parent. [`Stage::play`] starts it.
    pub(crate) fn glyph(self, stage: Entity<Stage>) -> impl IntoElement {
        let hold = Some(self.rest);
        let size = self.size;
        div()
            .relative()
            .flex_shrink_0()
            .size(px(size))
            .child(clip_canvas(stage, self, hold))
    }
}

fn clip_canvas(stage: Entity<Stage>, clip: Lottie, hold: Option<Rest>) -> impl IntoElement {
    let Lottie {
        id,
        json,
        play,
        scale,
        tint,
        ..
    } = clip;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, app| {
            let scale_factor = window.scale_factor();
            let reduce = app.reduce_motion();
            let frame = stage.update(app, |stage, _| {
                stage.frame_for(&id, json, play, hold, bounds, scale_factor, reduce, tint)
            });
            let Some(frame) = frame else {
                return;
            };
            if let Some(stale) = frame.stale {
                let _ = window.drop_image(stale);
            }
            let _ = window.paint_image(
                bounds,
                centered(bounds, scale),
                Corners::default(),
                0.,
                frame.image,
                0,
                false,
            );
            if frame.advance {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn centered(bounds: Bounds<Pixels>, factor: f32) -> Bounds<Pixels> {
    if factor >= 0.999f32 {
        return bounds;
    }
    let width = bounds.size.width * factor;
    let height = bounds.size.height * factor;
    Bounds {
        origin: gpui::point(
            bounds.origin.x + (bounds.size.width - width) * 0.5f32,
            bounds.origin.y + (bounds.size.height - height) * 0.5f32,
        ),
        size: gpui::size(width, height),
    }
}

struct Drawn {
    image: Arc<RenderImage>,
    stale: Option<Arc<RenderImage>>,
    advance: bool,
}

#[derive(Default)]
pub(crate) struct Stage {
    clips: HashMap<usize, Slot>,
    runs: HashMap<SharedString, Run>,
}

struct Run {
    started: Instant,
    play: Play,
    /// Frame the run began on. `None` starts at the first frame, or the last one
    /// when playing backward.
    from: Option<f32>,
}

enum Slot {
    Clip(Clip),
    Failed,
}

struct Clip {
    loaded: Loaded,
    /// Cached frames for icon-sized playback.
    /// Keyed by pixel width, height, frame, and tint (`0` keeps the file color).
    cached: HashMap<(u32, u32, u32, u32), Arc<RenderImage>>,
    /// The one frame kept for a large playback.
    single: Option<(u32, u32, u32, u32, Arc<RenderImage>)>,
}

impl Stage {
    pub(crate) fn restart(&mut self, id: SharedString, play: Play) {
        self.runs.insert(
            id,
            Run {
                started: Instant::now(),
                play,
                from: None,
            },
        );
    }

    /// Play `json` on `id`. Forward runs to the last frame, backward to the first.
    ///
    /// A clip that is already moving reverses from the frame on screen.
    pub(crate) fn play(&mut self, id: SharedString, json: &'static [u8], forward: bool) {
        if !self.ensure_clip(json) {
            return;
        }
        let play = if forward { Play::Press } else { Play::Reverse };
        let from = self.shown_frame(&id, json);
        self.runs.insert(
            id,
            Run {
                started: Instant::now(),
                play,
                from,
            },
        );
    }

    fn ensure_clip(&mut self, json: &'static [u8]) -> bool {
        let key = json.as_ptr() as usize;
        if let Some(slot) = self.clips.get(&key) {
            return matches!(slot, Slot::Clip(_));
        }
        let slot = match Loaded::open(json) {
            Some(loaded) => Slot::Clip(Clip {
                loaded,
                cached: HashMap::new(),
                single: None,
            }),
            None => Slot::Failed,
        };
        let ok = matches!(slot, Slot::Clip(_));
        self.clips.insert(key, slot);
        ok
    }

    fn shown_frame(&self, id: &SharedString, json: &'static [u8]) -> Option<f32> {
        let run = self.runs.get(id)?;
        let key = json.as_ptr() as usize;
        let Slot::Clip(clip) = self.clips.get(&key)? else {
            return None;
        };
        let from = clip.loaded.origin(run.play, run.from);
        let (index, _) = clip
            .loaded
            .sample(run.started.elapsed().as_secs_f32(), run.play, from);
        Some(index as f32)
    }

    /// A held clip whose like-state no longer matches the direction it is playing.
    fn run_conflicts(&self, id: &SharedString, rest: Rest) -> bool {
        let Some(run) = self.runs.get(id) else {
            return false;
        };
        match run.play {
            Play::Loop => false,
            Play::Press => rest != Rest::Last,
            Play::Reverse => rest != Rest::First,
        }
    }

    fn frame_for(
        &mut self,
        id: &SharedString,
        json: &'static [u8],
        play: Play,
        hold: Option<Rest>,
        bounds: Bounds<Pixels>,
        scale: f32,
        reduce_motion: bool,
        tint: Option<Rgba>,
    ) -> Option<Drawn> {
        if !self.ensure_clip(json) {
            return None;
        }
        if let Some(rest) = hold {
            if self.run_conflicts(id, rest) {
                self.runs.remove(id);
            }
        }
        if play == Play::Loop && hold.is_none() && !reduce_motion && !self.runs.contains_key(id) {
            self.runs.insert(
                id.clone(),
                Run {
                    started: Instant::now(),
                    play: Play::Loop,
                    from: None,
                },
            );
        }

        let key = json.as_ptr() as usize;
        let (index, advance) = self.pick_frame(id, key, hold, reduce_motion)?;
        // A finished held clip sits on `hold` from here on, so another heart for
        // the same id can change that still without replaying the old run.
        if hold.is_some() && !advance && !reduce_motion {
            self.runs.remove(id);
        }

        let width = device_px(bounds.size.width, scale);
        let height = device_px(bounds.size.height, scale);
        if width == 0 || height == 0 {
            return None;
        }
        let Slot::Clip(clip) = self.clips.get_mut(&key)? else {
            return None;
        };
        let (image, stale) = clip.image(width, height, index, tint)?;
        Some(Drawn {
            image,
            stale,
            advance,
        })
    }

    fn pick_frame(
        &self,
        id: &SharedString,
        key: usize,
        hold: Option<Rest>,
        reduce_motion: bool,
    ) -> Option<(u32, bool)> {
        let Slot::Clip(clip) = self.clips.get(&key)? else {
            return None;
        };
        let still = match hold {
            Some(Rest::Last) => clip.loaded.last_frame,
            _ => 0,
        };
        if reduce_motion {
            return Some((still, false));
        }
        let Some(run) = self.runs.get(id) else {
            return Some((still, false));
        };
        let from = clip.loaded.origin(run.play, run.from);
        let (index, advance) =
            clip.loaded
                .sample(run.started.elapsed().as_secs_f32(), run.play, from);
        if hold.is_some() && !advance {
            Some((still, false))
        } else {
            Some((index, advance))
        }
    }
}

fn device_px(logical: Pixels, scale: f32) -> u32 {
    let px: f32 = logical.into();
    let edge = (px * scale).round();
    if edge < 1.0 {
        0
    } else {
        edge.min(MAX_EDGE as f32) as u32
    }
}

impl Clip {
    fn image(
        &mut self,
        width: u32,
        height: u32,
        frame: u32,
        tint: Option<Rgba>,
    ) -> Option<(Arc<RenderImage>, Option<Arc<RenderImage>>)> {
        let color = tint.map(tint_key).unwrap_or(0);
        let key = (width, height, frame, color);
        if width.max(height) <= CACHE_EDGE {
            if let Some(image) = self.cached.get(&key).cloned() {
                return Some((image, None));
            }
            let base = self.base_frame(width, height, frame)?;
            let image = match tint {
                Some(color) => tinted(&base, width, height, color).unwrap_or(base),
                None => base,
            };
            if color != 0 {
                self.cached.insert(key, image.clone());
            }
            return Some((image, None));
        }

        if let Some((w, h, f, c, image)) = &self.single {
            if *w == width && *h == height && *f == frame && *c == color {
                return Some((image.clone(), None));
            }
        }
        let raw = self.loaded.raster(frame, width, height)?;
        let image = match tint {
            Some(color) => tinted(&raw, width, height, color).unwrap_or(raw),
            None => raw,
        };
        let stale = self.single.take().map(|(_, _, _, _, old)| old);
        self.single = Some((width, height, frame, color, image.clone()));
        Some((image, stale))
    }

    fn base_frame(&mut self, width: u32, height: u32, frame: u32) -> Option<Arc<RenderImage>> {
        let key = (width, height, frame, 0);
        if let Some(image) = self.cached.get(&key).cloned() {
            return Some(image);
        }
        let image = self.loaded.raster(frame, width, height)?;
        self.cached.insert(key, image.clone());
        Some(image)
    }
}

struct Loaded {
    anim: sys::Tvg_Animation,
    pic: sys::Tvg_Paint,
    canvas: sys::Tvg_Canvas,
    size: (u32, u32),
    buffer: Vec<u32>,
    fps: f32,
    last_frame: u32,
}

impl Loaded {
    fn open(json: &[u8]) -> Option<Self> {
        if !ensure_engine() || json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_slice(json).ok()?;
        let object = value.as_object()?;
        if !object.contains_key("v") || !object.contains_key("layers") {
            return None;
        }
        let mime = CString::new("lottie+json").ok()?;

        unsafe {
            let anim = sys::tvg_lottie_animation_new();
            if anim.is_null() {
                return None;
            }
            let pic = sys::tvg_animation_get_picture(anim);
            if pic.is_null() {
                sys::tvg_animation_del(anim);
                return None;
            }
            let loaded = sys::tvg_picture_load_data(
                pic,
                json.as_ptr().cast(),
                json.len() as u32,
                mime.as_ptr(),
                ptr::null(),
                true,
            );
            if loaded != sys::Tvg_Result::TVG_RESULT_SUCCESS {
                sys::tvg_animation_del(anim);
                return None;
            }
            let canvas =
                sys::tvg_swcanvas_create(sys::Tvg_Engine_Option::TVG_ENGINE_OPTION_DEFAULT);
            if canvas.is_null() {
                sys::tvg_animation_del(anim);
                return None;
            }
            if sys::tvg_canvas_add(canvas, pic) != sys::Tvg_Result::TVG_RESULT_SUCCESS {
                sys::tvg_canvas_destroy(canvas);
                sys::tvg_animation_del(anim);
                return None;
            }

            let mut total = 0.0f32;
            sys::tvg_animation_get_total_frame(anim, &mut total);
            let mut duration = 0.0f32;
            sys::tvg_animation_get_duration(anim, &mut duration);
            let last_frame = (total.ceil() as u32).saturating_sub(1);
            let fps = if duration > 0.0 && total > 0.0 {
                total / duration
            } else {
                30.0
            };
            Some(Self {
                anim,
                pic,
                canvas,
                size: (0, 0),
                buffer: Vec::new(),
                fps,
                last_frame,
            })
        }
    }

    fn origin(&self, play: Play, from: Option<f32>) -> f32 {
        playback_origin(self.last_frame, play, from)
    }

    /// Frame index at `elapsed` seconds, and whether another frame should be scheduled.
    fn sample(&self, elapsed: f32, play: Play, from: f32) -> (u32, bool) {
        sample_frame(self.last_frame, self.fps, elapsed, play, from)
    }

    fn raster(&mut self, frame: u32, width: u32, height: u32) -> Option<Arc<RenderImage>> {
        let width = width.clamp(1, MAX_EDGE);
        let height = height.clamp(1, MAX_EDGE);
        unsafe {
            if self.size != (width, height) {
                self.buffer.resize((width * height) as usize, 0);
                let target = sys::tvg_swcanvas_set_target(
                    self.canvas,
                    self.buffer.as_mut_ptr(),
                    width,
                    width,
                    height,
                    sys::Tvg_Colorspace::TVG_COLORSPACE_ABGR8888S,
                );
                if target != sys::Tvg_Result::TVG_RESULT_SUCCESS {
                    return None;
                }
                sys::tvg_picture_set_size(self.pic, width as f32, height as f32);
                self.size = (width, height);
            }
            // The same frame again is not an error. ThorVG reports it as insufficient.
            let _ = sys::tvg_animation_set_frame(self.anim, frame as f32);
            sys::tvg_canvas_update(self.canvas);
            sys::tvg_canvas_draw(self.canvas, true);
            sys::tvg_canvas_sync(self.canvas);

            let bytes = std::slice::from_raw_parts(
                self.buffer.as_ptr().cast::<u8>(),
                self.buffer.len() * 4,
            );
            // ABGR8888S is R, G, B, A in memory. GPUI stores images as B, G, R, A.
            let mut bgra = bytes.to_vec();
            for pixel in bgra.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            let image = RgbaImage::from_raw(width, height, bgra)?;
            Some(Arc::new(RenderImage::new(vec![Frame::new(image)])))
        }
    }
}

impl Drop for Loaded {
    fn drop(&mut self) {
        unsafe {
            if !self.canvas.is_null() {
                sys::tvg_canvas_destroy(self.canvas);
                self.canvas = ptr::null_mut();
            }
            if !self.anim.is_null() {
                sys::tvg_animation_del(self.anim);
                self.anim = ptr::null_mut();
            }
        }
    }
}

// The handles are owned here and only touched on the UI thread.
unsafe impl Send for Loaded {}

fn playback_origin(last_frame: u32, play: Play, from: Option<f32>) -> f32 {
    from.unwrap_or(match play {
        Play::Reverse => last_frame as f32,
        Play::Press | Play::Loop => 0.0,
    })
}

/// Frame at `elapsed` seconds, and whether another frame should be scheduled.
fn sample_frame(last_frame: u32, fps: f32, elapsed: f32, play: Play, from: f32) -> (u32, bool) {
    if last_frame == 0 || fps <= 0.0 {
        return (0, false);
    }
    let travel = (elapsed * fps).floor().max(0.0) as u32;
    let from = from.round().clamp(0.0, last_frame as f32) as u32;
    match play {
        Play::Loop => (travel % (last_frame + 1), true),
        Play::Press => {
            let frame = from.saturating_add(travel);
            if frame >= last_frame {
                (last_frame, false)
            } else {
                (frame, true)
            }
        }
        Play::Reverse => {
            if travel >= from {
                (0, false)
            } else {
                (from - travel, true)
            }
        }
    }
}

fn tint_key(color: Rgba) -> u32 {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    (channel(color.color.red) << 24)
        | (channel(color.color.green) << 16)
        | (channel(color.color.blue) << 8)
        | channel(color.alpha)
}

fn tinted(source: &RenderImage, width: u32, height: u32, color: Rgba) -> Option<Arc<RenderImage>> {
    let bytes = source.as_bytes(0)?;
    if bytes.len() != (width * height * 4) as usize {
        return None;
    }
    let mut bgra = bytes.to_vec();
    let red = (color.color.red.clamp(0.0, 1.0) * 255.0).round() as u8;
    let green = (color.color.green.clamp(0.0, 1.0) * 255.0).round() as u8;
    let blue = (color.color.blue.clamp(0.0, 1.0) * 255.0).round() as u8;
    let alpha = color.alpha.clamp(0.0, 1.0);
    for pixel in bgra.chunks_exact_mut(4) {
        if pixel[3] == 0 {
            continue;
        }
        // GPUI images are B, G, R, A.
        pixel[0] = blue;
        pixel[1] = green;
        pixel[2] = red;
        if alpha < 1.0 {
            pixel[3] = (pixel[3] as f32 * alpha).round() as u8;
        }
    }
    let image = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(image)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: &str = r#"{"v":"5.5.2","fr":30,"ip":0,"op":60,"w":64,"h":64,"nm":"test","ddd":0,"assets":[],"layers":[{"ddd":0,"ind":1,"ty":4,"nm":"Shape","sr":1,"ks":{"o":{"a":0,"k":100},"r":{"a":0,"k":0},"p":{"a":0,"k":[32,32,0]},"a":{"a":0,"k":[0,0,0]},"s":{"a":0,"k":[100,100,100]}},"ao":0,"shapes":[{"ty":"rc","d":1,"s":{"a":0,"k":[20,20]},"p":{"a":0,"k":[0,0]},"r":{"a":0,"k":0},"nm":"Rectangle"},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100},"r":1,"bm":0,"nm":"Fill"}],"ip":0,"op":60,"st":0,"bm":0}]}"#;

    #[test]
    fn square_frame_is_not_empty() {
        let mut loaded = Loaded::open(SQUARE.as_bytes()).expect("lottie");
        let image = loaded.raster(0, 32, 32).expect("frame");
        let bytes = image.as_bytes(0).expect("pixels");
        assert_eq!(bytes.len(), 32 * 32 * 4);
        assert!(bytes.iter().any(|byte| *byte != 0));
    }

    #[test]
    fn a_press_runs_forward_and_rests_on_the_last_frame() {
        assert_eq!(sample_frame(9, 30.0, 0.0, Play::Press, 0.0), (0, true));
        assert_eq!(
            sample_frame(9, 30.0, 4.0 / 30.0, Play::Press, 0.0),
            (4, true)
        );
        assert_eq!(
            sample_frame(9, 30.0, 9.0 / 30.0, Play::Press, 0.0),
            (9, false)
        );
        assert_eq!(sample_frame(9, 30.0, 1.0, Play::Press, 0.0), (9, false));
    }

    #[test]
    fn a_reverse_run_plays_back_to_the_first_frame() {
        assert_eq!(sample_frame(9, 30.0, 0.0, Play::Reverse, 9.0), (9, true));
        assert_eq!(
            sample_frame(9, 30.0, 4.0 / 30.0, Play::Reverse, 9.0),
            (5, true)
        );
        assert_eq!(
            sample_frame(9, 30.0, 9.0 / 30.0, Play::Reverse, 9.0),
            (0, false)
        );
    }

    #[test]
    fn a_reverse_that_starts_midway_does_not_jump_to_the_end() {
        assert_eq!(sample_frame(9, 30.0, 0.0, Play::Reverse, 4.0), (4, true));
        assert_eq!(
            sample_frame(9, 30.0, 4.0 / 30.0, Play::Reverse, 4.0),
            (0, false)
        );
        assert_eq!(playback_origin(9, Play::Reverse, None), 9.0);
        assert_eq!(playback_origin(9, Play::Press, None), 0.0);
    }
}
