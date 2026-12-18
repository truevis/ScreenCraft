//! The encoder interface and the factory that picks hardware or software.

use crate::types::*;
use crate::{Error, Result};

pub trait VideoEncoder: Send {
    /// "VideoToolbox", "MediaFoundation", "rav1e", "libvpx", "VideoToolbox" ...
    fn name(&self) -> &'static str;
    /// avcC / av1C / vpcC record. Only meaningful after the first packet came out.
    fn extradata(&self) -> Vec<u8>;
    /// Submit a frame. May return zero or more finished packets.
    fn encode(&mut self, frame: &I420, pts_us: i64) -> Result<Vec<Packet>>;
    /// Drain everything still buffered. The encoder is unusable afterwards.
    fn flush(&mut self) -> Result<Vec<Packet>>;
}

/// Open an encoder for `cfg`. `Hardware` fails when the platform has none for the codec.
pub fn create_video_encoder(cfg: &VideoConfig) -> Result<Box<dyn VideoEncoder>> {
    cfg.validate()?;
    let want_hw = matches!(cfg.hardware, HwPreference::Auto | HwPreference::Hardware);
    if cfg.hardware == HwPreference::Hardware && !has_hardware_encoder(cfg.codec) {
        return Err(Error::Config(format!("no hardware encoder for {} on this platform", cfg.codec.name())));
    }
    let _ = want_hw;
    match cfg.codec {
        // H.264 is always the operating system's encoder; there is no bundled software fallback.
        VideoCodec::H264 => {
            #[cfg(target_os = "macos")]
            return Ok(Box::new(crate::hw_videotoolbox::VtH264Encoder::new(cfg)?));
            #[cfg(target_os = "windows")]
            return Ok(Box::new(crate::mf::MfH264Encoder::new(cfg)?));
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            Err(Error::Config("H.264 needs the operating system's encoder (macOS or Windows)".into()))
        }
        VideoCodec::Hevc => {
            #[cfg(target_os = "windows")]
            return Ok(Box::new(crate::mf::MfHevcEncoder::new(cfg)?));
            #[cfg(not(target_os = "windows"))]
            Err(Error::Config("HEVC hardware encoding requires Windows Media Foundation".into()))
        }
        VideoCodec::Av1 => Ok(Box::new(crate::av1::Av1Encoder::new(cfg)?)),
        VideoCodec::Vp9 => {
            #[cfg(feature = "vp9")]
            {
                Ok(Box::new(crate::vp9::Vp9Encoder::new(cfg)?))
            }
            #[cfg(not(feature = "vp9"))]
            {
                Err(Error::Config("this build was made without VP9 (libvpx) support".into()))
            }
        }
    }
}

/// Codecs this build can encode (software or hardware).
pub fn available_video_codecs() -> Vec<VideoCodec> {
    let mut v = Vec::new();
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        v.push(VideoCodec::H264);
    }
    #[cfg(target_os = "windows")]
    if crate::mf::has_hevc_hardware_encoder() {
        v.push(VideoCodec::Hevc);
    }
    v.push(VideoCodec::Av1);
    if cfg!(feature = "vp9") {
        v.push(VideoCodec::Vp9);
    }
    v
}

/// Does `create_video_encoder` hand out a hardware encoder for this codec here?
pub fn has_hardware_encoder(codec: VideoCodec) -> bool {
    match codec {
        VideoCodec::H264 => cfg!(any(target_os = "macos", target_os = "windows")),
        VideoCodec::Hevc => {
            #[cfg(target_os = "windows")]
            {
                crate::mf::has_hevc_hardware_encoder()
            }
            #[cfg(not(target_os = "windows"))]
            {
                false
            }
        }
        VideoCodec::Av1 | VideoCodec::Vp9 => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_codec_metadata_and_availability() {
        assert_eq!(VideoCodec::Hevc.name(), "HEVC");
        assert!(Container::Mp4.supports(VideoCodec::Hevc));
        assert!(!Container::WebM.supports(VideoCodec::Hevc));
        let codecs = available_video_codecs();
        assert_eq!(codecs.contains(&VideoCodec::Hevc), has_hardware_encoder(VideoCodec::Hevc));
    }
}
