//! Vector inner loops of the two colour conversions that run on every frame:
//! BGRA to NV12 ahead of every encoder that takes its picture from main
//! memory (`encode::nv12`), and I420 to RGBA in the decoder worker
//! (`decode::aom`). ADR 0178.
//!
//! LLVM does not vectorise either loop by itself: at 1080p on one core,
//! building for AVX2 bought the NV12 conversion 17% and made the RGBA one
//! slower. Each function here converts the longest prefix of a row it can in
//! whole vectors and returns how many pixels across that was; the caller's
//! scalar loop finishes the row and stays the reference. The vector code
//! makes exactly the bytes that loop does — the tests beside each caller
//! compare the two on random pictures.
//!
//! x86-64 picks AVX2 at run time, since a release build targets the baseline
//! x86-64 and has to run on a CPU without it. 64-bit Arm always has NEON.
//! Every other target converts with the scalar loop alone.
//!
//! The file depends on nothing else in the crate, so it can be built and
//! checked on its own on a machine of the other architecture.

#![allow(
    dead_code,
    reason = "each half is used only by the encoders or the decoder its feature builds"
)]

/// Converts the first pixels of a pair of BGRA rows (`top` and `bottom`) to
/// NV12: luma into `y_top` and `y_bottom`, and the interleaved U and V of each
/// 2x2 block into `uv`. Returns how many pixels across it converted: a
/// multiple of 16, and 0 where the CPU has no vector unit this knows.
pub(crate) fn bgra_to_nv12_prefix(
    top: &[u8],
    bottom: &[u8],
    y_top: &mut [u8],
    y_bottom: &mut [u8],
    uv: &mut [u8],
) -> usize {
    let width = (top.len() / 4)
        .min(bottom.len() / 4)
        .min(y_top.len())
        .min(y_bottom.len())
        .min(uv.len());
    let done = width / 16 * 16;
    if done == 0 {
        return 0;
    }
    let (top, bottom) = (&top[..done * 4], &bottom[..done * 4]);
    let (y_top, y_bottom, uv) = (&mut y_top[..done], &mut y_bottom[..done], &mut uv[..done]);

    #[cfg(target_arch = "x86_64")]
    {
        if !std::is_x86_feature_detected!("avx2") {
            return 0;
        }
        // SAFETY: the CPU has AVX2, checked just above.
        unsafe { x86::bgra_to_nv12(top, bottom, y_top, y_bottom, uv) };
        done
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is part of every aarch64 target.
        unsafe { neon::bgra_to_nv12(top, bottom, y_top, y_bottom, uv) };
        done
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = (top, bottom, y_top, y_bottom, uv);
        0
    }
}

/// Converts the first pixels of one row of studio-range I420 (`y`, and the
/// half-width `u` and `v` rows it shares with its neighbour) to full-range
/// RGBA in `out`. Returns how many pixels across it converted: a multiple of
/// 16, and 0 where the CPU has no vector unit this knows.
pub(crate) fn i420_to_rgba_prefix(y: &[u8], u: &[u8], v: &[u8], out: &mut [u8]) -> usize {
    let width = y.len().min(u.len() * 2).min(v.len() * 2).min(out.len() / 4);
    let done = width / 16 * 16;
    if done == 0 {
        return 0;
    }
    let (y, u, v) = (&y[..done], &u[..done / 2], &v[..done / 2]);
    let out = &mut out[..done * 4];

    #[cfg(target_arch = "x86_64")]
    {
        if !std::is_x86_feature_detected!("avx2") {
            return 0;
        }
        // SAFETY: the CPU has AVX2, checked just above.
        unsafe { x86::i420_to_rgba(y, u, v, out) };
        done
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is part of every aarch64 target.
        unsafe { neon::i420_to_rgba(y, u, v, out) };
        done
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = (y, u, v, out);
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The byte-for-byte comparisons beside the callers prove nothing on a
    /// machine where the vector code never ran: this says whether it did.
    #[test]
    fn the_vector_code_runs_where_the_cpu_has_it() {
        #[cfg(target_arch = "x86_64")]
        let expected = if std::is_x86_feature_detected!("avx2") {
            16
        } else {
            0
        };
        #[cfg(target_arch = "aarch64")]
        let expected = 16;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let expected = 0;

        let rows = [0u8; 64];
        let (mut y_top, mut y_bottom, mut uv) = ([0u8; 16], [0u8; 16], [0u8; 16]);
        assert_eq!(
            bgra_to_nv12_prefix(&rows, &rows, &mut y_top, &mut y_bottom, &mut uv),
            expected
        );
        let mut rgba = [0u8; 64];
        assert_eq!(
            i420_to_rgba_prefix(&[0; 16], &[0; 8], &[0; 8], &mut rgba),
            expected
        );
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_loadl_epi64, _mm_loadu_si128, _mm_srli_si128, _mm_storeu_si128,
        _mm256_add_epi16, _mm256_add_epi32, _mm256_castsi256_si128, _mm256_cvtepu8_epi16,
        _mm256_cvtepu8_epi32, _mm256_hadd_epi32, _mm256_madd_epi16, _mm256_max_epi32,
        _mm256_min_epi32, _mm256_mullo_epi32, _mm256_or_si256, _mm256_packs_epi32,
        _mm256_packus_epi16, _mm256_permute4x64_epi64, _mm256_permutevar8x32_epi32,
        _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setr_epi16, _mm256_setr_epi32,
        _mm256_setzero_si256, _mm256_shuffle_epi32, _mm256_slli_epi32, _mm256_srai_epi32,
        _mm256_srli_epi16, _mm256_storeu_si256, _mm256_sub_epi32,
    };

    /// `top`, `bottom` (BGRA) and `y_top`, `y_bottom`, `uv` all cover the same
    /// whole number of 16-pixel steps; [`super::bgra_to_nv12_prefix`] cut them.
    #[target_feature(enable = "avx2")]
    pub(super) fn bgra_to_nv12(
        top: &[u8],
        bottom: &[u8],
        y_top: &mut [u8],
        y_bottom: &mut [u8],
        uv: &mut [u8],
    ) {
        // BT.601 studio-range weights for a pixel widened to B, G, R, A.
        let luma = _mm256_setr_epi16(
            25, 129, 66, 0, 25, 129, 66, 0, 25, 129, 66, 0, 25, 129, 66, 0,
        );
        // U's weights in each lane's low half and V's in its high half, so one
        // `madd` over a block's mean, which fills both halves, yields both.
        let chroma = _mm256_setr_epi16(
            112, -74, -38, 0, -18, -94, 112, 0, 112, -74, -38, 0, -18, -94, 112, 0,
        );
        let steps = top
            .as_chunks::<64>()
            .0
            .iter()
            .zip(bottom.as_chunks::<64>().0)
            .zip(y_top.as_chunks_mut::<16>().0)
            .zip(y_bottom.as_chunks_mut::<16>().0)
            .zip(uv.as_chunks_mut::<16>().0);
        for ((((top, bottom), y_top), y_bottom), uv) in steps {
            let top = widen(top);
            let bottom = widen(bottom);
            store(y_top, luma_of(&top, luma));
            store(y_bottom, luma_of(&bottom, luma));
            store(uv, chroma_of(&top, &bottom, chroma));
        }
    }

    /// Sixteen BGRA pixels widened to 16 bits, four to a vector: two pixels in
    /// the low lane, the next two in the high lane.
    #[target_feature(enable = "avx2")]
    fn widen(pixels: &[u8; 64]) -> [__m256i; 4] {
        // SAFETY: each load reads 16 bytes at 0, 16, 32 or 48 of a 64-byte
        // array; `loadu` takes any alignment.
        unsafe {
            [0, 16, 32, 48]
                .map(|at| _mm256_cvtepu8_epi16(_mm_loadu_si128(pixels.as_ptr().add(at).cast())))
        }
    }

    /// Luma of the sixteen pixels `widen` made, in order.
    #[target_feature(enable = "avx2")]
    fn luma_of(pixels: &[__m256i; 4], weights: __m256i) -> __m128i {
        // Per lane: pixels 0, 1, 4, 5 then 2, 3, 6, 7 — `in_order` undoes it.
        let low = _mm256_hadd_epi32(
            _mm256_madd_epi16(pixels[0], weights),
            _mm256_madd_epi16(pixels[1], weights),
        );
        let high = _mm256_hadd_epi32(
            _mm256_madd_epi16(pixels[2], weights),
            _mm256_madd_epi16(pixels[3], weights),
        );
        in_order(low, high, 16)
    }

    /// The interleaved U and V of the eight 2x2 blocks the two rows of
    /// sixteen pixels make, in order.
    #[target_feature(enable = "avx2")]
    fn chroma_of(top: &[__m256i; 4], bottom: &[__m256i; 4], weights: __m256i) -> __m128i {
        let block = |at: usize| {
            // A column pair's sum over both rows, then each pixel's half
            // swapped onto the other: both halves of a lane hold its block's
            // sum. Its mean truncates, as the scalar `/ 4` of a sum does.
            let sum = _mm256_add_epi16(top[at], bottom[at]);
            let sum = _mm256_add_epi16(sum, _mm256_shuffle_epi32::<0b0100_1110>(sum));
            _mm256_madd_epi16(_mm256_srli_epi16::<2>(sum), weights)
        };
        // Per lane: blocks 0, 2 then 1, 3 (U and V each), and on — the same
        // order `luma_of` has, so `in_order` undoes this too.
        let low = _mm256_hadd_epi32(block(0), block(1));
        let high = _mm256_hadd_epi32(block(2), block(3));
        in_order(low, high, 128)
    }

    /// Rounds, shifts, offsets and narrows sixteen weighted sums to bytes,
    /// saturating as the scalar `clamp_u8` does, and puts them back in pixel
    /// order: `hadd` leaves them lane-interleaved in pairs.
    #[target_feature(enable = "avx2")]
    fn in_order(low: __m256i, high: __m256i, offset: i16) -> __m128i {
        let round = _mm256_set1_epi32(128);
        let low = _mm256_srai_epi32::<8>(_mm256_add_epi32(low, round));
        let high = _mm256_srai_epi32::<8>(_mm256_add_epi32(high, round));
        let words = _mm256_add_epi16(_mm256_packs_epi32(low, high), _mm256_set1_epi16(offset));
        let words = _mm256_permutevar8x32_epi32(words, _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7));
        let bytes = _mm256_packus_epi16(words, words);
        _mm256_castsi256_si128(_mm256_permute4x64_epi64::<0b1000>(bytes))
    }

    #[target_feature(enable = "avx2")]
    fn store(out: &mut [u8; 16], bytes: __m128i) {
        // SAFETY: a 16-byte store into a 16-byte array; `storeu` takes any
        // alignment.
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), bytes) };
    }

    /// `y` and `out` cover the same whole number of 16-pixel steps, and `u`
    /// and `v` half as many bytes as `y`; [`super::i420_to_rgba_prefix`] cut
    /// them.
    #[target_feature(enable = "avx2")]
    pub(super) fn i420_to_rgba(y: &[u8], u: &[u8], v: &[u8], out: &mut [u8]) {
        let steps = y
            .as_chunks::<16>()
            .0
            .iter()
            .zip(u.as_chunks::<8>().0)
            .zip(v.as_chunks::<8>().0)
            .zip(out.as_chunks_mut::<64>().0);
        for (((y, u), v), out) in steps {
            // SAFETY: 16 bytes from a 16-byte array and 8 from each 8-byte
            // one; neither load needs alignment.
            let (y, u, v) = unsafe {
                (
                    _mm_loadu_si128(y.as_ptr().cast()),
                    _mm256_cvtepu8_epi32(_mm_loadl_epi64(u.as_ptr().cast())),
                    _mm256_cvtepu8_epi32(_mm_loadl_epi64(v.as_ptr().cast())),
                )
            };
            // Each chroma sample covers two pixels.
            let first = _mm256_setr_epi32(0, 0, 1, 1, 2, 2, 3, 3);
            let second = _mm256_setr_epi32(4, 4, 5, 5, 6, 6, 7, 7);
            let left = rgba(
                _mm256_cvtepu8_epi32(y),
                _mm256_permutevar8x32_epi32(u, first),
                _mm256_permutevar8x32_epi32(v, first),
            );
            let right = rgba(
                _mm256_cvtepu8_epi32(_mm_srli_si128::<8>(y)),
                _mm256_permutevar8x32_epi32(u, second),
                _mm256_permutevar8x32_epi32(v, second),
            );
            // SAFETY: two 32-byte stores at 0 and 32 of a 64-byte array;
            // `storeu` takes any alignment.
            unsafe {
                _mm256_storeu_si256(out.as_mut_ptr().cast(), left);
                _mm256_storeu_si256(out.as_mut_ptr().add(32).cast(), right);
            }
        }
    }

    /// Eight pixels from their luma and chroma as 32-bit lanes, each lane
    /// coming back as one RGBA pixel.
    #[target_feature(enable = "avx2")]
    fn rgba(luma: __m256i, u: __m256i, v: __m256i) -> __m256i {
        let k = _mm256_set1_epi32;
        let luma = _mm256_mullo_epi32(_mm256_sub_epi32(luma, k(16)), k(298));
        let blue_diff = _mm256_sub_epi32(u, k(128));
        let red_diff = _mm256_sub_epi32(v, k(128));
        let channel = |sum: __m256i| {
            let shifted = _mm256_srai_epi32::<8>(_mm256_add_epi32(sum, k(128)));
            _mm256_min_epi32(_mm256_max_epi32(shifted, _mm256_setzero_si256()), k(255))
        };
        let red = channel(_mm256_add_epi32(luma, _mm256_mullo_epi32(red_diff, k(409))));
        let green = channel(_mm256_sub_epi32(
            luma,
            _mm256_add_epi32(
                _mm256_mullo_epi32(blue_diff, k(100)),
                _mm256_mullo_epi32(red_diff, k(208)),
            ),
        ));
        let blue = channel(_mm256_add_epi32(
            luma,
            _mm256_mullo_epi32(blue_diff, k(516)),
        ));
        let pixel = _mm256_or_si256(red, _mm256_slli_epi32::<8>(green));
        let pixel = _mm256_or_si256(pixel, _mm256_slli_epi32::<16>(blue));
        _mm256_or_si256(pixel, k(-0x0100_0000))
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::{
        int16x8_t, int32x4_t, uint8x8_t, uint8x8x2_t, uint8x16_t, uint8x16x4_t, vaddq_s16,
        vaddq_u8, vcombine_u8, vcombine_u16, vdup_n_u8, vdupq_n_s16, vdupq_n_u8, vget_high_u8,
        vget_low_s16, vget_low_u8, vld1_u8, vld1q_u8, vld4q_u8, vmlal_high_n_s16, vmlal_high_u8,
        vmlal_n_s16, vmlal_u8, vmlsl_high_n_s16, vmlsl_n_s16, vmlsq_n_s16, vmull_high_n_s16,
        vmull_high_u8, vmull_n_s16, vmull_u8, vmulq_n_s16, vpadalq_u8, vpaddlq_u8, vqmovn_u16,
        vqmovun_s16, vqrshrun_n_s32, vreinterpretq_s16_u16, vrshrn_n_u16, vrshrq_n_s16,
        vshrq_n_u16, vst2_u8, vst4q_u8, vsubl_u8, vzip_u8,
    };

    /// `top`, `bottom` (BGRA) and `y_top`, `y_bottom`, `uv` all cover the same
    /// whole number of 16-pixel steps; [`super::bgra_to_nv12_prefix`] cut them.
    #[target_feature(enable = "neon")]
    pub(super) fn bgra_to_nv12(
        top: &[u8],
        bottom: &[u8],
        y_top: &mut [u8],
        y_bottom: &mut [u8],
        uv: &mut [u8],
    ) {
        let steps = top
            .as_chunks::<64>()
            .0
            .iter()
            .zip(bottom.as_chunks::<64>().0)
            .zip(y_top.as_chunks_mut::<16>().0)
            .zip(y_bottom.as_chunks_mut::<16>().0)
            .zip(uv.as_chunks_mut::<16>().0);
        for ((((top, bottom), y_top), y_bottom), uv) in steps {
            // SAFETY: each load reads all 64 bytes of a 64-byte array, split
            // into its B, G, R and A planes; each store writes exactly the 16
            // bytes of a 16-byte array. NEON needs no alignment.
            unsafe {
                let top = vld4q_u8(top.as_ptr());
                let bottom = vld4q_u8(bottom.as_ptr());
                vst1q(y_top, luma_of(top));
                vst1q(y_bottom, luma_of(bottom));
                let (u, v) = chroma_of(top, bottom);
                vst2_u8(uv.as_mut_ptr(), uint8x8x2_t(u, v));
            }
        }
    }

    #[target_feature(enable = "neon")]
    fn vst1q(out: &mut [u8; 16], bytes: uint8x16_t) {
        // SAFETY: a 16-byte store into a 16-byte array.
        unsafe { std::arch::aarch64::vst1q_u8(out.as_mut_ptr(), bytes) };
    }

    /// Luma of sixteen pixels split into B, G, R and A planes. The weighted
    /// sum stays under 2^16 (at most 220 * 255 + 128), so it is unsigned
    /// 16-bit throughout, and the rounding narrow is the scalar `+ 128 >> 8`.
    #[target_feature(enable = "neon")]
    fn luma_of(pixels: uint8x16x4_t) -> uint8x16_t {
        let uint8x16x4_t(blue, green, red, _) = pixels;
        let low = vmlal_u8(
            vmlal_u8(
                vmull_u8(vget_low_u8(blue), vdup_n_u8(25)),
                vget_low_u8(green),
                vdup_n_u8(129),
            ),
            vget_low_u8(red),
            vdup_n_u8(66),
        );
        let high = vmlal_high_u8(
            vmlal_high_u8(vmull_high_u8(blue, vdupq_n_u8(25)), green, vdupq_n_u8(129)),
            red,
            vdupq_n_u8(66),
        );
        vaddq_u8(
            vcombine_u8(vrshrn_n_u16::<8>(low), vrshrn_n_u16::<8>(high)),
            vdupq_n_u8(16),
        )
    }

    /// U and V of the eight 2x2 blocks two rows of sixteen pixels make. Each
    /// weighted sum stays within ±2^15 (at most 112 * 255 + 128 either way),
    /// so they are signed 16-bit, and the rounding shift is the scalar
    /// `+ 128 >> 8`.
    #[target_feature(enable = "neon")]
    fn chroma_of(top: uint8x16x4_t, bottom: uint8x16x4_t) -> (uint8x8_t, uint8x8_t) {
        // A block's sum: the pair across, plus the pair below. Its mean
        // truncates, as the scalar `/ 4` of a sum does.
        let mean = |above: uint8x16_t, below: uint8x16_t| -> int16x8_t {
            vreinterpretq_s16_u16(vshrq_n_u16::<2>(vpadalq_u8(vpaddlq_u8(above), below)))
        };
        let blue = mean(top.0, bottom.0);
        let green = mean(top.1, bottom.1);
        let red = mean(top.2, bottom.2);
        let narrow =
            |sum: int16x8_t| vqmovun_s16(vaddq_s16(vrshrq_n_s16::<8>(sum), vdupq_n_s16(128)));
        let u = vmlsq_n_s16(vmlsq_n_s16(vmulq_n_s16(blue, 112), green, 74), red, 38);
        let v = vmlsq_n_s16(vmlsq_n_s16(vmulq_n_s16(red, 112), green, 94), blue, 18);
        (narrow(u), narrow(v))
    }

    /// `y` and `out` cover the same whole number of 16-pixel steps, and `u`
    /// and `v` half as many bytes as `y`; [`super::i420_to_rgba_prefix`] cut
    /// them.
    #[target_feature(enable = "neon")]
    pub(super) fn i420_to_rgba(y: &[u8], u: &[u8], v: &[u8], out: &mut [u8]) {
        let steps = y
            .as_chunks::<16>()
            .0
            .iter()
            .zip(u.as_chunks::<8>().0)
            .zip(v.as_chunks::<8>().0)
            .zip(out.as_chunks_mut::<64>().0);
        for (((y, u), v), out) in steps {
            // SAFETY: 16 bytes from a 16-byte array, 8 from each 8-byte one,
            // and a store of all 64 bytes of a 64-byte array, interleaved as
            // R, G, B, A. NEON needs no alignment.
            unsafe {
                let y = vld1q_u8(y.as_ptr());
                // Each chroma sample covers two pixels.
                let u = vzip_u8(vld1_u8(u.as_ptr()), vld1_u8(u.as_ptr()));
                let v = vzip_u8(vld1_u8(v.as_ptr()), vld1_u8(v.as_ptr()));
                let left = rgba(vget_low_u8(y), u.0, v.0);
                let right = rgba(vget_high_u8(y), u.1, v.1);
                vst4q_u8(
                    out.as_mut_ptr(),
                    uint8x16x4_t(
                        vcombine_u8(left.0, right.0),
                        vcombine_u8(left.1, right.1),
                        vcombine_u8(left.2, right.2),
                        vdupq_n_u8(0xff),
                    ),
                );
            }
        }
    }

    /// Red, green and blue of eight pixels. The differences from 16 and 128
    /// wrap in unsigned 16 bits and read back as the signed values they are;
    /// the sums need 32 bits.
    #[target_feature(enable = "neon")]
    fn rgba(luma: uint8x8_t, u: uint8x8_t, v: uint8x8_t) -> (uint8x8_t, uint8x8_t, uint8x8_t) {
        let luma = vreinterpretq_s16_u16(vsubl_u8(luma, vdup_n_u8(16)));
        let blue_diff = vreinterpretq_s16_u16(vsubl_u8(u, vdup_n_u8(128)));
        let red_diff = vreinterpretq_s16_u16(vsubl_u8(v, vdup_n_u8(128)));
        let low = vmull_n_s16(vget_low_s16(luma), 298);
        let high = vmull_high_n_s16(luma, 298);
        // `+ 128 >> 8`, clamped to 0..=255: the rounding narrow saturates
        // below at 0, the second narrow above at 255.
        let channel = |low: int32x4_t, high: int32x4_t| {
            vqmovn_u16(vcombine_u16(
                vqrshrun_n_s32::<8>(low),
                vqrshrun_n_s32::<8>(high),
            ))
        };
        let red = channel(
            vmlal_n_s16(low, vget_low_s16(red_diff), 409),
            vmlal_high_n_s16(high, red_diff, 409),
        );
        let green = channel(
            vmlsl_n_s16(
                vmlsl_n_s16(low, vget_low_s16(blue_diff), 100),
                vget_low_s16(red_diff),
                208,
            ),
            vmlsl_high_n_s16(vmlsl_high_n_s16(high, blue_diff, 100), red_diff, 208),
        );
        let blue = channel(
            vmlal_n_s16(low, vget_low_s16(blue_diff), 516),
            vmlal_high_n_s16(high, blue_diff, 516),
        );
        (red, green, blue)
    }
}
