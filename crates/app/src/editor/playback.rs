//! Audio playback for the editor: the edited soundtrack, rendered ahead of time by a worker
//! thread into a small ring buffer that the output device drains.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use screencraft_engine::audio_mix::Soundtrack;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default)]
pub struct LiveLevels {
    pub peak_l: f32,
    pub peak_r: f32,
    pub momentary_lufs: f32,
    pub short_term_lufs: f32,
}

#[derive(Clone, Copy)]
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
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self { b0, b1, b2, a1, a2, z1: 0.0, z2: 0.0 }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// ITU-R BS.1770-4 K-weighting filter pair at 48 kHz for one channel.
#[derive(Clone, Copy)]
struct KWeightChannel {
    pre: Biquad,
    rlb: Biquad,
}

impl KWeightChannel {
    fn new() -> Self {
        Self {
            pre: Biquad::new(
                1.53512485958697,
                -2.69169618940638,
                1.19839281085285,
                -1.69065929318241,
                0.73248077421585,
            ),
            rlb: Biquad::new(1.0, -2.0, 1.0, -1.99004745483398, 0.99007225036621),
        }
    }

    #[inline]
    fn process(&mut self, sample: f32) -> f64 {
        let x = if sample.is_finite() { sample as f64 } else { 0.0 };
        let s1 = self.pre.process(x);
        self.rlb.process(s1)
    }
}

struct Shared {
    buf: Mutex<VecDeque<f32>>,
    generation: AtomicU64,
    /// Samples the device actually took from the buffer since `play` (silence from underruns is not counted).
    consumed: AtomicU64,
    gain_bits: AtomicU32,
    peak_l_bits: AtomicU32,
    peak_r_bits: AtomicU32,
    momentary_lufs_bits: AtomicU32,
    short_term_lufs_bits: AtomicU32,
}

pub struct AudioPlayback {
    _stream: cpal::Stream,
    shared: Arc<Shared>,
    rate: u32,
    channels: usize,
}

impl AudioPlayback {
    pub fn new() -> Option<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let conf = device.default_output_config().ok()?;
        let rate = conf.sample_rate();
        let channels = conf.channels() as usize;
        let shared = Arc::new(Shared {
            buf: Mutex::new(VecDeque::new()),
            generation: AtomicU64::new(0),
            consumed: AtomicU64::new(0),
            gain_bits: AtomicU32::new(1.0f32.to_bits()),
            peak_l_bits: AtomicU32::new(0.0f32.to_bits()),
            peak_r_bits: AtomicU32::new(0.0f32.to_bits()),
            momentary_lufs_bits: AtomicU32::new((-70.0f32).to_bits()),
            short_term_lufs_bits: AtomicU32::new((-70.0f32).to_bits()),
        });
        let sc = conf.config();
        let sh = shared.clone();
        let fill = move |out: &mut [f32]| {
            let mut b = sh.buf.lock().unwrap();
            let gain = f32::from_bits(sh.gain_bits.load(Ordering::Relaxed));
            let mut n = 0u64;
            let mut blk_l = 0.0f32;
            let mut blk_r = 0.0f32;
            let mut ch = 0usize;
            for s in out.iter_mut() {
                let v = match b.pop_front() {
                    Some(v) => {
                        n += 1;
                        v * gain
                    }
                    None => 0.0,
                };
                *s = v;
                let a = v.abs();
                if channels <= 1 {
                    blk_l = blk_l.max(a);
                    blk_r = blk_r.max(a);
                } else {
                    if ch == 0 {
                        blk_l = blk_l.max(a);
                    } else if ch == 1 {
                        blk_r = blk_r.max(a);
                    }
                    ch += 1;
                    if ch >= channels {
                        ch = 0;
                    }
                }
            }
            sh.consumed.fetch_add(n, Ordering::Relaxed);
            let prev_l = f32::from_bits(sh.peak_l_bits.load(Ordering::Relaxed));
            let prev_r = f32::from_bits(sh.peak_r_bits.load(Ordering::Relaxed));
            let next_l = (prev_l * 0.85).max(blk_l).clamp(0.0, 2.0);
            let next_r = (prev_r * 0.85).max(blk_r).clamp(0.0, 2.0);
            sh.peak_l_bits.store(next_l.to_bits(), Ordering::Relaxed);
            sh.peak_r_bits.store(next_r.to_bits(), Ordering::Relaxed);
        };
        let err = |e| eprintln!("[screencraft] audio output error: {e}");
        let stream = match conf.sample_format() {
            cpal::SampleFormat::F32 => {
                let fill = fill;
                device.build_output_stream(&sc, move |d: &mut [f32], _| fill(d), err, None)
            }
            cpal::SampleFormat::I16 => {
                let fill = fill;
                let mut tmp: Vec<f32> = Vec::new();
                device.build_output_stream(
                    &sc,
                    move |d: &mut [i16], _| {
                        tmp.resize(d.len(), 0.0);
                        fill(&mut tmp);
                        for (o, s) in d.iter_mut().zip(&tmp) {
                            *o = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                        }
                    },
                    err,
                    None,
                )
            }
            _ => return None,
        }
        .ok()?;
        stream.play().ok()?;
        Some(Self { _stream: stream, shared, rate, channels })
    }

    /// Start playing `soundtrack` from output time `start_ms`. Replaces whatever played before.
    pub fn play(&mut self, mut soundtrack: Soundtrack, start_ms: f64) {
        let gen = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.shared.buf.lock().unwrap().clear();
        self.shared.consumed.store(0, Ordering::Relaxed);
        self.shared.peak_l_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.shared.peak_r_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.shared.momentary_lufs_bits.store((-70.0f32).to_bits(), Ordering::Relaxed);
        self.shared.short_term_lufs_bits.store((-70.0f32).to_bits(), Ordering::Relaxed);
        let shared = self.shared.clone();
        let (rate, channels) = (self.rate, self.channels);
        std::thread::Builder::new()
            .name("screencraft-playback".into())
            .spawn(move || {
                let mut pos = (start_ms * 48.0).max(0.0) as u64;
                let chunk = 4800usize; // 100 ms
                let target = (rate as usize * channels) * 6 / 10; // ~600 ms buffered
                // Linear resampler state: fractional read position across chunks.
                let step = 48_000.0 / rate as f64;
                let mut frac = 0.0f64;
                let mut carry: Option<[f32; 2]> = None;
                let mut kw_l = KWeightChannel::new();
                let mut kw_r = KWeightChannel::new();
                let mut lufs_blocks: VecDeque<f64> = VecDeque::with_capacity(32);
                while shared.generation.load(Ordering::SeqCst) == gen {
                    if shared.buf.lock().unwrap().len() >= target {
                        std::thread::sleep(Duration::from_millis(15));
                        continue;
                    }
                    let pcm = soundtrack.render(pos, chunk);
                    pos += chunk as u64;
                    let mut sum_l = 0.0f64;
                    let mut sum_r = 0.0f64;
                    let frames = pcm.len() / 2;
                    for frame in pcm.chunks_exact(2) {
                        let kl = kw_l.process(frame[0]);
                        let kr = kw_r.process(frame[1]);
                        sum_l += kl * kl;
                        sum_r += kr * kr;
                    }
                    let mut out: Vec<f32> = Vec::with_capacity(chunk * channels * 2);
                    let n = pcm.len() / 2;
                    let at = |i: isize| -> [f32; 2] {
                        if i < 0 {
                            carry.unwrap_or([0.0, 0.0])
                        } else {
                            let i = (i as usize).min(n - 1);
                            [pcm[i * 2], pcm[i * 2 + 1]]
                        }
                    };
                    while frac < n as f64 - 1.0 {
                        let i = frac.floor() as isize;
                        let t = (frac - i as f64) as f32;
                        let (a, b) = (at(i), at(i + 1));
                        let l = a[0] * (1.0 - t) + b[0] * t;
                        let r = a[1] * (1.0 - t) + b[1] * t;
                        match channels {
                            1 => out.push((l + r) * 0.5),
                            2 => {
                                out.push(l);
                                out.push(r);
                            }
                            c => {
                                out.push(l);
                                out.push(r);
                                out.extend(std::iter::repeat(0.0).take(c - 2));
                            }
                        }
                        frac += step;
                    }
                    frac -= n as f64;
                    carry = Some([pcm[(n - 1) * 2], pcm[(n - 1) * 2 + 1]]);
                    if shared.generation.load(Ordering::SeqCst) != gen {
                        break;
                    }
                    if frames > 0 {
                        let z = (sum_l + sum_r) / frames as f64;
                        if lufs_blocks.len() == 30 {
                            lufs_blocks.pop_front();
                        }
                        lufs_blocks.push_back(z);
                        let m_n = lufs_blocks.len().min(4);
                        let m_z = lufs_blocks.iter().rev().take(m_n).sum::<f64>() / m_n as f64;
                        let m_lufs = if m_z > 0.0 {
                            (-0.691 + 10.0 * m_z.log10()).clamp(-70.0, 6.0) as f32
                        } else {
                            -70.0
                        };
                        let s_z = lufs_blocks.iter().sum::<f64>() / lufs_blocks.len() as f64;
                        let s_lufs = if s_z > 0.0 {
                            (-0.691 + 10.0 * s_z.log10()).clamp(-70.0, 6.0) as f32
                        } else {
                            -70.0
                        };
                        shared.momentary_lufs_bits.store(m_lufs.to_bits(), Ordering::Relaxed);
                        shared.short_term_lufs_bits.store(s_lufs.to_bits(), Ordering::Relaxed);
                    }
                    shared.buf.lock().unwrap().extend(out);
                }
            })
            .ok();
    }

    /// How much of the soundtrack the device has played since `play` (ms): the clock that picture
    /// and captions follow, so they can never drift from what is heard.
    pub fn position_ms(&self) -> f64 {
        self.shared.consumed.load(Ordering::Relaxed) as f64 / self.channels as f64 / self.rate as f64 * 1000.0
    }

    pub fn set_gain(&self, gain: f32) {
        self.shared.gain_bits.store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn levels(&self) -> LiveLevels {
        LiveLevels {
            peak_l: f32::from_bits(self.shared.peak_l_bits.load(Ordering::Relaxed)),
            peak_r: f32::from_bits(self.shared.peak_r_bits.load(Ordering::Relaxed)),
            momentary_lufs: f32::from_bits(self.shared.momentary_lufs_bits.load(Ordering::Relaxed)),
            short_term_lufs: f32::from_bits(self.shared.short_term_lufs_bits.load(Ordering::Relaxed)),
        }
    }

    pub fn stop(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.buf.lock().unwrap().clear();
        self.shared.momentary_lufs_bits.store((-70.0f32).to_bits(), Ordering::Relaxed);
        self.shared.short_term_lufs_bits.store((-70.0f32).to_bits(), Ordering::Relaxed);
    }
}
