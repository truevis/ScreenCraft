//! Small persistent preferences (recording folder, last-used capture options).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AutoZoomLevel {
    Off,
    Mild,
    #[default]
    Normal,
}

pub const DEFAULT_AI_BASE_URL: &str = "https://openrouter.ai/api/v1";
pub const DEFAULT_AI_MODEL: &str = "google/gemini-helium";
pub const DEFAULT_AI_MODELS: &[&str] = &[
    "google/gemini-helium",
    "google/gemini-3.5-flash-lite",
    "google/gemini-3.1-flash-lite",
    "openai/gpt-4o-mini",
];

pub fn default_ai_models() -> Vec<String> {
    DEFAULT_AI_MODELS.iter().map(|s| s.to_string()).collect()
}

pub fn default_guide_custom_dir() -> PathBuf {
    dirs::document_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ScreenCraft Guides")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum GuideDirMode {
    #[default]
    InsidePackage,
    Custom,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GuidePrefs {
    pub enabled: bool,
    pub output_dir_mode: GuideDirMode,
    pub custom_dir: Option<PathBuf>,
    pub annotate_clicks: bool,
    pub zoom_crop: bool,
    pub ai_enabled: bool,
    pub ai_base_url: String,
    pub ai_model: String,
    pub ai_models: Vec<String>,
    pub ai_vision: bool,
    pub language: String,
}

impl Default for GuidePrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            output_dir_mode: GuideDirMode::InsidePackage,
            custom_dir: None,
            annotate_clicks: true,
            zoom_crop: false,
            ai_enabled: false,
            ai_base_url: DEFAULT_AI_BASE_URL.into(),
            ai_model: DEFAULT_AI_MODEL.into(),
            ai_models: default_ai_models(),
            ai_vision: false,
            language: "English".into(),
        }
    }
}

impl GuidePrefs {
    /// Add a model ID to the saved list (deduplicating) and select it.
    pub fn add_model(&mut self, raw: &str) -> bool {
        let model = raw.trim();
        if model.is_empty() {
            return false;
        }
        if !self.ai_models.iter().any(|m| m == model) {
            self.ai_models.push(model.to_string());
        }
        self.ai_model = model.to_string();
        true
    }

    /// Delete a model ID from the saved list, falling back to the next remaining model
    /// or re-seeding defaults if the list becomes empty.
    pub fn remove_model(&mut self, model: &str) {
        self.ai_models.retain(|m| m != model);
        if self.ai_models.is_empty() {
            self.ai_models = default_ai_models();
            self.ai_model = DEFAULT_AI_MODEL.into();
        } else if !self.ai_models.iter().any(|m| m == &self.ai_model) {
            self.ai_model = self.ai_models[0].clone();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub recordings_dir: PathBuf,
    pub fps: u32,
    pub max_long_side: u32,
    pub system_audio: bool,
    pub microphone: bool,
    pub microphone_id: Option<String>,
    pub microphone_name: String,
    /// "display", "window", "area" or "camera" (a window or area pick does not survive a restart).
    pub mode: String,
    /// 9:16: the area picker keeps that shape, and a camera-only video is cut to it.
    pub vertical: bool,
    pub camera: bool,
    pub camera_id: Option<String>,
    pub camera_label: String,
    pub export_dir: Option<PathBuf>,
    /// Where the idle recorder bar was last left: its bottom-centre in desktop points.
    /// `None` (first run) centres it on the main display.
    pub bar_anchor: Option<[f32; 2]>,
    pub global_hotkey: bool,
    pub auto_zoom: AutoZoomLevel,
    pub guide: GuidePrefs,
}

impl Default for Prefs {
    fn default() -> Self {
        let base = dirs::video_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
        Self {
            recordings_dir: base.join("ScreenCraft"),
            fps: 30,
            max_long_side: 2560,
            system_audio: true,
            microphone: true,
            microphone_id: None,
            microphone_name: String::new(),
            mode: "display".into(),
            vertical: false,
            camera: false,
            camera_id: None,
            camera_label: String::new(),
            export_dir: None,
            bar_anchor: None,
            global_hotkey: true,
            auto_zoom: AutoZoomLevel::Normal,
            guide: GuidePrefs::default(),
        }
    }
}

fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("ScreenCraft").join("settings.json"))
}

impl Prefs {
    pub fn load() -> Self {
        let mut p: Self = path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        // Handy for tests and demos: point the library somewhere else without touching settings.
        if let Some(dir) = std::env::var_os("SCREENCRAFT_RECORDINGS_DIR") {
            p.recordings_dir = dir.into();
        }
        p
    }

    pub fn save(&self) {
        if let Some(p) = path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(json) = serde_json::to_vec_pretty(self) {
                // write then rename, so a crash or a locked file never leaves settings.json empty
                let tmp = p.with_extension("json.tmp");
                let r = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &p));
                if let Err(e) = r {
                    crate::applog::line(&format!("could not save settings: {e}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_json_loads_with_default_guide_prefs() {
        let raw = r#"{"fps": 60, "system_audio": false}"#;
        let p: Prefs = serde_json::from_str(raw).unwrap();
        assert_eq!(p.fps, 60);
        assert!(!p.guide.enabled);
        assert!(!p.guide.ai_enabled);
        assert_eq!(p.guide.ai_model, DEFAULT_AI_MODEL);
        assert_eq!(p.guide.ai_models, default_ai_models());
        assert_eq!(p.guide.output_dir_mode, GuideDirMode::InsidePackage);

        let serialized = serde_json::to_string(&p).unwrap();
        assert!(!serialized.contains("ai_api_key"));
    }

    #[test]
    fn model_list_add_select_and_delete_persist() {
        let mut g = GuidePrefs::default();
        assert!(g.add_model("anthropic/claude-sonnet-4"));
        assert_eq!(g.ai_model, "anthropic/claude-sonnet-4");
        assert!(g.ai_models.contains(&"anthropic/claude-sonnet-4".to_string()));
        // Duplicate add doesn't duplicate entry
        let len_before = g.ai_models.len();
        assert!(g.add_model("anthropic/claude-sonnet-4"));
        assert_eq!(g.ai_models.len(), len_before);

        // Removing the selected model falls back to another remaining model
        g.remove_model("anthropic/claude-sonnet-4");
        assert!(!g.ai_models.contains(&"anthropic/claude-sonnet-4".to_string()));
        assert_eq!(g.ai_model, g.ai_models[0]);

        // Removing every model re-seeds defaults cleanly
        let snapshot = g.ai_models.clone();
        for m in snapshot {
            g.remove_model(&m);
        }
        assert_eq!(g.ai_models, default_ai_models());
        assert_eq!(g.ai_model, DEFAULT_AI_MODEL);

        // Round-trip serialization preserves selection and custom list
        g.add_model("x-ai/grok-4-fast");
        let json = serde_json::to_string(&g).unwrap();
        let reloaded: GuidePrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(reloaded.ai_model, "x-ai/grok-4-fast");
        assert!(reloaded.ai_models.contains(&"x-ai/grok-4-fast".to_string()));
    }
}
