use core::arch::arm::*;

pub(super) fn decode(
    coefficients: &[i16; 64],
    quant: &[f32; 64],
    channel: usize,
    output: &mut [[i16; 3]; 64],
) {
    // The Vita target has NEON. Each column load covers four entries of
    // an eight-entry row, and each store writes four entries to a local array.
    unsafe {
        let left = columns(coefficients, quant, 0);
        let right = columns(coefficients, quant, 4);
        for first_row in [0, 4] {
            let [l0, l1, l2, l3] = transpose([
                left[first_row],
                left[first_row + 1],
                left[first_row + 2],
                left[first_row + 3],
            ]);
            let [r0, r1, r2, r3] = transpose([
                right[first_row],
                right[first_row + 1],
                right[first_row + 2],
                right[first_row + 3],
            ]);
            let columns = transform::<true>([l0, l1, l2, l3, r0, r1, r2, r3]);
            for (column, values) in columns.into_iter().enumerate() {
                let samples = vaddq_s32(vdupq_n_s32(0x80), vshrq_n_s32::<3>(vcvtq_s32_f32(values)));
                // The decoder maps values at or above 0x180 back to zero.
                let in_range = vreinterpretq_s32_u32(vcltq_s32(samples, vdupq_n_s32(0x180)));
                let clipped = vmaxq_s32(vdupq_n_s32(0), vminq_s32(samples, vdupq_n_s32(0xff)));
                let mut lanes = [0; 4];
                vst1_s16(lanes.as_mut_ptr(), vmovn_s32(vandq_s32(clipped, in_range)));
                for (row, value) in lanes.into_iter().enumerate() {
                    output[(first_row + row) * 8 + column][channel] = value;
                }
            }
        }
    }
}

#[inline(always)]
unsafe fn columns(coefficients: &[i16; 64], quant: &[f32; 64], column: usize) -> [float32x4_t; 8] {
    unsafe {
        let rows: [int16x4_t; 8] =
            core::array::from_fn(|row| vld1_s16(coefficients.as_ptr().add(row * 8 + column)));
        let dequantize = |row: usize| {
            let weight = vld1q_f32(quant.as_ptr().add(row * 8 + column));
            vmulq_f32(vcvtq_f32_s32(vmovl_s16(rows[row])), weight)
        };
        let dc = dequantize(0);
        let [_, a, b, c, d, e, f, g] = rows;
        let ac = vorr_s16(
            vorr_s16(vorr_s16(a, b), vorr_s16(c, d)),
            vorr_s16(vorr_s16(e, f), g),
        );
        if vget_lane_s64::<0>(vreinterpret_s64_s16(ac)) == 0 {
            return [dc; 8];
        }
        transform::<false>([
            dc,
            dequantize(1),
            dequantize(2),
            dequantize(3),
            dequantize(4),
            dequantize(5),
            dequantize(6),
            dequantize(7),
        ])
    }
}

#[inline(always)]
unsafe fn transpose([a, b, c, d]: [float32x4_t; 4]) -> [float32x4_t; 4] {
    unsafe {
        let float32x4x2_t(ab_even, ab_odd) = vtrnq_f32(a, b);
        let float32x4x2_t(cd_even, cd_odd) = vtrnq_f32(c, d);
        [
            vcombine_f32(vget_low_f32(ab_even), vget_low_f32(cd_even)),
            vcombine_f32(vget_low_f32(ab_odd), vget_low_f32(cd_odd)),
            vcombine_f32(vget_high_f32(ab_even), vget_high_f32(cd_even)),
            vcombine_f32(vget_high_f32(ab_odd), vget_high_f32(cd_odd)),
        ]
    }
}

#[inline(always)]
unsafe fn transform<const HORIZONTAL: bool>(
    [v1, v2, v3, v4, v5, v6, v7, v8]: [float32x4_t; 8],
) -> [float32x4_t; 8] {
    unsafe {
        let v10 = vaddq_f32(v1, v5);
        let v11 = vsubq_f32(v1, v5);
        let v12 = vaddq_f32(v3, v7);
        let v13 = vsubq_f32(vmulq_n_f32(vsubq_f32(v3, v7), 1.414213562), v12);
        let v1 = vaddq_f32(v10, v12);
        let v7 = vsubq_f32(v10, v12);
        let v3 = vaddq_f32(v11, v13);
        let v5 = vsubq_f32(v11, v13);
        let v14 = vaddq_f32(v2, v8);
        let v15 = vsubq_f32(v2, v8);
        let v16 = vaddq_f32(v6, v4);
        let v17 = vsubq_f32(v6, v4);
        let v8 = vaddq_f32(v14, v16);
        let v11 = vmulq_n_f32(vsubq_f32(v14, v16), 1.414213562);
        let v9 = vmulq_n_f32(vaddq_f32(v17, v15), 1.847759065);
        // Keep the scalar pass's operation order, including the reversed signs.
        let (v10, v13) = if HORIZONTAL {
            (
                vsubq_f32(v9, vmulq_n_f32(v15, 1.082392200)),
                vsubq_f32(v9, vmulq_n_f32(v17, 2.613125930)),
            )
        } else {
            (
                vsubq_f32(vmulq_n_f32(v15, 1.082392200), v9),
                vaddq_f32(vmulq_n_f32(v17, -2.613125930), v9),
            )
        };
        let v6 = vsubq_f32(v13, v8);
        let v4 = vsubq_f32(v11, v6);
        let (middle_left, middle_right) = if HORIZONTAL {
            let v2 = vsubq_f32(v10, v4);
            (vaddq_f32(v7, v2), vsubq_f32(v7, v2))
        } else {
            let v2 = vaddq_f32(v10, v4);
            (vsubq_f32(v7, v2), vaddq_f32(v7, v2))
        };
        [
            vaddq_f32(v1, v8),
            vaddq_f32(v3, v6),
            vaddq_f32(v5, v4),
            middle_left,
            middle_right,
            vsubq_f32(v5, v4),
            vsubq_f32(v3, v6),
            vsubq_f32(v1, v8),
        ]
    }
}
