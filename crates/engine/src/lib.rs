//! ScreenCraft engine: everything between the platform APIs and the editor UI that is not
//! pixels-on-screen. A `Recording` drives capture, audio, input logging and encoding into a
//! `.screencraft` package; `Package` reads and writes that folder; `MediaSource` decodes it
//! back for the editor and the exporter.

pub mod audio_mix;
pub mod camera_rec;
pub mod append;
pub mod compress;
pub mod export;
pub mod gif;
pub mod guide;
pub mod jumpcuts;
pub mod package;
pub mod recorder;
pub mod sfx;
pub mod source;
#[cfg(feature = "whisper")]
pub mod whisper;

pub use gif::{export_gif, GifReport};
pub use guide::{resolve_guide_dir, GuideAiOptions, GuideMsg, GuideOptions, GuideWriter};
pub use export::{
    audio_mix_fingerprint, build_soundtrack, build_soundtrack_preview, cached_loudness, decode_music,
    export_project, measure_project_loudness, mic_speech, render_frame_at, ExportOptions, ExportReport,
    LoudnessReport,
};
pub use package::Package;
pub use recorder::{CameraSpec, Finished, LiveStats, RecordOptions, Recording};
pub use source::{AudioSource, FrameTable, Frames, MultiSource, SegmentedAudioSource, VideoSource};
