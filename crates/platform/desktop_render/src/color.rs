const LUT_BASE: u32 = 0x3900_0000;
const LUT_SHIFT: u32 = 14;
const LUT_LEN: usize = ((0x3F80_0000 - LUT_BASE) >> LUT_SHIFT) as usize;

pub(crate) const fn pow_u32(mut b: f64, mut e: u32) -> f64 {
    let mut out = 1.0;
    while e > 0 {
        if e & 1 != 0 {
            out *= b;
        }
        b *= b;
        e >>= 1;
    }
    out
}

pub(crate) const fn nth_root(x: f64, n: u32) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let (nf, nm1, mut y, mut i) = (n as f64, (n - 1) as f64, 1.0, 0);
    while i < 64 {
        y = (nm1 * y + x / pow_u32(y, n - 1)) / nf;
        i += 1;
    }
    y
}

const SRGB_TO_LINEAR_LUT: [f32; 256] = {
    let (mut t, mut i) = ([0.0f32; 256], 0usize);
    while i < 256 {
        let x = i as f64 / 255.0;
        t[i] = (if x <= 0.04045 {
            x / 12.92
        } else {
            pow_u32(nth_root((x + 0.055) / 1.055, 5), 12)
        }) as f32;
        i += 1;
    }
    t
};

const LINEAR_TO_SRGB_LUT: [u8; LUT_LEN] = {
    let (mut t, mut i) = ([0u8; LUT_LEN], 0usize);
    while i < LUT_LEN {
        let x =
            f32::from_bits(LUT_BASE + ((i as u32) << LUT_SHIFT) + (1 << (LUT_SHIFT - 1))) as f64;
        let s = if x <= 0.0031308 {
            x * 12.92
        } else {
            1.055 * pow_u32(nth_root(x, 12), 5) - 0.055
        };
        let v = s * 255.0 + 0.5;
        t[i] = if v <= 0.0 {
            0
        } else if v >= 255.0 {
            255
        } else {
            v as u8
        };
        i += 1;
    }
    t
};

#[inline(always)]
pub const fn srgb_u8_to_linear(v: u8) -> f32 {
    SRGB_TO_LINEAR_LUT[v as usize]
}

#[inline(always)]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let b = v.to_bits();
    if b > LUT_BASE && b < 0x3F80_0000 {
        LINEAR_TO_SRGB_LUT[((b - LUT_BASE) >> LUT_SHIFT) as usize]
    } else if b.wrapping_sub(0x3F80_0000) <= 0x4000_0000 {
        255
    } else {
        0
    }
}

pub fn premultiply_linear_srgba8(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3];
        if a == 0 {
            p[..3].fill(0);
        } else if a < 255 {
            let af = a as f32 / 255.0;
            p[0] = linear_to_srgb_u8(srgb_u8_to_linear(p[0]) * af);
            p[1] = linear_to_srgb_u8(srgb_u8_to_linear(p[1]) * af);
            p[2] = linear_to_srgb_u8(srgb_u8_to_linear(p[2]) * af);
        }
    }
}

#[inline]
pub const fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;
    let out_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let shift = mant.leading_zeros() - 21;
            let norm_mant = (mant << shift) & 0x03FF;
            let norm_exp = (127 - 14) - shift;
            sign | (norm_exp << 23) | (norm_mant << 13)
        }
    } else if exp == 31 {
        if mant == 0 {
            sign | 0x7F80_0000
        } else {
            sign | 0x7FC0_0000 | (mant << 13)
        }
    } else {
        sign | ((exp + 112) << 23) | (mant << 13)
    };
    f32::from_bits(out_bits)
}

#[inline(always)]
pub fn decode_premul_f16_rgba_pixel(src: [u8; 8]) -> [u8; 4] {
    let a_bits = u16::from_le_bytes([src[6], src[7]]);
    if a_bits == 0 {
        return [0, 0, 0, 0];
    }
    if a_bits == 0x3C00 {
        let rf = f16_to_f32(u16::from_le_bytes([src[0], src[1]]));
        let gf = f16_to_f32(u16::from_le_bytes([src[2], src[3]]));
        let bf = f16_to_f32(u16::from_le_bytes([src[4], src[5]]));
        return [
            linear_to_srgb_u8(rf),
            linear_to_srgb_u8(gf),
            linear_to_srgb_u8(bf),
            255,
        ];
    }
    let af_raw = f16_to_f32(a_bits);
    if !(af_raw.is_finite() && af_raw > 0.0) {
        return [0, 0, 0, 0];
    }
    let af = af_raw.clamp(0.0, 1.0);
    let a_u8 = (af * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    if a_u8 == 0 {
        return [0, 0, 0, 0];
    }
    let inv = 1.0 / af;
    let rf = f16_to_f32(u16::from_le_bytes([src[0], src[1]]));
    let gf = f16_to_f32(u16::from_le_bytes([src[2], src[3]]));
    let bf = f16_to_f32(u16::from_le_bytes([src[4], src[5]]));
    [
        linear_to_srgb_u8(rf * inv),
        linear_to_srgb_u8(gf * inv),
        linear_to_srgb_u8(bf * inv),
        a_u8,
    ]
}

#[inline]
pub fn decode_premul_f16_rgba_row(src_row: &[u8], dst_row: &mut [u8]) {
    let mut last_raw = 0u64;
    let mut last_out = [0u8; 4];
    for (src_px, dst_px) in src_row
        .as_chunks::<8>()
        .0
        .iter()
        .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
    {
        let raw = u64::from_ne_bytes(*src_px);
        if raw != last_raw {
            last_raw = raw;
            last_out = decode_premul_f16_rgba_pixel(*src_px);
        }
        *dst_px = last_out;
    }
}
