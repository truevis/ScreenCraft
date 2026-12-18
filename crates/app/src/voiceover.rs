//! Live microphone voiceover capture for timeline narration.

use screencraft_audio::capture::{AudioBlock, AudioCapture, CaptureConfig};
use screencraft_audio::clock::Clock;
use screencraft_audio::mix::peak;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

struct CapturedAudio {
    sample_rate: u32,
    channels: u16,
    samples: Vec<f32>,
}

/// Captures microphone audio on a background thread and writes a PCM16 WAV file on stop.
pub struct VoiceoverRecorder {
    capture: AudioCapture,
    thread: JoinHandle<CapturedAudio>,
    peak_bits: Arc<AtomicU32>,
}

impl VoiceoverRecorder {
    /// Start capturing from the default microphone.
    pub fn start() -> Result<Self, String> {
        let clock = Clock::start();
        let (tx, rx) = mpsc::channel::<AudioBlock>();
        let cfg = CaptureConfig {
            microphone: None,
            use_microphone: true,
            system: None,
            use_system: false,
        };
        let capture = AudioCapture::start(&cfg, &clock, tx)?;
        let fallback_fmt = capture.microphone_format;
        let peak_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let peak_clone = Arc::clone(&peak_bits);

        let thread = match std::thread::Builder::new()
            .name("screencraft-voiceover".into())
            .spawn(move || {
                let mut sample_rate = 0u32;
                let mut channels = 0u16;
                let mut samples = Vec::new();
                while let Ok(block) = rx.recv() {
                    if sample_rate == 0 && block.sample_rate > 0 && block.channels > 0 {
                        sample_rate = block.sample_rate;
                        channels = block.channels;
                    }
                    let p = peak(&block.data);
                    peak_clone.store(p.to_bits(), Ordering::Relaxed);
                    samples.extend_from_slice(&block.data);
                }
                if sample_rate == 0 || channels == 0 {
                    if let Some((sr, ch)) = fallback_fmt {
                        sample_rate = sr;
                        channels = ch;
                    }
                }
                CapturedAudio { sample_rate, channels, samples }
            }) {
            Ok(t) => t,
            Err(e) => {
                capture.stop();
                return Err(format!("Could not start voiceover thread: {e}"));
            }
        };

        Ok(Self { capture, thread, peak_bits })
    }

    /// Most recent microphone block peak in `0.0..=1.0`.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed))
    }

    /// Stop capture, write `voiceover-<unix_ms>.wav` into `package_dir`, and return `(file_name, duration_ms)`.
    pub fn stop(self, package_dir: &Path) -> Result<(String, f64), String> {
        self.capture.stop();
        let captured = self
            .thread
            .join()
            .map_err(|_| "Voiceover recording thread panicked.".to_string())?;

        if captured.samples.is_empty() || captured.sample_rate == 0 || captured.channels == 0 {
            return Err("No microphone audio was captured.".into());
        }

        let duration_ms = duration_ms(captured.sample_rate, captured.channels, captured.samples.len());
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let file_name = format!("voiceover-{unix_ms}.wav");
        let path = package_dir.join(&file_name);
        write_pcm16_wav(&path, captured.sample_rate, captured.channels, &captured.samples)?;
        Ok((file_name, duration_ms))
    }
}

/// Duration in milliseconds for interleaved `f32` PCM samples.
pub fn duration_ms(sample_rate: u32, channels: u16, sample_count: usize) -> f64 {
    if sample_rate == 0 || channels == 0 {
        return 0.0;
    }
    sample_count as f64 / channels as f64 / sample_rate as f64 * 1000.0
}

/// Write interleaved `f32` PCM samples as a standard 44-byte header 16-bit PCM RIFF/WAVE file.
pub fn write_pcm16_wav(path: &Path, sample_rate: u32, channels: u16, samples: &[f32]) -> Result<(), String> {
    if sample_rate == 0 || channels == 0 {
        return Err("Invalid WAV audio format (zero sample rate or channels).".into());
    }
    let byte_len = samples
        .len()
        .checked_mul(2)
        .ok_or_else(|| "Voiceover audio exceeds WAV size limit.".to_string())?;
    let data_bytes = u32::try_from(byte_len)
        .map_err(|_| "Voiceover audio exceeds 4 GiB WAV limit.".to_string())?;
    let riff_size = 36u32
        .checked_add(data_bytes)
        .ok_or_else(|| "Voiceover audio exceeds 4 GiB WAV limit.".to_string())?;
    let block_align = channels
        .checked_mul(2)
        .ok_or_else(|| "Invalid WAV channel count.".to_string())?;
    let byte_rate = sample_rate
        .checked_mul(block_align as u32)
        .ok_or_else(|| "Invalid WAV sample rate.".to_string())?;

    let file = File::create(path).map_err(|e| format!("Could not create voiceover file: {e}"))?;
    let mut w = BufWriter::new(file);

    w.write_all(b"RIFF").map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&riff_size.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(b"WAVE").map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(b"fmt ").map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&16u32.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&1u16.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&channels.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&sample_rate.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&byte_rate.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&block_align.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&16u16.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(b"data").map_err(|e| format!("Failed to write WAV header: {e}"))?;
    w.write_all(&data_bytes.to_le_bytes()).map_err(|e| format!("Failed to write WAV header: {e}"))?;

    for &s in samples {
        let pcm = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        w.write_all(&pcm.to_le_bytes()).map_err(|e| format!("Failed to write WAV samples: {e}"))?;
    }
    w.flush().map_err(|e| format!("Failed to flush WAV file: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_pcm16_wav_header_and_duration() {
        let sample_rate = 48_000u32;
        let channels = 2u16;
        // 0.5 seconds of stereo audio = 24,000 frames = 48,000 samples.
        let mut samples = vec![0.0f32; 48_000];
        samples[0] = 1.5;
        samples[1] = -1.5;
        samples[2] = 0.5;

        let path = std::env::temp_dir().join(format!(
            "screencraft-vo-test-{}-{}.wav",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
        ));
        write_pcm16_wav(&path, sample_rate, channels, &samples).expect("write_pcm16_wav");
        let bytes = std::fs::read(&path).expect("read written wav");
        let _ = std::fs::remove_file(&path);

        let expected_data_bytes = (samples.len() * 2) as u32;
        assert_eq!(bytes.len(), 44 + expected_data_bytes as usize);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + expected_data_bytes);
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), channels);
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), sample_rate);
        assert_eq!(u32::from_le_bytes(bytes[28..32].try_into().unwrap()), sample_rate * channels as u32 * 2);
        assert_eq!(u16::from_le_bytes(bytes[32..34].try_into().unwrap()), channels * 2);
        assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), 16);
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), expected_data_bytes);

        assert_eq!(i16::from_le_bytes(bytes[44..46].try_into().unwrap()), 32767);
        assert_eq!(i16::from_le_bytes(bytes[46..48].try_into().unwrap()), -32767);
        assert_eq!(i16::from_le_bytes(bytes[48..50].try_into().unwrap()), 16384);

        let dur = duration_ms(sample_rate, channels, samples.len());
        assert!((dur - 500.0).abs() < 1e-6);
    }
}
