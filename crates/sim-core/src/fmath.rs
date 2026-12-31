//! Inlined copies of the `libm` functions the match engine spends its time in, bit for bit
//! the same as `libm` 0.2 (the tests compare them over millions of arguments). Saved
//! matches are replayed from their seed, so a kernel here may be faster but never
//! different: the same operations in the same order, without the call, the rare-case
//! branches or, for `hypot`, the software splitting that a fused multiply-add replaces.
//! Arguments outside the common range fall back to `libm`.

/// The maths the rest of the simulation uses. `f64::exp`, `ln`, `powf` and the like call the
/// machine's own library, whose last digit differs between macOS and Linux and may change
/// with an update. A manager's plan is drawn through them, and a plan a last digit away
/// plays another match, so a career would play on differently on another computer.
///
/// Careers made before 29 December 2026 were played with the machine's own maths. Nothing
/// saved in them depends on it, and they go on with this one. The feature `system-maths`
/// builds the old arithmetic, to hold the old models to what the old builds gave
/// (`compat.sh`); never ship a build with it.
pub(crate) trait Exact {
    fn exact_exp(self) -> f64;
    fn exact_exp2(self) -> f64;
    fn exact_ln(self) -> f64;
    fn exact_powf(self, power: f64) -> f64;
    fn exact_hypot(self, other: f64) -> f64;
}

#[cfg(not(feature = "system-maths"))]
impl Exact for f64 {
    fn exact_exp(self) -> f64 { libm::exp(self) }
    fn exact_exp2(self) -> f64 { libm::exp2(self) }
    fn exact_ln(self) -> f64 { libm::log(self) }
    fn exact_powf(self, power: f64) -> f64 { libm::pow(self, power) }
    fn exact_hypot(self, other: f64) -> f64 { libm::hypot(self, other) }
}

#[cfg(feature = "system-maths")]
impl Exact for f64 {
    fn exact_exp(self) -> f64 { self.exp() }
    fn exact_exp2(self) -> f64 { self.exp2() }
    fn exact_ln(self) -> f64 { self.ln() }
    fn exact_powf(self, power: f64) -> f64 { self.powf(power) }
    fn exact_hypot(self, other: f64) -> f64 { self.hypot(other) }
}

/// `2^k` for a normal exponent.
#[inline(always)]
fn pow2(k: i32) -> f64 {
    f64::from_bits(((0x3ff + i64::from(k)) as u64) << 52)
}

#[inline(always)]
pub(crate) fn exp(x: f64) -> f64 {
    const LN2HI: f64 = 6.931_471_803_691_238_164_90e-01;
    const LN2LO: f64 = 1.908_214_929_270_587_700_02e-10;
    const INVLN2: f64 = 1.442_695_040_888_963_387_00e+00;
    const P1: f64 = 1.666_666_666_666_660_190_37e-01;
    const P2: f64 = -2.777_777_777_701_559_338_42e-03;
    const P3: f64 = 6.613_756_321_437_934_361_17e-05;
    const P4: f64 = -1.653_390_220_546_525_153_90e-06;
    const P5: f64 = 4.138_136_797_057_238_460_39e-08;
    let high = (x.to_bits() >> 32) as u32 & 0x7fff_ffff;
    // Beyond |x| of about 700 or below 2^-28 (and for NaN) the special cases apply.
    if !(0x3e30_0001..0x4085_e000).contains(&high) {
        return libm::exp(x);
    }
    let k = if high >= 0x3ff0_a2b2 {
        (INVLN2 * x + if x < 0.0 { -0.5 } else { 0.5 }) as i32
    } else if high > 0x3fd6_2e42 {
        if x < 0.0 { -1 } else { 1 }
    } else {
        0
    };
    let kf = f64::from(k);
    let hi = x - kf * LN2HI;
    let lo = kf * LN2LO;
    let r = hi - lo;
    let rr = r * r;
    let c = r - rr * (P1 + rr * (P2 + rr * (P3 + rr * (P4 + rr * P5))));
    let y = 1.0 + (r * c / (2.0 - c) - lo + hi);
    y * pow2(k)
}

#[inline(always)]
pub(crate) fn log(x: f64) -> f64 {
    const LN2_HI: f64 = 6.931_471_803_691_238_164_90e-01;
    const LN2_LO: f64 = 1.908_214_929_270_587_700_02e-10;
    const LG1: f64 = 6.666_666_666_666_735_130e-01;
    const LG2: f64 = 3.999_999_999_940_941_908e-01;
    const LG3: f64 = 2.857_142_874_366_239_149e-01;
    const LG4: f64 = 2.222_219_843_214_978_396e-01;
    const LG5: f64 = 1.818_357_216_161_805_012e-01;
    const LG6: f64 = 1.531_383_769_920_937_332e-01;
    const LG7: f64 = 1.479_819_860_511_658_591e-01;
    let bits = x.to_bits();
    let high = (bits >> 32) as u32;
    if !(0x0010_0000..0x7ff0_0000).contains(&high) {
        return libm::log(x);
    }
    // `log(1)` needs no case of its own: every term below is then zero.
    let high = high + (0x3ff0_0000 - 0x3fe6_a09e);
    let k = (high >> 20) as i32 - 0x3ff;
    let high = (high & 0x000f_ffff) + 0x3fe6_a09e;
    let m = f64::from_bits((u64::from(high) << 32) | (bits & 0xffff_ffff));
    let f = m - 1.0;
    let hfsq = 0.5 * f * f;
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w * (LG2 + w * (LG4 + w * LG6));
    let t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
    let r = t2 + t1;
    let dk = f64::from(k);
    s * (hfsq + r) + dk * LN2_LO - hfsq + f + dk * LN2_HI
}

/// The square of `x` and its exact rounding error (Dekker). With no overflow or underflow
/// the error is a double, so a fused multiply-add gives the same bits as the splitting.
#[inline(always)]
fn square(x: f64) -> (f64, f64) {
    let hi = x * x;
    #[cfg(any(target_arch = "aarch64", target_feature = "fma"))]
    let lo = x.mul_add(x, -hi);
    #[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
    let lo = {
        const SPLIT: f64 = 134_217_728.0 + 1.0;
        let c = x * SPLIT;
        let xh = x - c + c;
        let xl = x - xh;
        xh * xh - hi + 2.0 * xh * xl + xl * xl
    };
    (hi, lo)
}

#[inline(always)]
pub(crate) fn hypot(x: f64, y: f64) -> f64 {
    let (x, y) = (x.abs(), y.abs());
    let (x, y) = if x < y { (y, x) } else { (x, y) };
    // Metres on a pitch: neither square can overflow, and where the smaller one underflows
    // it is far below the larger one's rounding.
    if !(x > 1e-100 && x < 1e100) {
        return libm::hypot(x, y);
    }
    let (hx, lx) = square(x);
    let (hy, ly) = square(y);
    (ly + lx + hy + hx).sqrt()
}

/// `atan2(y, x)` for a positive `x`.
#[cfg(any(test, not(target_arch = "aarch64")))]
#[inline(always)]
pub(crate) fn atan2(y: f64, x: f64) -> f64 {
    let q = (y / x).abs();
    if !(x > 1e-100 && x < 1e100 && q > 1e-8 && q < 1e15) {
        return libm::atan2(y, x);
    }
    let z = atan(q);
    if y < 0.0 { -z } else { z }
}

const ATAN_HI: [f64; 4] = [
    4.636_476_090_008_060_935_15e-01,
    7.853_981_633_974_482_789_99e-01,
    9.827_937_232_473_290_540_82e-01,
    1.570_796_326_794_896_558_00e+00,
];
const ATAN_LO: [f64; 4] = [
    2.269_877_745_296_168_709_24e-17,
    3.061_616_997_868_383_017_93e-17,
    1.390_331_103_123_099_845_16e-17,
    6.123_233_995_736_766_035_87e-17,
];
const ATAN: [f64; 11] = [
    3.333_333_333_333_293_180_27e-01,
    -1.999_999_999_987_648_324_76e-01,
    1.428_571_427_250_346_637_11e-01,
    -1.111_111_040_546_235_578_80e-01,
    9.090_887_133_436_506_561_96e-02,
    -7.691_876_205_044_829_994_95e-02,
    6.661_073_137_387_531_206_69e-02,
    -5.833_570_133_790_573_486_45e-02,
    4.976_877_994_615_932_360_17e-02,
    -3.653_157_274_421_691_552_70e-02,
    1.628_582_011_536_578_236_23e-02,
];

/// `atan(q)` for `q` from 2^-27 to 2^66.
#[cfg(any(test, not(target_arch = "aarch64")))]
#[inline(always)]
fn atan(q: f64) -> f64 {
    let high = (q.to_bits() >> 32) as u32;
    let (x, id) = if high < 0x3fdc_0000 {
        (q, usize::MAX)
    } else if high < 0x3fe6_0000 {
        ((2.0 * q - 1.0) / (2.0 + q), 0)
    } else if high < 0x3ff3_0000 {
        ((q - 1.0) / (q + 1.0), 1)
    } else if high < 0x4003_8000 {
        ((q - 1.5) / (1.0 + 1.5 * q), 2)
    } else {
        (-1.0 / q, 3)
    };
    let z = x * x;
    let w = z * z;
    const A: [f64; 11] = ATAN;
    let s1 = z * (A[0] + w * (A[2] + w * (A[4] + w * (A[6] + w * (A[8] + w * A[10])))));
    let s2 = w * (A[1] + w * (A[3] + w * (A[5] + w * (A[7] + w * A[9]))));
    if id == usize::MAX {
        x - x * (s1 + s2)
    } else {
        ATAN_HI[id] - (x * (s1 + s2) - ATAN_LO[id] - x)
    }
}

/// `[atan2(a, x), atan2(b, x)]` for a positive `x`.
#[inline(always)]
pub(crate) fn atan2_pair(y: [f64; 2], x: f64) -> [f64; 2] {
    pair::atan2(y, x)
}

#[inline(always)]
pub(crate) fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + exp(-x))
}

/// Natural-log odds, with the probability kept inside `1e-6..1 - 1e-6`.
#[inline(always)]
pub(crate) fn logit(p: f64) -> f64 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    log(p / (1.0 - p))
}

/// The kernels above two at a time, for the loops that need many. Each lane does exactly
/// what the scalar kernel does.
#[cfg(target_arch = "aarch64")]
mod pair {
    use std::arch::aarch64::*;

    #[inline(always)]
    fn all(x: uint64x2_t) -> bool {
        // SAFETY: NEON is part of every aarch64 target.
        unsafe { vgetq_lane_u64::<0>(x) & vgetq_lane_u64::<1>(x) == u64::MAX }
    }

    #[inline(always)]
    pub(super) fn exp(v: [f64; 2]) -> [f64; 2] {
        // SAFETY: as above; the loads and stores stay inside the two arrays.
        unsafe {
            let n = |c: f64| vdupq_n_f64(c);
            let x = vld1q_f64(v.as_ptr());
            let size = vabsq_f64(x);
            if !all(vcltq_f64(size, n(700.0))) {
                return v.map(libm::exp);
            }
            let sign = vdupq_n_u64(1 << 63);
            let half = vbslq_f64(sign, x, n(0.5));
            // Below ln 2 / 2 there is nothing to reduce.
            let reduce = vcgeq_f64(size, n(f64::from_bits(0x3fd6_2e43 << 32)));
            let k = vrndq_f64(vaddq_f64(vmulq_f64(n(1.442_695_040_888_963_387_00e+00), x), half));
            let k = vreinterpretq_f64_u64(vandq_u64(vreinterpretq_u64_f64(k), reduce));
            let hi = vsubq_f64(x, vmulq_f64(k, n(6.931_471_803_691_238_164_90e-01)));
            let lo = vmulq_f64(k, n(1.908_214_929_270_587_700_02e-10));
            let r = vsubq_f64(hi, lo);
            let rr = vmulq_f64(r, r);
            let mut p = n(4.138_136_797_057_238_460_39e-08);
            for c in [
                -1.653_390_220_546_525_153_90e-06,
                6.613_756_321_437_934_361_17e-05,
                -2.777_777_777_701_559_338_42e-03,
                1.666_666_666_666_660_190_37e-01,
            ] {
                p = vaddq_f64(n(c), vmulq_f64(rr, p));
            }
            let c = vsubq_f64(r, vmulq_f64(rr, p));
            let q = vdivq_f64(vmulq_f64(r, c), vsubq_f64(n(2.0), c));
            let y = vaddq_f64(n(1.0), vaddq_f64(vsubq_f64(q, lo), hi));
            let scale = vshlq_n_s64::<52>(vaddq_s64(vcvtq_s64_f64(k), vdupq_n_s64(0x3ff)));
            let y = vmulq_f64(y, vreinterpretq_f64_s64(scale));
            let tiny = vcltq_f64(size, n(f64::from_bits(0x3e30_0001 << 32)));
            let mut out = [0.0; 2];
            vst1q_f64(out.as_mut_ptr(), vbslq_f64(tiny, vaddq_f64(n(1.0), x), y));
            out
        }
    }

    #[inline(always)]
    pub(super) fn atan2(v: [f64; 2], x: f64) -> [f64; 2] {
        // SAFETY: as above.
        unsafe {
            let n = |c: f64| vdupq_n_f64(c);
            let y = vld1q_f64(v.as_ptr());
            let q = vabsq_f64(vdivq_f64(y, n(x)));
            let common = vandq_u64(vcgtq_f64(q, n(1e-8)), vcltq_f64(q, n(1e15)));
            if !(x > 1e-100 && x < 1e100 && all(common)) {
                return v.map(|y| libm::atan2(y, x));
            }
            // The scalar's four reductions are all `(a q - b) / (c + e q)`, and so is `q`
            // itself; its result is all `hi - (x s - lo - x)`, with `hi = lo = 0` for none.
            let mut row = [n(1.0), n(0.0), n(1.0), n(0.0), n(0.0), n(0.0)];
            let rows = [
                (f64::from_bits(0x3fdc_0000 << 32), [2.0, 1.0, 2.0, 1.0]),
                (f64::from_bits(0x3fe6_0000 << 32), [1.0, 1.0, 1.0, 1.0]),
                (f64::from_bits(0x3ff3_0000 << 32), [1.0, 1.5, 1.0, 1.5]),
                (f64::from_bits(0x4003_8000 << 32), [0.0, 1.0, 0.0, 1.0]),
            ];
            for (i, (from, [a, b, c, e])) in rows.into_iter().enumerate() {
                let past = vcgeq_f64(q, n(from));
                let next = [a, b, c, e, super::ATAN_HI[i], super::ATAN_LO[i]];
                for (value, next) in row.iter_mut().zip(next) {
                    *value = vbslq_f64(past, n(next), *value);
                }
            }
            let [a, b, c, e, high, low] = row;
            let t = vdivq_f64(vsubq_f64(vmulq_f64(a, q), b), vaddq_f64(c, vmulq_f64(e, q)));
            let z = vmulq_f64(t, t);
            let w = vmulq_f64(z, z);
            let k = super::ATAN;
            let mut s1 = n(k[10]);
            for c in [k[8], k[6], k[4], k[2], k[0]] {
                s1 = vaddq_f64(n(c), vmulq_f64(w, s1));
            }
            let mut s2 = n(k[9]);
            for c in [k[7], k[5], k[3], k[1]] {
                s2 = vaddq_f64(n(c), vmulq_f64(w, s2));
            }
            let s = vaddq_f64(vmulq_f64(z, s1), vmulq_f64(w, s2));
            let r = vsubq_f64(high, vsubq_f64(vsubq_f64(vmulq_f64(t, s), low), t));
            let r = vbslq_f64(vcltq_f64(y, n(0.0)), vnegq_f64(r), r);
            let mut out = [0.0; 2];
            vst1q_f64(out.as_mut_ptr(), r);
            out
        }
    }

    #[inline(always)]
    pub(super) fn log(v: [f64; 2]) -> [f64; 2] {
        // SAFETY: as above.
        unsafe {
            let n = |c: f64| vdupq_n_f64(c);
            let x = vld1q_f64(v.as_ptr());
            let normal = vandq_u64(vcgeq_f64(x, n(f64::MIN_POSITIVE)), vcltq_f64(x, n(f64::INFINITY)));
            if !all(normal) {
                return v.map(libm::log);
            }
            let bits = vreinterpretq_u64_f64(x);
            let low = vdupq_n_u64(0xffff_ffff);
            let high = vaddq_u64(vshrq_n_u64::<32>(bits), vdupq_n_u64(0x3ff0_0000 - 0x3fe6_a09e));
            let k = vsubq_s64(vreinterpretq_s64_u64(vshrq_n_u64::<20>(high)), vdupq_n_s64(0x3ff));
            let high = vaddq_u64(vandq_u64(high, vdupq_n_u64(0x000f_ffff)), vdupq_n_u64(0x3fe6_a09e));
            let m = vreinterpretq_f64_u64(vorrq_u64(vshlq_n_u64::<32>(high), vandq_u64(bits, low)));
            let f = vsubq_f64(m, n(1.0));
            let hfsq = vmulq_f64(vmulq_f64(n(0.5), f), f);
            let s = vdivq_f64(f, vaddq_f64(n(2.0), f));
            let z = vmulq_f64(s, s);
            let w = vmulq_f64(z, z);
            let t1 = vaddq_f64(n(2.222_219_843_214_978_396e-01), vmulq_f64(w, n(1.531_383_769_920_937_332e-01)));
            let t1 = vaddq_f64(n(3.999_999_999_940_941_908e-01), vmulq_f64(w, t1));
            let t1 = vmulq_f64(w, t1);
            let t2 = vaddq_f64(n(1.818_357_216_161_805_012e-01), vmulq_f64(w, n(1.479_819_860_511_658_591e-01)));
            let t2 = vaddq_f64(n(2.857_142_874_366_239_149e-01), vmulq_f64(w, t2));
            let t2 = vaddq_f64(n(6.666_666_666_666_735_130e-01), vmulq_f64(w, t2));
            let t2 = vmulq_f64(z, t2);
            let r = vaddq_f64(t2, t1);
            let dk = vcvtq_f64_s64(k);
            let y = vmulq_f64(s, vaddq_f64(hfsq, r));
            let y = vaddq_f64(y, vmulq_f64(dk, n(1.908_214_929_270_587_700_02e-10)));
            let y = vaddq_f64(vsubq_f64(y, hfsq), f);
            let y = vaddq_f64(y, vmulq_f64(dk, n(6.931_471_803_691_238_164_90e-01)));
            let mut out = [0.0; 2];
            vst1q_f64(out.as_mut_ptr(), y);
            out
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
mod pair {
    pub(super) fn atan2(y: [f64; 2], x: f64) -> [f64; 2] {
        y.map(|y| super::atan2(y, x))
    }

    pub(super) fn exp(v: [f64; 2]) -> [f64; 2] {
        v.map(super::exp)
    }

    pub(super) fn log(v: [f64; 2]) -> [f64; 2] {
        v.map(super::log)
    }
}

#[inline(always)]
fn in_pairs(values: &mut [f64], kernel: impl Fn([f64; 2]) -> [f64; 2]) {
    let mut chunks = values.chunks_exact_mut(2);
    for pair in &mut chunks {
        let [a, b] = kernel([pair[0], pair[1]]);
        (pair[0], pair[1]) = (a, b);
    }
    if let [last] = chunks.into_remainder() {
        *last = kernel([*last, 0.5])[0];
    }
}

/// `exp` of every value.
#[inline]
pub(crate) fn exp_all(values: &mut [f64]) {
    in_pairs(values, pair::exp);
}

/// `sigmoid` of two values.
#[inline(always)]
pub(crate) fn sigmoid_pair(v: [f64; 2]) -> [f64; 2] {
    pair::exp([-v[0], -v[1]]).map(|e| 1.0 / (1.0 + e))
}

/// `sigmoid` of every value.
#[inline]
pub(crate) fn sigmoid_all(values: &mut [f64]) {
    in_pairs(values, sigmoid_pair);
}

/// `logit` of every value.
#[inline]
pub(crate) fn logit_all(values: &mut [f64]) {
    in_pairs(values, |v| {
        pair::log(v.map(|p| {
            let p = p.clamp(1e-6, 1.0 - 1e-6);
            p / (1.0 - p)
        }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::WorldRng;

    /// No code of the game calls the machine's maths, which is not the same everywhere:
    /// `Exact` above, `libm` or this module do it. `sqrt`, `powi` and the rounding are exact
    /// on every machine. Tests may.
    #[test]
    fn nothing_calls_the_machines_own_maths() {
        const REFUSED: [&str; 24] = [
            "exp", "exp2", "exp_m1", "ln", "ln_1p", "log2", "log10", "powf", "hypot", "cbrt", "sin", "cos",
            "tan", "sin_cos", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh",
        ];
        fn files(dir: &std::path::Path, into: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    files(&path, into);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    into.push(path);
                }
            }
        }
        let mut sources = Vec::new();
        for of in ["src", "../sim-store/src"] {
            files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(of), &mut sources);
        }
        assert!(sources.len() > 100, "{} files", sources.len());
        // Modules only tests have: `#[cfg(test)] mod name;` anywhere, by their file's name.
        let read = |path: &std::path::PathBuf| std::fs::read_to_string(path).unwrap();
        let tests: std::collections::BTreeSet<String> = sources.iter().flat_map(|path| {
            read(path).split("#[cfg(test)]").skip(1).filter_map(|after| {
                let (_, name) = after.lines().find(|line| !line.trim().is_empty())?.split_once("mod ")?;
                Some(format!("{}.rs", name.strip_suffix(';')?))
            }).collect::<Vec<_>>()
        }).collect();
        let mut found = Vec::new();
        for path in &sources {
            let name = path.file_name().unwrap().to_str().unwrap();
            if tests.contains(name) || name == "fmath.rs" {
                continue;
            }
            let text = read(path);
            let game = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
            for (n, line) in game.lines().enumerate() {
                let code = line.split("//").next().unwrap();
                if REFUSED.iter().any(|f| code.contains(&format!(".{f}(")) || code.contains(&format!("f64::{f}"))) {
                    found.push(format!("{}:{}: {}", path.display(), n + 1, code.trim()));
                }
            }
        }
        assert!(found.is_empty(), "use fmath::Exact:\n{}", found.join("\n"));
    }

    fn same(name: &str, x: f64, y: f64, ours: f64, theirs: f64) {
        assert!(
            ours.to_bits() == theirs.to_bits() || ours.is_nan() && theirs.is_nan(),
            "{name}({x:e}, {y:e}): {ours:e} is not {theirs:e}"
        );
    }

    fn check(x: f64, y: f64) {
        same("exp", x, 0.0, exp(x), libm::exp(x));
        same("log", x, 0.0, log(x), libm::log(x));
        same("hypot", x, y, hypot(x, y), libm::hypot(x, y));
        same("atan2", y, x, atan2(y, x), libm::atan2(y, x));
        // Both lanes, with different reductions, over positive and other denominators.
        for (ys, x) in [([y, -x], x.abs()), ([x, y], y.abs()), ([y, x], x)] {
            for (ours, y) in atan2_pair(ys, x).into_iter().zip(ys) {
                same("atan2_pair", y, x, ours, libm::atan2(y, x));
            }
        }
        // Both lanes, and the odd one out.
        for (name, all, one) in [
            ("exp_all", exp_all as fn(&mut [f64]), libm::exp as fn(f64) -> f64),
            ("sigmoid_all", sigmoid_all, |x| 1.0 / (1.0 + libm::exp(-x))),
            ("logit_all", logit_all, |p| {
                let p = p.clamp(1e-6, 1.0 - 1e-6);
                libm::log(p / (1.0 - p))
            }),
        ] {
            let mut values = [x, y, y];
            all(&mut values);
            for (ours, arg) in values.into_iter().zip([x, y, y]) {
                same(name, arg, 0.0, ours, one(arg));
            }
        }
    }

    #[test]
    fn kernels_match_libm_bit_for_bit() {
        let stream = WorldRng::new(3).stream(1, 2, 3, 4);
        let n = if cfg!(debug_assertions) { 400_000 } else { 5_000_000 };
        for i in 0..n {
            let (a, b) = (stream.unit(2 * i), stream.unit(2 * i + 1));
            // Pitch distances and logits, then probabilities, then nearly equal and tiny ones.
            check((a - 0.5) * 210.0, (b - 0.5) * 136.0);
            check((a - 0.5) * 6.0, b * 1e-3);
            check(a, b);
            check(105.0 * a, 105.0 * a + (b - 0.5) * 1e-9);
            // Any bit pattern at all.
            check(f64::from_bits(stream.draw(2 * i)), f64::from_bits(stream.draw(2 * i + 1)));
        }
    }

    #[test]
    fn kernels_match_libm_at_the_edges() {
        let mut values = vec![0.0, -0.0, 1.0, -1.0, 0.5, 2.0, 1e-300, 1e300, 5e-324, f64::MIN_POSITIVE];
        values.extend([f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 1e-100, 1e100, 700.0, -700.0, 709.8, -745.2]);
        // Each branch threshold on the high word, with the neighbours either side.
        for high in [
            0x3e30_0000_u64, 0x3fd6_2e42, 0x3ff0_a2b2, 0x4086_232b, 0x4085_e000, 0x3fdc_0000, 0x3fe6_0000,
            0x3ff3_0000, 0x4003_8000, 0x3e40_0000, 0x4410_0000, 0x3fe6_a09e, 0x3ff6_a09e,
        ] {
            for bits in [(high << 32) - 1, high << 32, (high << 32) + 1, ((high + 1) << 32) - 1, (high + 1) << 32] {
                values.extend([f64::from_bits(bits), -f64::from_bits(bits)]);
            }
        }
        for &x in &values {
            for &y in &values {
                check(x, y);
            }
        }
    }
}
