//! Optional standalone DeepFilterNet 3 C-ABI module (`shadowcord-dfn.dll`).
//!
//! Loaded dynamically on demand by `dc-winaudio::dfn` inside `dc-voice`'s
//! dedicated `"dc-voice-denoise"` thread so `shadowcord.exe` does not link
//! `deep_filter` / `tract` or keep its model weights in RAM when unused.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

use deep_filter as df;
use df::tract::{DfParams, DfTract, RuntimeParams};

const DFN_ABI_VERSION: u32 = 1;
const BLOCK: usize = 480;

struct DfnState {
    model: DfTract,
    fresh: DfTract,
    dirty: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn dfn_abi_version() -> u32 {
    DFN_ABI_VERSION
}

/// Creates a single-channel 48 kHz DeepFilterNet 3 instance.
///
/// Writes the model's sample delay (`fft_size - hop_size + lookahead * hop_size`)
/// to `out_delay` when non-null. Returns null on error or panic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dfn_create(
    atten_lim_db: f32,
    min_db_thresh: f32,
    max_db_erb_thresh: f32,
    max_db_df_thresh: f32,
    out_delay: *mut u32,
) -> *mut c_void {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let params = RuntimeParams::default_with_ch(1)
            .with_atten_lim(atten_lim_db)
            .with_thresholds(min_db_thresh, max_db_erb_thresh, max_db_df_thresh);
        let model = DfTract::new(DfParams::default(), &params).ok()?;
        let delay = model.fft_size.saturating_sub(model.hop_size)
            + model.lookahead * model.hop_size;
        if !out_delay.is_null() {
            unsafe {
                *out_delay = delay as u32;
            }
        }
        let fresh = model.clone();
        Some(Box::into_raw(Box::new(DfnState {
            model,
            fresh,
            dirty: false,
        })) as *mut c_void)
    }));
    result.ok().flatten().unwrap_or(std::ptr::null_mut())
}

/// Processes one 480-sample (10 ms at 48 kHz) mono `f32` frame.
///
/// Returns `0` on success, `-1` on invalid arguments, inference error, or panic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dfn_process(
    state: *mut c_void,
    noisy_480: *const f32,
    enhanced_480: *mut f32,
    out_lsnr: *mut f32,
) -> i32 {
    if state.is_null() || noisy_480.is_null() || enhanced_480.is_null() {
        return -1;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let st = unsafe { &mut *(state as *mut DfnState) };
        let noisy_slice = unsafe { slice::from_raw_parts(noisy_480, BLOCK) };
        let enhanced_slice = unsafe { slice::from_raw_parts_mut(enhanced_480, BLOCK) };
        let Ok(noisy) = ndarray::ArrayView2::from_shape((1, BLOCK), noisy_slice) else {
            return -1;
        };
        let Ok(enhanced) = ndarray::ArrayViewMut2::from_shape((1, BLOCK), enhanced_slice) else {
            return -1;
        };
        st.dirty = true;
        match st.model.process(noisy, enhanced) {
            Ok(lsnr) => {
                if !out_lsnr.is_null() {
                    unsafe {
                        *out_lsnr = lsnr;
                    }
                }
                0
            }
            Err(_) => -1,
        }
    }));
    result.unwrap_or(-1)
}

/// Resets the recurrent state of the model by cloning the clean initial state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dfn_reset(state: *mut c_void) -> i32 {
    if state.is_null() {
        return -1;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let st = unsafe { &mut *(state as *mut DfnState) };
        if st.dirty {
            st.model = st.fresh.clone();
            st.dirty = false;
        }
        0
    }));
    result.unwrap_or(-1)
}

/// Destroys a previously created DeepFilterNet state handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dfn_destroy(state: *mut c_void) {
    if state.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        drop(Box::from_raw(state as *mut DfnState));
    }));
}
