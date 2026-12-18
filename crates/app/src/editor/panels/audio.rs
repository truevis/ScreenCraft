use super::*;
use crate::editor::playback::LiveLevels;
use crate::editor::Sel;
use crate::theme::{fmt_time, ACCENT, DANGER, LABEL, LINE, LINE_2, MUTED, OK, PANEL_2, TEXT};
use eframe::egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use screencraft_audio::loudness::{gain_db, BROADCAST_LUFS, PODCAST_LUFS, YOUTUBE_LUFS};
use screencraft_core::project::{MusicClip, VolumePoint};
use screencraft_engine::LoudnessReport;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const CLICK_STYLES: [(&str, &str); 3] = [("soft", "Soft"), ("crisp", "Crisp"), ("classic", "Classic")];
const KEY_STYLES: [(&str, &str); 3] = [("mechanical", "Mechanical"), ("soft", "Soft"), ("thock", "Thock")];

pub(crate) struct ActiveVoiceover {
    pub recorder: crate::voiceover::VoiceoverRecorder,
    pub start_ms: f64,
    pub started_at: Instant,
    pub replace_mode: bool,
    pub prev_mute_mic: bool,
}

pub struct AudioPanelState {
    pub busy: bool,
    pub in_flight_key: Option<u64>,
    pub current_key: Option<u64>,
    pub pending_key: Option<(u64, Instant)>,
    pub last_report: Option<(u64, LoudnessReport)>,
    pub last_checked_rev: u64,
    pub just_finished: bool,
    pub error: Option<String>,
    pub rx: Option<Receiver<(u64, Result<LoudnessReport, String>)>>,
    pub mic_kf_gain: f32,
    pub music_kf_gain: f32,
    pub(crate) voiceover: Option<ActiveVoiceover>,
    pub vo_replace: bool,
}

impl Default for AudioPanelState {
    fn default() -> Self {
        Self {
            busy: false,
            in_flight_key: None,
            current_key: None,
            pending_key: None,
            last_report: None,
            last_checked_rev: u64::MAX,
            just_finished: false,
            error: None,
            rx: None,
            mic_kf_gain: 1.0,
            music_kf_gain: 1.0,
            voiceover: None,
            vo_replace: false,
        }
    }
}

impl AudioPanelState {
    pub fn poll(&mut self, ctx: &egui::Context) {
        let mut finished = false;
        if let Some(rx) = &self.rx {
            while let Ok((key, res)) = rx.try_recv() {
                finished = true;
                match res {
                    Ok(rep) => {
                        self.last_report = Some((key, rep));
                        self.error = None;
                    }
                    Err(e) => {
                        self.error = Some(e);
                    }
                }
            }
            if self.busy {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }
        if finished {
            self.busy = false;
            self.in_flight_key = None;
            self.rx = None;
            self.just_finished = true;
        }
    }
}

const AMBER: Color32 = Color32::from_rgb(0xf5, 0x9e, 0x0b);

fn paint_peak_bar(ui: &mut Ui, label: &str, peak: f32) {
    let db = if peak > 1e-5 { (20.0 * peak.log10()).clamp(-60.0, 0.0) } else { -60.0 };
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 15.0), Sense::hover());
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, label, kit::font(11.5), MUTED);
    let readout = if db <= -59.5 { "-∞".to_string() } else { format!("{db:.1} dB") };
    let readout_col = if db > -3.0 {
        DANGER
    } else if db >= -12.0 {
        AMBER
    } else {
        MUTED
    };
    ui.painter().text(rect.right_center(), Align2::RIGHT_CENTER, &readout, kit::font(11.0), readout_col);

    let bar_x0 = rect.min.x + (kit::text_width(ui, label, 11.5) + 8.0).max(16.0);
    let bar_x1 = (rect.max.x - 54.0).max(bar_x0 + 20.0);
    let bar = Rect::from_min_max(Pos2::new(bar_x0, rect.center().y - 4.0), Pos2::new(bar_x1, rect.center().y + 4.0));
    ui.painter().rect_filled(bar, CornerRadius::same(3), PANEL_2);
    ui.painter().rect_stroke(bar, CornerRadius::same(3), Stroke::new(1.0, LINE), StrokeKind::Inside);

    if frac > 0.005 {
        let w = bar.width();
        let draw_seg = |a: f32, b: f32, col: Color32| {
            let hi = frac.min(b);
            if hi > a {
                let seg = Rect::from_min_max(
                    Pos2::new(bar.min.x + w * a, bar.min.y + 1.0),
                    Pos2::new(bar.min.x + w * hi, bar.max.y - 1.0),
                );
                ui.painter().rect_filled(seg, CornerRadius::same(2), col);
            }
        };
        draw_seg(0.0, 0.80, OK);
        draw_seg(0.80, 0.95, AMBER);
        draw_seg(0.95, 1.0, DANGER);
    }
}

fn show_live_meters(st: &EditorState, ui: &mut Ui) {
    kit::h3(ui, "Live meters", true);
    let levels = st.audio.as_ref().map(|a| a.levels()).unwrap_or(LiveLevels {
        peak_l: 0.0,
        peak_r: 0.0,
        momentary_lufs: -70.0,
        short_term_lufs: -70.0,
    });
    if st.is_playing() || levels.peak_l > 1e-3 || levels.peak_r > 1e-3 {
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    paint_peak_bar(ui, "L", levels.peak_l);
    paint_peak_bar(ui, "R", levels.peak_r);
    let fmt_lufs = |v: f32| if v <= -69.5 { "—".to_string() } else { format!("{v:.1}") };
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("Momentary: {} LUFS", fmt_lufs(levels.momentary_lufs))).size(11.5).color(MUTED));
        ui.label(egui::RichText::new("·").size(11.5).color(LINE_2));
        ui.label(egui::RichText::new(format!("Short-term: {} LUFS", fmt_lufs(levels.short_term_lufs))).size(11.5).color(MUTED));
    });
}

fn fmt_mss(total_secs: u64) -> String {
    format!("{}:{:02}", total_secs / 60, total_secs % 60)
}

fn vo_mode_toggle(ui: &mut Ui, vo_replace: &mut bool) {
    ui.add_space(6.0);
    let (lrect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
    ui.painter().text(lrect.left_center(), Align2::LEFT_CENTER, "Mode", kit::font(13.0), LABEL);
    ui.add_space(1.0);

    let opts = [
        (false, "Add", None),
        (true, "Replace", Some("Replace original mic audio (mutes mic track, undoable)")),
    ];
    let widths: Vec<f32> = opts.iter().map(|(_, lbl, _)| kit::text_width(ui, lbl, 13.0) + 25.0).collect();
    let total_w: f32 = widths.iter().sum();
    let row_h = 29.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, row_h), Sense::hover());
    let mut x = rect.min.x;
    for (i, &(val, lbl, tip)) in opts.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, rect.min.y), Vec2::new(widths[i], row_h));
        x += widths[i];
        let mut resp = ui.interact(r, ui.id().with(("vo-mode", i)), Sense::click());
        if let Some(t) = tip {
            resp = resp.on_hover_text(t);
        }
        let on = *vo_replace == val;
        let cr = CornerRadius {
            nw: if i == 0 { 7 } else { 0 },
            ne: if i == 1 { 7 } else { 0 },
            sw: if i == 0 { 7 } else { 0 },
            se: if i == 1 { 7 } else { 0 },
        };
        let inner = r.shrink(1.0);
        if on {
            ui.painter().rect_filled(inner, cr, ACCENT);
        } else if resp.hovered() {
            ui.painter().rect_filled(inner, cr, PANEL_2);
        }
        ui.painter().text(
            r.center() - Vec2::new(0.5, 0.0),
            Align2::CENTER_CENTER,
            lbl,
            kit::font(13.0),
            if on { Color32::WHITE } else { LABEL },
        );
        if i == 0 {
            ui.painter().line_segment(
                [Pos2::new(r.max.x - 0.5, r.min.y + 1.0), Pos2::new(r.max.x - 0.5, r.max.y - 1.0)],
                Stroke::new(1.0, LINE_2),
            );
        }
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on {
            *vo_replace = val;
        }
    }
    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, LINE_2), StrokeKind::Inside);
    ui.add_space(6.0);
}

fn show_voiceover(st: &mut EditorState, ui: &mut Ui) {
    kit::h3_help(
        ui,
        "Voiceover",
        false,
        "Record microphone narration at the playhead. Add mixes over existing audio; Replace mutes the original microphone track (undoable).",
    );
    let is_recording = st.panel.audio.voiceover.is_some();
    ui.add_enabled_ui(!is_recording, |ui| {
        vo_mode_toggle(ui, &mut st.panel.audio.vo_replace);
    });

    if is_recording {
        ui.ctx().request_repaint();
        let (elapsed_s, peak) = {
            let active = st.panel.audio.voiceover.as_ref().unwrap();
            (active.started_at.elapsed().as_secs(), active.recorder.peak())
        };
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, DANGER);
            ui.label(egui::RichText::new(format!("REC  {}", fmt_mss(elapsed_s))).size(12.5).strong().color(DANGER));
        });
        paint_peak_bar(ui, "Mic", peak);
        ui.add_space(4.0);
        if kit::danger(ui, Some("stop"), "Stop voiceover").clicked() {
            if let Some(active) = st.panel.audio.voiceover.take() {
                st.pause();
                st.project.config.audio.mute_microphone = active.prev_mute_mic;
                match active.recorder.stop(&st.package.dir) {
                    Ok((file, dur_ms)) => {
                        let id = st.new_id("vo");
                        let start_ms = active.start_ms;
                        let replace_mode = active.replace_mode;
                        st.edit(|p| {
                            p.scene.music_clips.push(MusicClip {
                                id: id.clone(),
                                file,
                                name: "Voiceover".into(),
                                offset_ms: start_ms,
                                in_ms: 0.0,
                                dur_ms,
                                file_dur_ms: dur_ms,
                                fade_in_ms: 0.0,
                                fade_out_ms: 0.0,
                                volume_points: Vec::new(),
                            });
                            if replace_mode {
                                p.config.audio.mute_microphone = true;
                            }
                        });
                        let secs = (dur_ms / 1000.0).round() as u64;
                        st.show_toast(format!("Recorded voiceover ({})", fmt_mss(secs)));
                    }
                    Err(e) => {
                        st.error = Some(e);
                    }
                }
            }
        }
    } else if kit::btn_line(ui, "Record voiceover", false).clicked() {
        let replace_mode = st.panel.audio.vo_replace;
        let prev_mute_mic = st.project.config.audio.mute_microphone;
        if replace_mode {
            st.project.config.audio.mute_microphone = true;
        }
        match crate::voiceover::VoiceoverRecorder::start() {
            Ok(recorder) => {
                st.play();
                let start_ms = st.playhead_ms;
                st.panel.audio.voiceover = Some(ActiveVoiceover {
                    recorder,
                    start_ms,
                    started_at: Instant::now(),
                    replace_mode,
                    prev_mute_mic,
                });
            }
            Err(e) => {
                st.project.config.audio.mute_microphone = prev_mute_mic;
                st.error = Some(e);
            }
        }
    }
}

enum KfAction {
    Add { time_ms: f64, gain: f32 },
    SetGain { idx: usize, gain: f32 },
    Remove { idx: usize },
    Clear,
}

fn apply_kf_action(pts: &mut Vec<VolumePoint>, action: KfAction) {
    match action {
        KfAction::Add { time_ms, gain } => {
            if let Some(existing) = pts.iter_mut().find(|p| (p.time_ms - time_ms).abs() < 20.0) {
                existing.gain = gain;
            } else {
                pts.push(VolumePoint { time_ms, gain });
            }
            pts.sort_by(|a, b| a.time_ms.partial_cmp(&b.time_ms).unwrap_or(std::cmp::Ordering::Equal));
        }
        KfAction::SetGain { idx, gain } => {
            if let Some(p) = pts.get_mut(idx) {
                p.gain = gain;
            }
        }
        KfAction::Remove { idx } => {
            if idx < pts.len() {
                pts.remove(idx);
            }
        }
        KfAction::Clear => pts.clear(),
    }
}

fn keyframe_list_ui(
    ui: &mut Ui,
    id_prefix: &str,
    label: &str,
    target_time_ms: f64,
    points: &[VolumePoint],
    new_gain: &mut f32,
) -> Option<KfAction> {
    let mut action = None;
    ui.add_space(4.0);
    ui.label(egui::RichText::new(label).size(12.5).color(TEXT));
    let mut g_new = *new_gain as f64;
    if kit::slider_default(ui, "New keyframe gain", &mut g_new, 0.0, 2.0, 0.05, Some(1.0), pct) {
        *new_gain = g_new as f32;
    }
    ui.horizontal(|ui| {
        if kit::pill(ui, None, &format!("+ Keyframe ({})", fmt_time(target_time_ms)), false, true, false, None).clicked() {
            action = Some(KfAction::Add { time_ms: target_time_ms, gain: *new_gain });
        }
        if !points.is_empty() && kit::pill(ui, None, "Clear", false, true, false, Some(DANGER)).clicked() {
            action = Some(KfAction::Clear);
        }
    });
    for (idx, pt) in points.iter().enumerate() {
        ui.push_id((id_prefix, idx), |ui| {
            ui.horizontal(|ui| {
                ui.add_sized([44.0, 20.0], egui::Label::new(egui::RichText::new(fmt_time(pt.time_ms)).size(11.5).color(MUTED)));
                let mut g = pt.gain as f64;
                let sld = egui::Slider::new(&mut g, 0.0..=2.0)
                    .step_by(0.05)
                    .custom_formatter(|v, _| format!("{}%", (v * 100.0).round()));
                if ui.add(sld).changed() {
                    action = Some(KfAction::SetGain { idx, gain: g as f32 });
                }
                if ui.small_button("×").on_hover_text("Remove keyframe").clicked() {
                    action = Some(KfAction::Remove { idx });
                }
            });
        });
    }
    action
}

pub fn show(st: &mut EditorState, ui: &mut Ui) {
    show_live_meters(st, ui);
    show_voiceover(st, ui);
    let a = st.project.config.audio.clone();
    let m = st.project.media.clone();
    kit::h3(ui, "Audio", false);
    if m.mic.is_none() && !m.has_microphone && !m.has_system_audio {
        note(ui, "No audio was recorded. Enable the microphone or system audio in the recorder toolbar.");
    }
    ui.add_enabled_ui(!a.loudness_enabled, |ui| {
        slider(st, ui, "a-master", "Master volume", a.volume, (0.0, 1.0, 0.01), pct, |p, v| p.config.audio.volume = v);
    });
    if a.loudness_enabled {
        kit::hint(ui, "Master level is controlled automatically by Loudness target.");
    }
    slider(st, ui, "a-mic", "Microphone", a.mic_volume, (0.0, 1.0, 0.01), pct, |p, v| p.config.audio.mic_volume = v);
    if m.mic.is_none() && m.mic_track.is_none() {
        kit::hint(ui, "This recording has no separate microphone track (it was recorded before microphones were split out), so the Device slider controls everything.");
    }
    slider(st, ui, "a-dev", "Device audio", a.device_volume, (0.0, 1.0, 0.01), pct, |p, v| p.config.audio.device_volume = v);

    kit::h3_help(
        ui,
        "Noise reduction",
        false,
        "Attenuates steady background noise such as cooling fans, hum, and room hiss using an 80 Hz rumble filter and spectral suppression. Applied non-destructively during preview playback and export.",
    );
    toggle(
        st,
        ui,
        "Reduce background noise",
        Some("Cuts steady fan noise, hum, and room hiss."),
        a.noise_reduction,
        |p, v| p.config.audio.noise_reduction = v,
    );
    if a.noise_reduction {
        slider_def(
            st,
            ui,
            "a-nr-strength",
            "Strength",
            a.noise_reduction_strength,
            (0.0, 1.0, 0.05),
            0.65,
            pct,
            |p, v| p.config.audio.noise_reduction_strength = v,
        );
        if m.mic.is_none() && m.mic_track.is_none() && m.has_system_audio {
            kit::hint(ui, "Applied to device audio (this recording has no separate microphone track).");
        }
    }

    kit::h3_help(
        ui,
        "Voice polish",
        false,
        "Applies an 80 Hz rumble filter, gentle 3-band voice EQ, and soft-knee compression to your microphone track.",
    );
    toggle(
        st,
        ui,
        "Voice polish",
        Some("80 Hz high-pass, gentle voice EQ, and soft-knee compression."),
        a.voice_polish,
        |p, v| p.config.audio.voice_polish = v,
    );
    if a.voice_polish {
        slider_def(
            st,
            ui,
            "a-vp-strength",
            "Strength",
            a.voice_polish_strength as f64,
            (0.0, 1.0, 0.05),
            0.65,
            pct,
            |p, v| p.config.audio.voice_polish_strength = v as f32,
        );
        if m.mic.is_none() && m.mic_track.is_none() {
            kit::hint(ui, "Requires a separate microphone track.");
        }
    }

    kit::h3_help(
        ui,
        "Loudness target",
        false,
        "Measures integrated loudness (ITU-R BS.1770-4 LUFS) across your edited mix and brings it to your target with a -1.0 dBTP true-peak ceiling limiter. Applied non-destructively during preview playback (once analysis completes) and export.",
    );
    toggle(
        st,
        ui,
        "Match loudness target",
        Some("Normalizes the mix to the right level for YouTube (-14 LUFS) without clipping."),
        a.loudness_enabled,
        |p, v| p.config.audio.loudness_enabled = v,
    );
    if a.loudness_enabled {
        let preset_cur = if (a.loudness_lufs - YOUTUBE_LUFS).abs() <= 0.25 {
            "youtube".to_string()
        } else if (a.loudness_lufs - PODCAST_LUFS).abs() <= 0.25 {
            "podcast".to_string()
        } else if (a.loudness_lufs - BROADCAST_LUFS).abs() <= 0.25 {
            "broadcast".to_string()
        } else {
            "custom".to_string()
        };
        let presets = [
            ("youtube".to_string(), "YouTube"),
            ("podcast".to_string(), "Podcast"),
            ("broadcast".to_string(), "Broadcast"),
        ];
        seg(st, ui, Some("Preset"), &presets, preset_cur, |p, v| {
            p.config.audio.loudness_lufs = match v.as_str() {
                "podcast" => PODCAST_LUFS,
                "broadcast" => BROADCAST_LUFS,
                _ => YOUTUBE_LUFS,
            };
        });
        slider_def(
            st,
            ui,
            "a-lufs-target",
            "Target loudness",
            a.loudness_lufs,
            (-24.0, -8.0, 0.5),
            YOUTUBE_LUFS,
            |v| format!("{v:.1} LUFS"),
            |p, v| p.config.audio.loudness_lufs = v,
        );

        let status = if a.volume <= 0.0 {
            "Master volume is muted (0%).".to_string()
        } else if st.panel.audio.busy {
            "Analyzing soundtrack loudness…".to_string()
        } else if let Some(err) = &st.panel.audio.error {
            format!("Loudness analysis failed: {err}")
        } else if let (Some(cur_key), Some((rep_key, rep))) = (st.panel.audio.current_key, st.panel.audio.last_report) {
            if cur_key == rep_key && st.panel.audio.last_checked_rev == st.project_rev {
                if let Some(lufs) = rep.integrated_lufs {
                    let delta = gain_db(lufs, a.loudness_lufs);
                    let sign = if delta >= 0.0 { "+" } else { "" };
                    format!(
                        "Mix: {lufs:.1} LUFS → {:.1} LUFS ({sign}{delta:.1} dB) · -1.0 dBTP ceiling",
                        a.loudness_lufs
                    )
                } else {
                    "No audible audio found to normalize.".to_string()
                }
            } else {
                ui.ctx().request_repaint();
                "Waiting to analyze loudness…".to_string()
            }
        } else {
            ui.ctx().request_repaint();
            "Waiting to analyze loudness…".to_string()
        };
        kit::hint(ui, &status);
    }

    kit::h3_help(
        ui,
        "Sound effects",
        false,
        "Adds synthesized click and typing sounds at each logged input event. Mixed non-destructively live during preview playback and on export.",
    );
    toggle(st, ui, "Mouse click sounds", Some("Plays a click at every click in the recording."), a.click_sounds, |p, v| p.config.audio.click_sounds = v);
    if a.click_sounds {
        let opts: Vec<(String, &str)> = CLICK_STYLES.iter().map(|(a, b)| (a.to_string(), *b)).collect();
        let before = a.click_style.clone();
        seg(st, ui, Some("Click style"), &opts, a.click_style.clone(), |p, v| p.config.audio.click_style = v);
        if st.project.config.audio.click_style != before {
            let (style, vol) = (st.project.config.audio.click_style.clone(), a.click_volume);
            st.preview_sound("click", &style, vol);
        }
        slider(st, ui, "a-clickvol", "Click volume", a.click_volume, (0.0, 1.0, 0.01), pct, |p, v| p.config.audio.click_volume = v);
    }
    toggle(st, ui, "Keyboard typing sounds", Some("Plays a key sound for every key you pressed."), a.key_sounds, |p, v| p.config.audio.key_sounds = v);
    if a.key_sounds {
        let opts: Vec<(String, &str)> = KEY_STYLES.iter().map(|(a, b)| (a.to_string(), *b)).collect();
        let before = a.key_style.clone();
        seg(st, ui, Some("Keyboard style"), &opts, a.key_style.clone(), |p, v| p.config.audio.key_style = v);
        if st.project.config.audio.key_style != before {
            let (style, vol) = (st.project.config.audio.key_style.clone(), a.key_volume);
            st.preview_sound("key", &style, vol);
        }
        slider(st, ui, "a-keyvol", "Typing volume", a.key_volume, (0.0, 1.0, 0.01), pct, |p, v| p.config.audio.key_volume = v);
    }

    kit::h3_help(ui, "Music", false, "Drag a green block to place it, drag its ends to trim, and press S to split at the playhead.");
    let clips = st.project.scene.music_clips.clone();
    if !clips.is_empty() && (m.mic.is_some() || m.has_microphone) {
        toggle(st, ui, "Lower music when I speak", Some("Ducks the music under your microphone."), a.duck_music, |p, v| p.config.audio.duck_music = v);
        if a.duck_music {
            slider(st, ui, "duck-level", "Music while speaking", a.duck_level, (0.05, 0.8, 0.05), pct, |p, v| p.config.audio.duck_level = v);
        }
    }
    let music_ids = st.selected_music_ids();
    let sel = if let Sel::Music(id) = &st.sel { clips.iter().find(|c| &c.id == id).cloned() } else { None };
    if let Some(c) = &sel {
        let id = c.id.clone();
        let ids_in = music_ids.clone();
        slider(st, ui, &format!("fade-in-{id}"), "Fade in", c.fade_in_ms / 1000.0, (0.0, 5.0, 0.1), |v| format!("{v:.1} s"), move |p, v| {
            for x in p.scene.music_clips.iter_mut().filter(|x| ids_in.contains(&x.id)) {
                x.fade_in_ms = (v * 1000.0).round();
            }
        });
        let ids_out = music_ids.clone();
        slider(st, ui, &format!("fade-out-{id}"), "Fade out", c.fade_out_ms / 1000.0, (0.0, 5.0, 0.1), |v| format!("{v:.1} s"), move |p, v| {
            for x in p.scene.music_clips.iter_mut().filter(|x| ids_out.contains(&x.id)) {
                x.fade_out_ms = (v * 1000.0).round();
            }
        });
    }
    if !clips.is_empty() {
        slider(st, ui, "a-music", "Music volume", a.music_volume, (0.0, 1.0, 0.01), pct, |p, v| p.config.audio.music_volume = v);
    }
    if kit::btn_line(ui, "Add music…", false).clicked() {
        st.add_music();
    }
    if sel.is_some() {
        let n = music_ids.len();
        let del_label = if n > 1 { format!("Delete {n} music clips") } else { "Delete selected music clip".to_string() };
        if kit::btn_line(ui, &del_label, true).clicked() {
            st.delete_selected();
        }
    }

    ui.add_space(10.0);
    egui::CollapsingHeader::new(egui::RichText::new("Volume keyframes").size(13.0).color(TEXT))
        .id_salt("a-volume-keyframes")
        .default_open(!a.mic_volume_points.is_empty() || sel.as_ref().is_some_and(|c| !c.volume_points.is_empty()))
        .show(ui, |ui| {
            let mut mic_gain = st.panel.audio.mic_kf_gain;
            let mic_action = keyframe_list_ui(
                ui,
                "mic-kf",
                "Microphone (output timeline)",
                st.playhead_ms.max(0.0),
                &a.mic_volume_points,
                &mut mic_gain,
            );
            st.panel.audio.mic_kf_gain = mic_gain;
            if let Some(act) = mic_action {
                match act {
                    KfAction::SetGain { idx, gain } => {
                        st.edit_keyed(Some(&format!("a-mic-kf-{idx}")), |p| {
                            apply_kf_action(&mut p.config.audio.mic_volume_points, KfAction::SetGain { idx, gain });
                        });
                    }
                    other => {
                        st.edit(|p| apply_kf_action(&mut p.config.audio.mic_volume_points, other));
                    }
                }
            }

            if let Some(c) = &sel {
                ui.add_space(6.0);
                let clip_t = (st.playhead_ms - c.offset_ms).clamp(0.0, c.dur_ms.max(0.0));
                let title = if c.name.is_empty() {
                    "Selected music clip".to_string()
                } else {
                    format!("Music: {}", c.name)
                };
                let mut music_gain = st.panel.audio.music_kf_gain;
                let music_action = keyframe_list_ui(
                    ui,
                    &format!("music-kf-{}", c.id),
                    &title,
                    clip_t,
                    &c.volume_points,
                    &mut music_gain,
                );
                st.panel.audio.music_kf_gain = music_gain;
                if let Some(act) = music_action {
                    let cid = c.id.clone();
                    match act {
                        KfAction::SetGain { idx, gain } => {
                            st.edit_keyed(Some(&format!("a-music-kf-{cid}-{idx}")), move |p| {
                                if let Some(mc) = p.scene.music_clips.iter_mut().find(|x| x.id == cid) {
                                    apply_kf_action(&mut mc.volume_points, KfAction::SetGain { idx, gain });
                                }
                            });
                        }
                        other => {
                            st.edit(move |p| {
                                if let Some(mc) = p.scene.music_clips.iter_mut().find(|x| x.id == cid) {
                                    apply_kf_action(&mut mc.volume_points, other);
                                }
                            });
                        }
                    }
                }
            }
        });
}
