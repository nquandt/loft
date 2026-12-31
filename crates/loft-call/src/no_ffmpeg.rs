//! The prebuilt libwebrtc has FFmpeg inside (LGPL), for H.264 in software. These empty functions
//! take the place of the ones that its H.264 decoder calls, so the linker leaves FFmpeg out.
//! The bindings then find no such decoder and do not offer one. On a Mac, H.264 stays: the
//! system decodes and encodes it. OpenH264, the encoder in software, goes the same way: Cisco pays
//! the patent fees only for its own finished file, not for a copy inside another program.

use std::{
    ffi::{c_int, c_void},
    hint::black_box,
};

// For Linux, LiveKit has put `LK_` before the names of FFmpeg, but not before those of OpenH264.

macro_rules! nothing {
    ($($name:ident)*) => {$(
        // SAFETY: FFmpeg is not linked, so the name exists only once. Callers read a null pointer.
        #[cfg_attr(target_os = "linux", unsafe(export_name = concat!("LK_", stringify!($name))))]
        #[cfg_attr(not(target_os = "linux"), unsafe(no_mangle))]
        extern "C" fn $name() -> *mut c_void {
            std::ptr::null_mut()
        }
    )*};
}

macro_rules! fails {
    ($($name:ident)*) => {$(
        // SAFETY: as above. Callers read a negative number as an error.
        #[cfg_attr(target_os = "linux", unsafe(export_name = concat!("LK_", stringify!($name))))]
        #[cfg_attr(not(target_os = "linux"), unsafe(no_mangle))]
        extern "C" fn $name() -> c_int {
            -1
        }
    )*};
}

nothing! {
    av_buffer_create av_buffer_get_opaque av_frame_alloc av_frame_free av_frame_unref
    av_packet_alloc av_packet_free avcodec_align_dimensions avcodec_find_decoder
}
fails! { av_image_check_size avcodec_open2 avcodec_receive_frame avcodec_send_packet }

// SAFETY: OpenH264 is not linked, so the name exists only once. Not zero is an error.
#[unsafe(no_mangle)]
extern "C" fn WelsCreateSVCEncoder() -> c_int {
    -1
}

// SAFETY: as above. Without an encoder nobody calls it.
#[unsafe(no_mangle)]
extern "C" fn WelsDestroySVCEncoder() {}

/// Must be called before anything of libWebRTC. The linker takes this file only if the program uses
/// something of it, and it must have it before it looks for the same names in libwebrtc.
pub fn leave_out() {
    black_box(avcodec_find_decoder as extern "C" fn() -> *mut c_void);
    black_box(WelsCreateSVCEncoder as extern "C" fn() -> c_int);
    black_box(avcodec_alloc_context3 as extern "C" fn() -> *mut Settings);
}

/// Far more than the real one has. The decoder writes its settings here before it looks for a
/// codec and finds none.
type Settings = [u64; 4096];

// SAFETY: as above.
#[cfg_attr(target_os = "linux", unsafe(export_name = "LK_avcodec_alloc_context3"))]
#[cfg_attr(not(target_os = "linux"), unsafe(no_mangle))]
extern "C" fn avcodec_alloc_context3() -> *mut Settings {
    Box::into_raw(Box::new([0; 4096]))
}

/// # Safety
/// `settings` points to null or to a result of `avcodec_alloc_context3`.
#[cfg_attr(target_os = "linux", unsafe(export_name = "LK_avcodec_free_context"))]
#[cfg_attr(not(target_os = "linux"), unsafe(no_mangle))]
unsafe extern "C" fn avcodec_free_context(settings: *mut *mut Settings) {
    // SAFETY: the caller promises it, and the null pointer that stays prevents a second time.
    unsafe {
        if !(*settings).is_null() {
            drop(Box::from_raw(*settings));
            *settings = std::ptr::null_mut();
        }
    }
}
