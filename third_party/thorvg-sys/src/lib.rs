//! The ThorVG calls Muzeeka uses. Written by hand so the build does not need libclang.

#![allow(non_camel_case_types)]
#![allow(non_upper_case_globals)]

use std::os::raw::{c_char, c_uint};

pub enum _Tvg_Canvas {}
pub enum _Tvg_Paint {}
pub enum _Tvg_Animation {}

pub type Tvg_Canvas = *mut _Tvg_Canvas;
pub type Tvg_Paint = *mut _Tvg_Paint;
pub type Tvg_Animation = *mut _Tvg_Animation;

#[repr(u32)]
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Tvg_Result {
    TVG_RESULT_SUCCESS = 0,
    TVG_RESULT_INVALID_ARGUMENT = 1,
    TVG_RESULT_INSUFFICIENT_CONDITION = 2,
    TVG_RESULT_FAILED_ALLOCATION = 3,
    TVG_RESULT_MEMORY_CORRUPTION = 4,
    TVG_RESULT_NOT_SUPPORTED = 5,
    TVG_RESULT_UNKNOWN = 255,
}

#[repr(u32)]
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Tvg_Colorspace {
    TVG_COLORSPACE_ABGR8888 = 0,
    TVG_COLORSPACE_ARGB8888 = 1,
    TVG_COLORSPACE_ABGR8888S = 2,
    TVG_COLORSPACE_ARGB8888S = 3,
    TVG_COLORSPACE_GRAYSCALE8 = 4,
    TVG_COLORSPACE_UNKNOWN = 255,
}

#[repr(u32)]
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Tvg_Engine_Option {
    TVG_ENGINE_OPTION_NONE = 0,
    TVG_ENGINE_OPTION_DEFAULT = 1,
    TVG_ENGINE_OPTION_SMART_RENDER = 2,
    TVG_ENGINE_OPTION_ALIASED = 4,
}

unsafe extern "C" {
    pub fn tvg_engine_init(threads: c_uint) -> Tvg_Result;
    pub fn tvg_swcanvas_create(op: Tvg_Engine_Option) -> Tvg_Canvas;
    pub fn tvg_swcanvas_set_target(
        canvas: Tvg_Canvas,
        buffer: *mut u32,
        stride: u32,
        w: u32,
        h: u32,
        cs: Tvg_Colorspace,
    ) -> Tvg_Result;
    pub fn tvg_canvas_destroy(canvas: Tvg_Canvas) -> Tvg_Result;
    pub fn tvg_canvas_add(canvas: Tvg_Canvas, paint: Tvg_Paint) -> Tvg_Result;
    pub fn tvg_canvas_update(canvas: Tvg_Canvas) -> Tvg_Result;
    pub fn tvg_canvas_draw(canvas: Tvg_Canvas, clear: bool) -> Tvg_Result;
    pub fn tvg_canvas_sync(canvas: Tvg_Canvas) -> Tvg_Result;
    pub fn tvg_picture_load_data(
        picture: Tvg_Paint,
        data: *const u8,
        size: u32,
        mimetype: *const c_char,
        rpath: *const c_char,
        copy: bool,
    ) -> Tvg_Result;
    pub fn tvg_picture_set_size(picture: Tvg_Paint, w: f32, h: f32) -> Tvg_Result;
    pub fn tvg_animation_set_frame(animation: Tvg_Animation, no: f32) -> Tvg_Result;
    pub fn tvg_animation_get_picture(animation: Tvg_Animation) -> Tvg_Paint;
    pub fn tvg_animation_get_total_frame(animation: Tvg_Animation, cnt: *mut f32) -> Tvg_Result;
    pub fn tvg_animation_get_duration(animation: Tvg_Animation, duration: *mut f32) -> Tvg_Result;
    pub fn tvg_animation_del(animation: Tvg_Animation) -> Tvg_Result;
    pub fn tvg_lottie_animation_new() -> Tvg_Animation;
}
