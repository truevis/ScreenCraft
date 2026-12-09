//! Voice polish DSP chain for 48 kHz dialogue (80 Hz Butterworth high-pass filter,
//! gentle 3-band voice EQ, and soft-knee compressor).

use std::f64::consts::{FRAC_1_SQRT_2, PI};

pub const SAMPLE_RATE: f64 = 48_000.0;
pub const HPF_HZ: f64 = 80.0;

const EQ_LOW_HZ: f64 = 250.0;
const EQ_LOW_Q: f64 = 1.1;
const EQ_LOW_DB: f64 = -2.5;

const EQ_MID_HZ: f64 = 3_200.0;
const EQ_MID_Q: f64 = 1.0;
const EQ_MID_DB: f64 = 2.5;

const EQ_AIR_HZ: f64 = 8_000.0;
const EQ_AIR_SLOPE: f64 = 0.8;
const EQ_AIR_DB: f64 = 1.5;

const COMP_THRESHOLD_DB: f64 = -18.0;
const COMP_RATIO: f64 = 3.0;
const COMP_KNEE_DB: f64 = 6.0;
const COMP_ATTACK_SEC: f64 = 0.010;
const COMP_RELEASE_SEC: f64 = 0.120;
const COMP_MAKEUP_DB: f64 = 2.5;

/// Direct Form II Transposed biquad filter in `f64`.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn identity() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }

    fn highpass_butterworth(freq_hz: f64) -> Self {
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b0 = ((1.0 + cos_w0) * 0.5) / a0;
        let b1 = -(1.0 + cos_w0) / a0;
        let b2 = b0;
        let a1 = (-2.0 * cos_w0) / a0;
        let a2 = (1.0 - alpha) / a0;
        Self { b0, b1, b2, a1, a2, z1: 0.0, z2: 0.0 }
    }

    fn peaking(freq_hz: f64, q: f64, gain_db: f64) -> Self {
        if gain_db.abs() < 1e-6 {
            return Self::identity();
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        let b0 = (1.0 + alpha * a) / a0;
        let b1 = (-2.0 * cos_w0) / a0;
        let b2 = (1.0 - alpha * a) / a0;
        let a1 = (-2.0 * cos_w0) / a0;
        let a2 = (1.0 - alpha / a) / a0;
        Self { b0, b1, b2, a1, a2, z1: 0.0, z2: 0.0 }
    }

    fn high_shelf(freq_hz: f64, slope: f64, gain_db: f64) -> Self {
        if gain_db.abs() < 1e-6 {
            return Self::identity();
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let rad = ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0).sqrt();
        let alpha = (sin_w0 * 0.5) * rad;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha) / a0;
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0) / a0;
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0) / a0;
        let a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
        Self { b0, b1, b2, a1, a2, z1: 0.0, z2: 0.0 }
    }

    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

#[inline]
fn soft_knee_gain_reduction_db(level_db: f64, threshold_db: f64, ratio: f64, knee_db: f64) -> f64 {
    let over = level_db - threshold_db;
    let half_knee = knee_db * 0.5;
    let out_db = if over < -half_knee {
        level_db
    } else if over <= half_knee {
        let d = over + half_knee;
        level_db + (1.0 / ratio - 1.0) * (d * d) / (2.0 * knee_db)
    } else {
        threshold_db + over / ratio
    };
    (out_db - level_db).min(0.0)
}

/// Real-time 48 kHz voice-polishing processor:
/// - 80 Hz 2nd-order Butterworth high-pass filter
/// - Gentle 3-band voice EQ (250 Hz cut, 3.2 kHz presence, 8 kHz air shelf) scaled by `strength`
/// - Soft-knee compressor (-18 dBFS, 3:1, 10 ms attack, 120 ms release, gentle makeup) wet/dry blended by `strength`
#[derive(Clone, Debug)]
pub struct VoicePolish {
    strength: f32,
    hpf_l: Biquad,
    hpf_r: Biquad,
    eq_low_l: Biquad,
    eq_low_r: Biquad,
    eq_mid_l: Biquad,
    eq_mid_r: Biquad,
    eq_air_l: Biquad,
    eq_air_r: Biquad,
    attack_coeff: f64,
    release_coeff: f64,
    comp_env: f64,
}

impl VoicePolish {
    pub fn new(strength: f32) -> Self {
        let s = strength.clamp(0.0, 1.0);
        let s64 = s as f64;
        Self {
            strength: s,
            hpf_l: Biquad::highpass_butterworth(HPF_HZ),
            hpf_r: Biquad::highpass_butterworth(HPF_HZ),
            eq_low_l: Biquad::peaking(EQ_LOW_HZ, EQ_LOW_Q, EQ_LOW_DB * s64),
            eq_low_r: Biquad::peaking(EQ_LOW_HZ, EQ_LOW_Q, EQ_LOW_DB * s64),
            eq_mid_l: Biquad::peaking(EQ_MID_HZ, EQ_MID_Q, EQ_MID_DB * s64),
            eq_mid_r: Biquad::peaking(EQ_MID_HZ, EQ_MID_Q, EQ_MID_DB * s64),
            eq_air_l: Biquad::high_shelf(EQ_AIR_HZ, EQ_AIR_SLOPE, EQ_AIR_DB * s64),
            eq_air_r: Biquad::high_shelf(EQ_AIR_HZ, EQ_AIR_SLOPE, EQ_AIR_DB * s64),
            attack_coeff: (-1.0 / (COMP_ATTACK_SEC * SAMPLE_RATE)).exp(),
            release_coeff: (-1.0 / (COMP_RELEASE_SEC * SAMPLE_RATE)).exp(),
            comp_env: 0.0,
        }
    }

    pub fn strength(&self) -> f32 {
        self.strength
    }

    pub fn reset(&mut self) {
        self.hpf_l.reset();
        self.hpf_r.reset();
        self.eq_low_l.reset();
        self.eq_low_r.reset();
        self.eq_mid_l.reset();
        self.eq_mid_r.reset();
        self.eq_air_l.reset();
        self.eq_air_r.reset();
        self.comp_env = 0.0;
    }

    #[inline]
    fn comp_gain_for_peak(&mut self, peak: f64) -> f64 {
        let coeff = if peak > self.comp_env {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.comp_env = coeff * self.comp_env + (1.0 - coeff) * peak;
        if self.comp_env <= 1e-9 {
            1.0
        } else {
            let env_db = 20.0 * self.comp_env.log10();
            let gr_db = soft_knee_gain_reduction_db(env_db, COMP_THRESHOLD_DB, COMP_RATIO, COMP_KNEE_DB);
            10.0_f64.powf((gr_db + COMP_MAKEUP_DB) / 20.0)
        }
    }

    #[inline]
    pub fn process_sample_mono(&mut self, sample: f32) -> f32 {
        let x = if sample.is_finite() { sample as f64 } else { 0.0 };
        if self.strength <= 1e-4 {
            return x as f32;
        }
        let hp = self.hpf_l.process(x);
        let eq = self.eq_air_l.process(self.eq_mid_l.process(self.eq_low_l.process(hp)));
        let comp_gain = self.comp_gain_for_peak(eq.abs());
        let s = self.strength as f64;
        let blend = (1.0 - s) + s * comp_gain;
        let out = (eq * blend) as f32;
        if out.is_finite() { out } else { 0.0 }
    }

    #[inline]
    pub fn process_frame_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let xl = if l.is_finite() { l as f64 } else { 0.0 };
        let xr = if r.is_finite() { r as f64 } else { 0.0 };
        if self.strength <= 1e-4 {
            return (xl as f32, xr as f32);
        }
        let hl = self.hpf_l.process(xl);
        let hr = self.hpf_r.process(xr);
        let eql = self.eq_air_l.process(self.eq_mid_l.process(self.eq_low_l.process(hl)));
        let eqr = self.eq_air_r.process(self.eq_mid_r.process(self.eq_low_r.process(hr)));
        let comp_gain = self.comp_gain_for_peak(eql.abs().max(eqr.abs()));
        let s = self.strength as f64;
        let blend = (1.0 - s) + s * comp_gain;
        let ol = (eql * blend) as f32;
        let or = (eqr * blend) as f32;
        (
            if ol.is_finite() { ol } else { 0.0 },
            if or.is_finite() { or } else { 0.0 },
        )
    }

    pub fn process_mono(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            *s = self.process_sample_mono(*s);
        }
    }

    pub fn process_stereo(&mut self, interleaved: &mut [f32]) {
        for frame in interleaved.chunks_exact_mut(2) {
            let (l, r) = self.process_frame_stereo(frame[0], frame[1]);
            frame[0] = l;
            frame[1] = r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn rms(buf: &[f32]) -> f32 {
        (buf.iter().map(|v| v * v).sum::<f32>() / buf.len().max(1) as f32).sqrt()
    }

    #[test]
    fn silence_stays_silent() {
        let mut vp = VoicePolish::new(1.0);
        let mut mono = vec![0.0f32; 48_000];
        vp.process_mono(&mut mono);
        assert!(mono.iter().all(|&s| s == 0.0));

        vp.reset();
        let mut stereo = vec![0.0f32; 48_000 * 2];
        vp.process_stereo(&mut stereo);
        assert!(stereo.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn sub_80hz_signal_is_attenuated() {
        let n = 48_000;
        let mut buf: Vec<f32> = (0..n)
            .map(|i| 0.1 * (TAU * 40.0 * i as f64 / SAMPLE_RATE).sin() as f32)
            .collect();
        let in_rms = rms(&buf[n / 2..]);
        let mut vp = VoicePolish::new(1.0);
        vp.process_mono(&mut buf);
        let out_rms = rms(&buf[n / 2..]);
        assert!(buf.iter().all(|s| s.is_finite()));
        let drop_db = 20.0 * (in_rms / out_rms.max(1e-9)).log10();
        assert!(drop_db >= 8.0, "expected >= 8 dB attenuation at 40 Hz, got {drop_db:.2} dB");
    }

    #[test]
    fn loud_peaks_are_compressed_cleanly_without_nan_or_inf() {
        let n = 48_000;
        let mut stereo = Vec::with_capacity(n * 2);
        for i in 0..n {
            let s = 0.95 * (TAU * 1_000.0 * i as f64 / SAMPLE_RATE).sin() as f32;
            stereo.push(s);
            stereo.push(s);
        }
        let in_peak = stereo.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        let mut vp = VoicePolish::new(0.85);
        vp.process_stereo(&mut stereo);
        assert!(stereo.iter().all(|s| s.is_finite()));
        let out_peak = stereo[n..].iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(
            out_peak < in_peak * 0.7,
            "expected loud 0.95 peak to be compressed cleanly, got {out_peak} vs {in_peak}"
        );

        // Also ensure NaN/Inf inputs sanitize cleanly without poisoning state.
        let mut dirty = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.25];
        vp.process_stereo(&mut dirty);
        assert!(dirty.iter().all(|s| s.is_finite()));
    }
}
