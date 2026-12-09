//! The six-track timeline: video, zoom, camera, notes, captions and music, drawn and edited the
//! way the 0.3 timeline works (blocks with trim handles, drag to move, shift/cmd multi-select,
//! "+" transition markers on cuts, scrubbing on the ruler and any empty space).

use super::ops::{self, slice_len};
use super::{EditorState, Sel, Tab};
use crate::kit;
use crate::theme::*;
use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};
use screencraft_core::project::{Slice, TimelineMarker, ZoomRegion};
use std::sync::Arc;

const LABEL_W: f32 = 58.0;
const RULER_H: f32 = 24.0;
const TRACK_H: f32 = 38.0;
const TRACK_GAP: f32 = 6.0;
const HANDLE_W: f32 = 11.0;
const ZOOM_MAX: f64 = 60.0;

pub struct View {
    /// 1 = the whole project fits the viewport.
    pub zoom: f64,
    /// Horizontal scroll in px when zoomed in.
    pub scroll_x: f32,
    pub fit_pending: bool,
    pub snap_enabled: bool,
    drag: Option<Drag>,
    preview: Option<Preview>,
    ctx_menu: Option<(String, Pos2)>,
    marker_menu: Option<(String, Pos2, String)>,
    chapters_menu: Option<Pos2>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 0.0,
            scroll_x: 0.0,
            fit_pending: false,
            snap_enabled: true,
            drag: None,
            preview: None,
            ctx_menu: None,
            marker_menu: None,
            chapters_menu: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Move,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Clip,
    Ramp,
    Zoom,
    Layout,
    Annot,
    Caption,
    Music,
}

#[derive(Clone)]
enum Drag {
    Scrub { was_playing: bool },
    Block { kind: Kind, id: String, mode: Mode, x0: f32, a0: f64, b0: f64, moved: bool, group: bool, music: (f64, f64, f64) },
    Marker { id: String, x0: f32, t0: f64, moved: bool },
    Bar { grab: f32 },
    VBar { grab: f32 },
}

#[derive(Clone)]
struct Preview {
    id: String,
    a: f64,
    b: f64,
    /// Slot a dragged clip would drop into.
    drop: Option<usize>,
    music: Option<(f64, f64, f64)>,
    snap_line: Option<f64>,
}

struct Block {
    kind: Kind,
    id: String,
    a: f64,
    b: f64,
    track: usize,
    lane: usize,
    label: String,
    sub: Option<String>,
    sel: bool,
    color: Color32,
    text: Color32,
    disabled: bool,
    pill: Option<String>,
    freeze: bool,
    /// Music: waveform and the clip's window into the file (in ms, duration ms, file ms).
    wave: Option<(Arc<Vec<f32>>, f64, f64, f64)>,
}

fn rng_to_zoom(v: f64) -> f64 {
    ZOOM_MAX.powf(v / 100.0)
}
fn zoom_to_rng(z: f64) -> f64 {
    z.ln() / ZOOM_MAX.ln() * 100.0
}

fn x_text(k: f64) -> String {
    format!("{}×", (k * 100.0).round() / 100.0)
}

pub fn fmt_ruler(t: f64) -> String {
    let s = (t / 1000.0).max(0.0);
    let (m, sec) = ((s / 60.0).floor() as u64, s % 60.0);
    let txt = format!("{m}:{:04.1}", sec);
    txt.strip_suffix(".0").map(String::from).unwrap_or(txt)
}

fn set_zoom(st: &mut EditorState, z: f64, anchor_frac_x: Option<(f32, f32)>, tracks_w: f32) {
    let z = z.clamp(1.0, ZOOM_MAX);
    let old_w = tracks_w as f64 * st.timeline.zoom.max(1.0);
    let new_w = tracks_w as f64 * z;
    if let Some((ax, _)) = anchor_frac_x {
        // keep the time under `ax` (px from the left of the tracks) fixed
        let frac = (st.timeline.scroll_x as f64 + ax as f64) / old_w;
        st.timeline.scroll_x = (frac * new_w - ax as f64) as f32;
    }
    st.timeline.zoom = z;
    let max_scroll = (new_w - tracks_w as f64).max(0.0) as f32;
    st.timeline.scroll_x = st.timeline.scroll_x.clamp(0.0, max_scroll);
}

pub fn show(st: &mut EditorState, ui: &mut egui::Ui, recordings_dir: &std::path::Path) {
    if st.timeline.zoom < 1.0 {
        st.timeline.zoom = 1.0;
    }
    tools(st, ui, recordings_dir);
    body(st, ui, recordings_dir);
}

fn tools(st: &mut EditorState, ui: &mut egui::Ui, recordings_dir: &std::path::Path) {
    let r = ui.allocate_ui(Vec2::new(ui.available_width(), 42.0), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if kit::icon_btn(ui, "split", "Split clip at playhead (S)").clicked() {
                st.split_at_playhead();
            }
            if kit::icon_btn(ui, "duplicate", "Duplicate selected clip (Ctrl+D)").clicked() {
                st.duplicate_selected();
            }
            let single_slice = matches!(&st.sel, Sel::Slice(_)) && st.project.scene.slices.len() <= 1;
            let del_tip = if single_slice {
                "Cannot delete the only clip (use Discard in the top bar to delete the project)"
            } else {
                "Delete selected (Del)"
            };
            if kit::icon_btn_sized(ui, "trash", del_tip, 32.0, 18.0, !single_slice).clicked() && !single_slice {
                st.delete_selected();
            }
            if kit::pill(ui, Some("plus"), "Add video", false, true, false, None)
                .on_hover_text("Add an existing video or recording after the selected clip (or at the end)")
                .clicked()
            {
                if let Some(path) = super::dialogs::pick_footage(recordings_dir) {
                    st.footage_request = Some(super::FootageRequest::Add {
                        path,
                        insert_at: st.default_insert_index(),
                    });
                }
            }
            if kit::pill(ui, Some("record"), "Record", false, true, false, Some(Color32::from_rgb(0xff, 0x7b, 0x88)))
                .on_hover_text("Record a new clip and insert it after the selected clip (or at the end)")
                .clicked()
            {
                st.footage_request = Some(super::FootageRequest::RecordMore {
                    insert_at: st.default_insert_index(),
                });
            }
            if kit::pill(ui, None, "Auto zooms", false, true, false, None).on_hover_text("Regenerate zooms from clicks").clicked() {
                st.auto_zoom();
            }
            if kit::pill(ui, None, "Auto jump cuts", false, true, false, None).on_hover_text("Switch off the pauses in your speech (they stay on the timeline, greyed out). X toggles the selected clip.").clicked() {
                let o = &st.panel.pace;
                let settings = screencraft_core::jumpcut::JumpCutSettings { min_silence_ms: o.jc_silence * 1000.0, padding_ms: o.jc_padding * 1000.0, sensitivity: o.jc_sens };
                st.panel.pace.jc_status = match st.auto_jump_cuts(settings) {
                    Ok((0, _)) => "No pauses that long. Try a shorter silence or a higher sensitivity.".into(),
                    Ok((n, ms)) => format!("{n} jump cut{} found, {:.1} s removed from the final video.", if n == 1 { "" } else { "s" }, ms / 1000.0),
                    Err(e) => e,
                };
                st.tab = Tab::Pace;
            }
            if kit::pill(ui, Some("magnet"), "Snap", st.timeline.snap_enabled, true, false, None)
                .on_hover_text("Magnetic snapping to playhead and block edges (hold Alt to temporarily bypass)")
                .clicked()
            {
                st.timeline.snap_enabled = !st.timeline.snap_enabled;
            }
            if kit::pill(ui, Some("plus"), "Marker", false, true, false, None)
                .on_hover_text("Add chapter marker at playhead (M)")
                .clicked()
            {
                st.add_marker_at_playhead();
            }
            let chap_label = if st.project.scene.markers.is_empty() {
                "Chapters".to_string()
            } else {
                format!("Chapters ({})", st.project.scene.markers.len())
            };
            let chap_resp = kit::pill(ui, None, &chap_label, st.timeline.chapters_menu.is_some(), true, true, None)
                .on_hover_text("View, jump to, delete, or export chapter markers");
            if chap_resp.clicked() {
                st.timeline.chapters_menu = if st.timeline.chapters_menu.is_some() {
                    None
                } else {
                    Some(Pos2::new(chap_resp.rect.min.x, chap_resp.rect.max.y + 4.0))
                };
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Speed of the selected clip
                let has_slice = matches!(&st.sel, Sel::Slice(_));
                let speeds = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 8.0];
                let labels: Vec<String> = speeds.iter().map(|s| format!("{s}×")).collect();
                let cur_speed = match &st.sel {
                    Sel::Slice(id) => st.project.scene.slices.iter().find(|s| &s.id == id).map(|s| s.time_scale).unwrap_or(1.0),
                    _ => 1.0,
                };
                let cur_label = labels.iter().zip(speeds).find(|(_, s)| (s - cur_speed).abs() < 0.01).map(|(l, _)| l.clone()).unwrap_or_else(|| format!("{}×", cur_speed));
                let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                let ir = ui.add_enabled_ui(has_slice, |ui| kit::select(ui, "tl-speed", &cur_label, &refs, 70.0));
                let picked = ir.inner;
                ir.response.on_disabled_hover_text("Select a clip to change speed");
                if let Some(i) = picked {
                    if matches!(&st.sel, Sel::Slice(_)) {
                        let ids = st.selected_slice_ids();
                        let v = speeds[i];
                        st.edit(|p| {
                            for s in p.scene.slices.iter_mut().filter(|s| ids.contains(&s.id)) {
                                s.time_scale = v;
                            }
                        });
                    }
                }
                ui.label(egui::RichText::new("Speed").color(MUTED).size(13.0));
                ui.add_space(10.0);
                if kit::pill(ui, None, "Fit", false, true, false, None).on_hover_text("Fit the whole project").clicked() {
                    st.timeline.fit_pending = true;
                }
                if kit::icon_btn(ui, "zoom-plus", "Zoom timeline in").clicked() {
                    st.timeline.zoom = (st.timeline.zoom * 1.6).min(ZOOM_MAX);
                }
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(110.0, 18.0), Sense::click_and_drag());
                if resp.dragged() || resp.clicked() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let v = (((p.x - rect.min.x - 7.0) / (rect.width() - 14.0)).clamp(0.0, 1.0) * 100.0) as f64;
                        st.timeline.zoom = rng_to_zoom(v);
                    }
                }
                let t = (zoom_to_rng(st.timeline.zoom) / 100.0) as f32;
                ui.painter().rect_filled(Rect::from_min_max(Pos2::new(rect.min.x, rect.center().y - 2.0), Pos2::new(rect.max.x, rect.center().y + 2.0)), CornerRadius::same(2), LINE_2);
                let cx = rect.min.x + 7.0 + t * (rect.width() - 14.0);
                let th = Rect::from_center_size(Pos2::new(cx, rect.center().y), Vec2::splat(14.0));
                ui.painter().rect_filled(th.expand(1.0), CornerRadius::same(5), ACCENT_2);
                ui.painter().rect_filled(th, CornerRadius::same(4), BG);
                ui.painter().rect_filled(th.shrink(2.0), CornerRadius::same(3), if resp.hovered() { Color32::WHITE } else { ACCENT_2 });
                if kit::icon_btn(ui, "zoom-minus", "Zoom timeline out").clicked() {
                    st.timeline.zoom = (st.timeline.zoom / 1.6).max(1.0);
                }
            });
        });
    });
    let _ = r;
}

fn build_blocks(st: &mut EditorState, ctx: &egui::Context) -> (Vec<Block>, Vec<(f64, usize)>, usize, (bool, bool, bool, bool)) {
    // Pre-warm music waveform decodes before borrowing `st.project` immutably.
    let missing: Vec<String> = st
        .project
        .scene
        .music_clips
        .iter()
        .filter(|c| !st.music_peaks.contains_key(&c.file))
        .map(|c| c.file.clone())
        .collect();
    for file in missing {
        st.peaks_for(&file, ctx);
    }

    let scene = &st.project.scene;
    let slices = &scene.slices;
    let empty_flags = (
        scene.camera_layouts.is_empty(),
        scene.annotations.is_empty(),
        scene.subtitles.is_empty(),
        scene.music_clips.is_empty(),
    );

    // ---- build the blocks ------------------------------------------------------------
    let mut blocks: Vec<Block> = Vec::new();
    // video track
    let mut acc = 0.0;
    let mut markers: Vec<(f64, usize)> = Vec::new();
    let mut si = 0;
    while si < slices.len() {
        let s = &slices[si];
        if s.ramp {
            let mut sj = si;
            let mut glen = 0.0;
            while sj < slices.len() && slices[sj].ramp {
                glen += slice_len(&slices[sj]);
                sj += 1;
            }
            let (first, last) = (&slices[si], &slices[sj - 1]);
            let selected = slices[si..sj].iter().any(|x| st.is_selected(&Sel::Slice(x.id.clone())));
            blocks.push(Block {
                kind: Kind::Ramp,
                id: first.id.clone(),
                a: acc,
                b: acc + glen,
                track: 0,
                lane: 0,
                label: String::new(),
                sub: None,
                sel: selected,
                color: CLIP,
                text: Color32::from_rgb(0x2d, 0x14, 0x05),
                disabled: false,
                pill: Some(format!("{} → {}", x_text(first.time_scale), x_text(last.time_scale))),
                freeze: false,
                wave: None,
            });
            if si > 0 {
                markers.push((acc, si));
            }
            acc += glen;
            si = sj;
            continue;
        }
        let len = slice_len(s);
        let sped = (s.time_scale - 1.0).abs() > 1e-9 && !s.freeze;
        let wave = if !s.disabled && !s.freeze {
            st.waveform.as_ref().map(|p| {
                let dur = (s.source_end_ms - s.source_start_ms).max(0.0);
                let total_ms = p.len() as f64 * 20.0;
                (p.clone(), s.source_start_ms, dur, total_ms)
            })
        } else {
            None
        };
        blocks.push(Block {
            kind: Kind::Clip,
            id: s.id.clone(),
            a: acc,
            b: acc + len,
            track: 0,
            lane: 0,
            label: if s.disabled { "Jump cut".into() } else if sped { String::new() } else if s.freeze { "Freeze".into() } else { "Clip".into() },
            sub: if sped && !s.disabled { None } else { Some(format!("{:.1}s", len / 1000.0)) },
            sel: st.is_selected(&Sel::Slice(s.id.clone())),
            color: CLIP,
            text: if s.disabled { Color32::from_rgb(0xa9, 0xb4, 0xc8) } else { Color32::from_rgb(0x2d, 0x14, 0x05) },
            disabled: s.disabled,
            pill: if sped && !s.disabled { Some(x_text(s.time_scale)) } else { None },
            freeze: s.freeze,
            wave,
        });
        if si > 0 && !s.disabled && !slices[si - 1].disabled {
            markers.push((acc, si));
        }
        acc += len;
        si += 1;
    }
    // zoom track
    for z in &scene.zooms {
        for sp in ops::spans_out(slices, z.source_start_ms, z.source_end_ms) {
            if sp[1] - sp[0] < 1.0 {
                continue;
            }
            blocks.push(Block {
                kind: Kind::Zoom,
                id: z.id.clone(),
                a: sp[0],
                b: sp[1],
                track: 1,
                lane: 0,
                label: "Zoom".into(),
                sub: Some(format!("{:.1}× · {}", z.zoom, if z.kind == screencraft_core::project::ZoomKind::Manual { "Manual" } else { "Auto" })),
                sel: st.is_selected(&Sel::Zoom(z.id.clone())),
                color: ACCENT,
                text: Color32::WHITE,
                disabled: z.is_disabled,
                pill: None,
                freeze: false,
                wave: None,
            });
        }
    }
    for r in &scene.camera_layouts {
        for sp in ops::spans_out(slices, r.source_start_ms, r.source_end_ms) {
            if sp[1] - sp[0] < 1.0 {
                continue;
            }
            blocks.push(Block {
                kind: Kind::Layout,
                id: r.id.clone(),
                a: sp[0],
                b: sp[1],
                track: 2,
                lane: 0,
                label: ops::layout_name(&r.layout).to_string(),
                sub: None,
                sel: st.is_selected(&Sel::Layout(r.id.clone())),
                color: BLOCK_LAYOUT,
                text: Color32::WHITE,
                disabled: false,
                pill: None,
                freeze: false,
                wave: None,
            });
        }
    }
    // notes: greedy lanes so overlapping ones stack
    let mut items: Vec<(usize, [f64; 4])> = Vec::new();
    for (i, an) in scene.annotations.iter().enumerate() {
        for sp in ops::spans_out(slices, an.source_start_ms, an.source_end_ms) {
            if sp[1] - sp[0] >= 1.0 {
                items.push((i, sp));
            }
        }
    }
    items.sort_by(|x, y| x.1[0].partial_cmp(&y.1[0]).unwrap_or(std::cmp::Ordering::Equal));
    let mut lanes: Vec<f64> = Vec::new();
    for (i, sp) in items {
        let lane = lanes.iter().position(|end| *end <= sp[0] + 1.0).unwrap_or_else(|| {
            lanes.push(0.0);
            lanes.len() - 1
        });
        lanes[lane] = sp[1];
        let an = &scene.annotations[i];
        let color = match an.kind.as_str() {
            "blur" | "pixelate" => BLOCK_NOTE_BLUR,
            "spotlight" => BLOCK_NOTE_SPOT,
            "image" => BLOCK_NOTE_IMAGE,
            "arrow" | "box" | "ellipse" | "highlight" => BLOCK_NOTE_SHAPE,
            _ => BLOCK_NOTE,
        };
        let label = if an.kind == "text" {
            format!("“{}”", an.text.chars().take(28).collect::<String>())
        } else if an.kind == "image" {
            format!("Image · {}", an.image.chars().take(20).collect::<String>())
        } else {
            ops::note_name(&an.kind).to_string()
        };
        blocks.push(Block {
            kind: Kind::Annot,
            id: an.id.clone(),
            a: sp[0],
            b: sp[1],
            track: 3,
            lane,
            label,
            sub: None,
            sel: st.is_selected(&Sel::Annot(an.id.clone())),
            color,
            text: Color32::WHITE,
            disabled: false,
            pill: None,
            freeze: false,
            wave: None,
        });
    }
    let note_lanes = lanes.len().max(1);
    for c in &scene.subtitles {
        for sp in ops::spans_out(slices, c.source_start_ms, c.source_end_ms) {
            if sp[1] - sp[0] < 1.0 {
                continue;
            }
            let label: String = c.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
            blocks.push(Block {
                kind: Kind::Caption,
                id: c.id.clone(),
                a: sp[0],
                b: sp[1],
                track: 4,
                lane: 0,
                label: if label.is_empty() { "(empty)".into() } else { label },
                sub: None,
                sel: st.is_selected(&Sel::Caption(c.id.clone())),
                color: BLOCK_CAPTION,
                text: Color32::WHITE,
                disabled: false,
                pill: None,
                freeze: false,
                wave: None,
            });
        }
    }
    for c in &scene.music_clips {
        blocks.push(Block {
            kind: Kind::Music,
            id: c.id.clone(),
            a: c.offset_ms,
            b: c.offset_ms + c.dur_ms,
            track: 5,
            lane: 0,
            label: format!("♪ {}", if c.name.is_empty() { "Music" } else { &c.name }),
            sub: None,
            sel: st.is_selected(&Sel::Music(c.id.clone())),
            color: BLOCK_MUSIC,
            text: Color32::WHITE,
            disabled: false,
            pill: None,
            freeze: false,
            wave: st.music_peaks.get(&c.file).map(|p| (p.clone(), c.in_ms, c.dur_ms, c.file_dur_ms)),
        });
    }
    (blocks, markers, note_lanes, empty_flags)
}

fn body(st: &mut EditorState, ui: &mut egui::Ui, recordings_dir: &std::path::Path) {
    let total = st.duration_ms().max(1.0);
    let (blocks, markers, note_lanes, (empty_layouts, empty_annots, empty_caps, empty_music)) = build_blocks(st, ui.ctx());
    let tl_markers = st.project.scene.markers.clone();

    // ---- geometry --------------------------------------------------------------------
    let track_h = |t: usize| -> f32 {
        if t == 3 {
            (8.0 + note_lanes as f32 * 32.0).max(TRACK_H)
        } else {
            TRACK_H
        }
    };
    let mut track_y = [0f32; 6];
    let mut y = RULER_H;
    for t in 0..6 {
        y += TRACK_GAP;
        track_y[t] = y;
        y += track_h(t);
    }
    let content_h = y + 4.0;

    let avail = ui.available_rect_before_wrap();
    if st.timeline.fit_pending {
        st.timeline.zoom = 1.0;
        st.timeline.scroll_x = 0.0;
        st.timeline.fit_pending = false;
    }
    let zoom = st.timeline.zoom;
    let scrollbar_h = if zoom > 1.0 { 12.0 } else { 0.0 };
    let v_off = ui.ctx().memory_mut(|m| m.data.get_temp::<f32>(ui.id().with("tl-voff")).unwrap_or(0.0));
    let visible_h = (avail.height() - scrollbar_h).max(1.0);
    let max_v = (content_h - visible_h).max(0.0);
    let mut v_off = v_off.clamp(0.0, max_v);
    let vbar_w = if max_v > 0.0 { 12.0 } else { 0.0 };
    let tracks_w = (avail.width() - LABEL_W - vbar_w).max(100.0);
    let inner_w = tracks_w * zoom as f32;
    let max_scroll = (inner_w - tracks_w).max(0.0);
    st.timeline.scroll_x = st.timeline.scroll_x.clamp(0.0, max_scroll);

    let body_rect = Rect::from_min_max(avail.min, Pos2::new(avail.max.x - vbar_w, avail.max.y - scrollbar_h));
    let resp_all = ui.interact(body_rect, ui.id().with("tl-body"), Sense::click_and_drag());

    // wheel: cmd/ctrl zooms around the pointer; horizontal / shift scrolls
    if resp_all.hovered() {
        let (scroll, mods, hover) = ui.ctx().input(|i| (i.smooth_scroll_delta, i.modifiers, i.pointer.hover_pos()));
        if mods.command || mods.ctrl {
            if scroll.y != 0.0 {
                let ax = hover.map(|p| p.x - body_rect.min.x - LABEL_W).unwrap_or(tracks_w / 2.0);
                let nz = zoom * (scroll.y as f64 * 0.01).exp();
                set_zoom(st, nz, Some((ax, 0.0)), tracks_w);
            }
        } else if scroll.x != 0.0 || (mods.shift && scroll.y != 0.0) {
            let d = if scroll.x != 0.0 { scroll.x } else { scroll.y };
            st.timeline.scroll_x = (st.timeline.scroll_x - d).clamp(0.0, max_scroll);
        }
    }
    let zoom = st.timeline.zoom;
    let inner_w = tracks_w * zoom as f32;
    let ppm = inner_w as f64 / total;
    let scroll_x = st.timeline.scroll_x;

    let origin_y = body_rect.min.y; // vertical scrolling handled below
    if resp_all.hovered() && max_v > 0.0 {
        let (scroll, mods) = ui.ctx().input(|i| (i.smooth_scroll_delta, i.modifiers));
        if !(mods.command || mods.ctrl || mods.shift) && scroll.y != 0.0 {
            v_off = (v_off - scroll.y).clamp(0.0, max_v);
        }
    }
    ui.ctx().memory_mut(|m| m.data.insert_temp(ui.id().with("tl-voff"), v_off));

    let tracks_left = body_rect.min.x + LABEL_W;
    let x_of = |t: f64| tracks_left - scroll_x + (t * ppm) as f32;
    let t_of = |x: f32| ((x - tracks_left + scroll_x) as f64 / ppm).clamp(0.0, total);
    let ty = |t: usize, vo: f32| origin_y - vo + track_y[t];
    let ruler_rect = Rect::from_min_max(body_rect.min, Pos2::new(body_rect.max.x, body_rect.min.y + RULER_H));
    let label_clip = Rect::from_min_max(Pos2::new(body_rect.min.x, body_rect.min.y + RULER_H), Pos2::new(tracks_left, body_rect.max.y));
    let tracks_clip = Rect::from_min_max(Pos2::new(tracks_left, body_rect.min.y + RULER_H), body_rect.max);
    let ruler_clip = Rect::from_min_max(Pos2::new(tracks_left, body_rect.min.y), Pos2::new(body_rect.max.x, body_rect.min.y + RULER_H));
    let lpainter = ui.painter().with_clip_rect(label_clip);
    let tpainter = ui.painter().with_clip_rect(tracks_clip);
    let rpainter = ui.painter().with_clip_rect(ruler_clip);

    // labels
    for (i, name) in ["Video", "Zoom", "Camera", "Notes", "Captions", "Music"].iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(body_rect.min.x, ty(i, v_off)), Vec2::new(LABEL_W, track_h(i)));
        if r.max.y >= label_clip.min.y && r.min.y <= label_clip.max.y {
            let mut job = egui::text::LayoutJob::default();
            job.append(&name.to_uppercase(), 0.0, egui::TextFormat { font_id: kit::font(10.0), color: MUTED, extra_letter_spacing: 1.2, ..Default::default() });
            let g = lpainter.layout_job(job);
            lpainter.galley(Pos2::new(r.min.x, r.center().y - 6.0), g, MUTED);
        }
    }
    // track backgrounds (faint 80px grid, like the web UI's repeating gradient)
    for t in 0..6 {
        let r = Rect::from_min_size(Pos2::new(tracks_left, ty(t, v_off)), Vec2::new(inner_w, track_h(t)));
        let r = Rect::from_min_max(Pos2::new(r.min.x - scroll_x, r.min.y), Pos2::new(r.max.x - scroll_x, r.max.y));
        let mut x = r.min.x + 79.0;
        while x < r.max.x {
            if x >= tracks_clip.min.x - 1.0 && x <= tracks_clip.max.x {
                tpainter.line_segment([Pos2::new(x, r.min.y), Pos2::new(x, r.max.y)], Stroke::new(1.0, Color32::from_white_alpha(7)));
            }
            x += 80.0;
        }
    }
    // pinned ruler at the top of the viewport
    ui.painter().rect_filled(ruler_rect, 0.0, PANEL);
    {
        let steps = [100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 15_000.0, 30_000.0, 60_000.0, 120_000.0, 300_000.0];
        let step = steps.iter().copied().find(|s| s * ppm >= 80.0).unwrap_or(300_000.0);
        let mut t = 0.0;
        while t <= total {
            let x = x_of(t);
            if x > ruler_clip.min.x - 40.0 && x < ruler_clip.max.x + 40.0 {
                rpainter.line_segment([Pos2::new(x, ruler_rect.min.y + 14.0), Pos2::new(x, ruler_rect.min.y + 20.0)], Stroke::new(1.0, Color32::from_rgb(0x35, 0x43, 0x5c)));
                rpainter.text(Pos2::new(x, ruler_rect.min.y), Align2::CENTER_TOP, fmt_ruler(t), kit::font(10.5), MUTED);
            }
            t += step;
        }
    }
    // hints for empty tracks
    let hint = |t: usize, text: &str| {
        tpainter.text(Pos2::new(tracks_left + 12.0, ty(t, v_off) + track_h(t) / 2.0), Align2::LEFT_CENTER, text, kit::font(11.5), MUTED);
    };
    if empty_layouts {
        hint(2, "Change how the camera looks over time: add a layout from the Camera tab.");
    }
    if empty_annots {
        hint(3, "Text, arrows, images, blur and spotlight appear here: add them from the Annotate tab.");
    }
    if empty_caps {
        hint(4, "Captions go here: add them from the Captions tab, or import an SRT.");
    }
    let mut add_music_rect = None;
    if empty_music {
        let r = Rect::from_min_size(Pos2::new(tracks_left, ty(5, v_off)), Vec2::new(tracks_w, TRACK_H));
        add_music_rect = Some(r);
    }

    // ---- interaction ------------------------------------------------------------------
    let pointer = resp_all.interact_pointer_pos().or(resp_all.hover_pos());
    let shift = ui.ctx().input(|i| i.modifiers.shift);
    let cmd = ui.ctx().input(|i| i.modifiers.command || i.modifiers.ctrl);

    let rect_of = |b: &Block, pv: &Option<Preview>, vo: f32| -> Rect {
        let (mut a, mut bb) = (b.a, b.b);
        if let Some(p) = pv {
            if p.id == b.id && b.kind != Kind::Clip && b.kind != Kind::Ramp {
                a = p.a;
                bb = p.b;
            }
        }
        let x0 = x_of(a);
        let x1 = x_of(bb);
        let (top, h) = if b.kind == Kind::Annot {
            (ty(3, vo) + 4.0 + b.lane as f32 * 32.0, 28.0)
        } else {
            (ty(b.track, vo), TRACK_H)
        };
        let min_w = match b.kind {
            Kind::Zoom | Kind::Layout | Kind::Annot | Kind::Caption | Kind::Music => 14.0,
            Kind::Clip => 4.0,
            Kind::Ramp => 6.0,
        };
        Rect::from_min_max(Pos2::new(x0, top), Pos2::new((x1 - 2.0).max(x0 + min_w), top + h))
    };

    // hit test at pointer
    let hit_block = |pos: Pos2, pv: &Option<Preview>, vo: f32| -> Option<(usize, Mode)> {
        // topmost = last drawn
        blocks.iter().enumerate().rev().find_map(|(i, b)| {
            let r = rect_of(b, pv, vo);
            if !r.expand2(Vec2::new(0.0, 0.0)).contains(pos) {
                return None;
            }
            let tiny = r.width() < 24.0;
            let mode = if !tiny && pos.x < r.min.x + HANDLE_W && b.kind != Kind::Ramp {
                Mode::Left
            } else if !tiny && pos.x > r.max.x - HANDLE_W && b.kind != Kind::Ramp {
                Mode::Right
            } else {
                Mode::Move
            };
            Some((i, mode))
        })
    };
    let hit_marker = |pos: Pos2, vo: f32| -> Option<usize> {
        markers.iter().find_map(|(t, si)| {
            let c = Pos2::new(x_of(*t), ty(0, vo) + TRACK_H / 2.0);
            if (pos - c).length() <= 10.0 {
                Some(*si)
            } else {
                None
            }
        })
    };
    let hit_tl_marker = |pos: Pos2| -> Option<(String, f64, String)> {
        if pos.y < body_rect.min.y || pos.y > body_rect.min.y + RULER_H + 1.0 {
            return None;
        }
        tl_markers.iter().rev().find_map(|m| {
            let mx = x_of(m.time_ms);
            let cy = ruler_rect.max.y - 6.0;
            let hit_diamond = (pos.x - mx).abs() <= 9.0 && (pos.y - cy).abs() <= 10.0;
            let hit_tag = !m.label.is_empty()
                && pos.x >= mx
                && pos.x <= mx + 82.0
                && pos.y >= ruler_rect.min.y + 1.0
                && pos.y <= ruler_rect.max.y;
            if hit_diamond || hit_tag {
                Some((m.id.clone(), m.time_ms, m.label.clone()))
            } else {
                None
            }
        })
    };

    let preview_now = st.timeline.preview.clone();
    if resp_all.secondary_clicked() {
        st.timeline.ctx_menu = None;
        st.timeline.marker_menu = None;
        if let Some(pos) = pointer {
            let in_tracks = pos.x >= tracks_left;
            let in_ruler = pos.y < body_rect.min.y + RULER_H + 1.0;
            if in_tracks && in_ruler {
                if let Some((id, _, label)) = hit_tl_marker(pos) {
                    st.timeline.marker_menu = Some((id, pos, label));
                }
            } else if in_tracks && !in_ruler {
                if let Some((bi, _)) = hit_block(pos, &preview_now, v_off) {
                    if blocks[bi].kind == Kind::Clip {
                        let id = blocks[bi].id.clone();
                        st.select(Sel::Slice(id.clone()));
                        st.timeline.ctx_menu = Some((id, pos));
                    }
                }
            }
        }
    }
    if resp_all.drag_started() || (resp_all.clicked() && st.timeline.drag.is_none()) {
        if let Some(pos) = pointer {
            let in_tracks = pos.x >= tracks_left;
            let in_ruler = pos.y < body_rect.min.y + RULER_H + 1.0;
            if !in_tracks {
                // label column: nothing
            } else if let (true, Some((id, t_ms, _))) = (in_ruler, hit_tl_marker(pos)) {
                if resp_all.drag_started() {
                    st.timeline.drag = Some(Drag::Marker { id, x0: pos.x, t0: t_ms, moved: false });
                } else {
                    st.seek(t_ms);
                }
            } else if let Some(r) = add_music_rect.filter(|r| r.translate(Vec2::new(0.0, 0.0)).contains(pos) && pos.y > ty(5, v_off) - 1.0) {
                let _ = r;
                st.add_music();
            } else if let (false, Some(si)) = (in_ruler, hit_marker(pos, v_off)) {
                let id = st.project.scene.slices[si].id.clone();
                st.select(Sel::Slice(id));
                st.tab = Tab::Pace;
            } else if let (false, Some((bi, mode))) = (in_ruler, hit_block(pos, &preview_now, v_off)) {
                let b = &blocks[bi];
                let mut group = false;
                let mut start_drag = true;
                // selection rules
                if shift || cmd {
                    let (make, ordered, current): (fn(String) -> Sel, Vec<String>, Vec<String>) = match b.kind {
                        Kind::Zoom => {
                            st.tab = Tab::Zoom;
                            let mut list: Vec<_> = st.project.scene.zooms.iter().map(|z| (z.source_start_ms, z.id.clone())).collect();
                            list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                            (Sel::Zoom, list.into_iter().map(|(_, id)| id).collect(), st.selected_zoom_ids())
                        }
                        Kind::Caption => {
                            st.tab = Tab::Captions;
                            let mut list: Vec<_> = st.project.scene.subtitles.iter().map(|c| (c.source_start_ms, c.id.clone())).collect();
                            list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                            (Sel::Caption, list.into_iter().map(|(_, id)| id).collect(), st.selected_caption_ids())
                        }
                        Kind::Layout => {
                            st.tab = Tab::Camera;
                            let mut list: Vec<_> = st.project.scene.camera_layouts.iter().map(|l| (l.source_start_ms, l.id.clone())).collect();
                            list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                            (Sel::Layout, list.into_iter().map(|(_, id)| id).collect(), st.selected_layout_ids())
                        }
                        Kind::Annot => {
                            st.tab = Tab::Annotate;
                            let mut list: Vec<_> = st.project.scene.annotations.iter().map(|a| (a.source_start_ms, a.id.clone())).collect();
                            list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                            (Sel::Annot, list.into_iter().map(|(_, id)| id).collect(), st.selected_annot_ids())
                        }
                        Kind::Music => {
                            st.tab = Tab::Audio;
                            let mut list: Vec<_> = st.project.scene.music_clips.iter().map(|m| (m.offset_ms, m.id.clone())).collect();
                            list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                            (Sel::Music, list.into_iter().map(|(_, id)| id).collect(), st.selected_music_ids())
                        }
                        Kind::Clip | Kind::Ramp => {
                            let list: Vec<String> = st.project.scene.slices.iter().map(|s| s.id.clone()).collect();
                            (Sel::Slice, list, st.selected_slice_ids())
                        }
                    };
                    let ids = update_range_selection(&ordered, &current, &b.id, shift);
                    st.set_multi_sel(make, ids);
                    st.timeline.drag = None;
                    start_drag = false;
                } else {
                    match b.kind {
                        Kind::Zoom => {
                            st.tab = Tab::Zoom;
                            group = st.is_selected(&Sel::Zoom(b.id.clone())) && st.multi.len() > 1;
                            if !group {
                                st.select(Sel::Zoom(b.id.clone()));
                            }
                        }
                        Kind::Caption => {
                            st.tab = Tab::Captions;
                            group = st.is_selected(&Sel::Caption(b.id.clone())) && st.multi.len() > 1;
                            if !group {
                                st.select(Sel::Caption(b.id.clone()));
                            }
                        }
                        Kind::Layout => {
                            st.tab = Tab::Camera;
                            group = st.is_selected(&Sel::Layout(b.id.clone())) && st.multi.len() > 1;
                            if !group {
                                st.select(Sel::Layout(b.id.clone()));
                            }
                        }
                        Kind::Annot => {
                            st.tab = Tab::Annotate;
                            group = st.is_selected(&Sel::Annot(b.id.clone())) && st.multi.len() > 1;
                            if !group {
                                st.select(Sel::Annot(b.id.clone()));
                            }
                        }
                        Kind::Music => {
                            st.tab = Tab::Audio;
                            group = st.is_selected(&Sel::Music(b.id.clone())) && st.multi.len() > 1;
                            if !group {
                                st.select(Sel::Music(b.id.clone()));
                            }
                        }
                        Kind::Clip | Kind::Ramp => {
                            if !(st.is_selected(&Sel::Slice(b.id.clone())) && st.multi.len() > 1) {
                                st.select(Sel::Slice(b.id.clone()));
                            }
                        }
                    }
                }
                if start_drag {
                    let music = st.project.scene.music_clips.iter().find(|c| c.id == b.id).map(|c| (c.offset_ms, c.in_ms, c.dur_ms)).unwrap_or((0.0, 0.0, 0.0));
                    st.timeline.drag = Some(Drag::Block { kind: b.kind, id: b.id.clone(), mode, x0: pos.x, a0: b.a, b0: b.b, moved: false, group, music });
                }
            } else {
                // empty space or the ruler: scrub, and deselect
                st.select(Sel::None);
                let was_playing = st.is_playing();
                if was_playing {
                    st.pause();
                }
                st.timeline.drag = Some(Drag::Scrub { was_playing });
                st.seek(t_of(pos.x));
            }
        }
    }

    if resp_all.dragged() {
        if let (Some(pos), Some(drag)) = (pointer, st.timeline.drag.clone()) {
            match drag {
                Drag::Scrub { .. } => st.seek(t_of(pos.x)),
                Drag::Block { kind, id, mode, x0, a0, b0, mut moved, group, music } => {
                    if (pos.x - x0).abs() >= 3.0 || moved {
                        moved = true;
                        let d = (pos.x - x0) as f64 / ppm;
                        let snap_on = st.timeline.snap_enabled ^ ui.ctx().input(|i| i.modifiers.alt);
                        let snap_tol = 8.0 / ppm.max(1e-6);
                        let skip_ids: Vec<String> = if group { st.selected_ids() } else { vec![id.clone()] };
                        let mut targets: Vec<f64> = Vec::with_capacity(blocks.len() * 2 + 3);
                        if snap_on {
                            targets.push(0.0);
                            targets.push(total);
                            targets.push(st.playhead_ms);
                            for b in &blocks {
                                if !skip_ids.contains(&b.id) {
                                    targets.push(b.a);
                                    targets.push(b.b);
                                }
                            }
                        }
                        let find_snap = |val: f64| -> Option<f64> {
                            if !snap_on {
                                return None;
                            }
                            find_snap_target(val, &targets, snap_tol)
                        };
                        let mut prev = Preview { id: id.clone(), a: a0, b: b0, drop: None, music: None, snap_line: None };
                        let mut edge_src: Option<f64> = None;
                        match kind {
                            Kind::Zoom | Kind::Layout | Kind::Annot | Kind::Caption => {
                                let min_len = if kind == Kind::Zoom { 300.0 } else { 200.0 };
                                match mode {
                                    Mode::Move => {
                                        let w = b0 - a0;
                                        let raw_a = (a0 + d).clamp(0.0, (total - w).max(0.0));
                                        let (snapped, guide) = if snap_on {
                                            snap_move_range(raw_a, w, &targets, snap_tol)
                                        } else {
                                            (raw_a, None)
                                        };
                                        prev.snap_line = guide;
                                        prev.a = snapped.clamp(0.0, (total - w).max(0.0));
                                        prev.b = prev.a + w;
                                    }
                                    Mode::Left => {
                                        let mut na = (a0 + d).clamp(0.0, b0 - min_len);
                                        if let Some(t) = find_snap(na) {
                                            if t <= b0 - min_len {
                                                na = t.max(0.0);
                                                prev.snap_line = Some(na);
                                            }
                                        }
                                        prev.a = na;
                                        edge_src = Some(ops::out_to_src(&st.project.scene.slices, prev.a).0);
                                    }
                                    Mode::Right => {
                                        let mut nb = (b0 + d).clamp(a0 + min_len, total);
                                        if let Some(t) = find_snap(nb) {
                                            if t >= a0 + min_len {
                                                nb = t.min(total);
                                                prev.snap_line = Some(nb);
                                            }
                                        }
                                        prev.b = nb;
                                        edge_src = Some(ops::out_to_src(&st.project.scene.slices, (prev.b - 1.0).max(0.0)).0);
                                    }
                                }
                            }
                            Kind::Music => {
                                let (o0, i0, d0) = music;
                                let file_dur = st.project.scene.music_clips.iter().find(|c| c.id == id).map(|c| c.file_dur_ms).unwrap_or(0.0);
                                let v = match mode {
                                    Mode::Move => {
                                        let raw_o = (o0 + d).clamp(0.0, (total - 200.0).max(0.0));
                                        let sa = find_snap(raw_o);
                                        let sb = find_snap(raw_o + d0);
                                        let o = match (sa, sb) {
                                            (Some(ta), Some(tb)) => {
                                                if (ta - raw_o).abs() <= (tb - (raw_o + d0)).abs() {
                                                    prev.snap_line = Some(ta);
                                                    ta
                                                } else {
                                                    prev.snap_line = Some(tb);
                                                    tb - d0
                                                }
                                            }
                                            (Some(ta), None) => {
                                                prev.snap_line = Some(ta);
                                                ta
                                            }
                                            (None, Some(tb)) => {
                                                prev.snap_line = Some(tb);
                                                tb - d0
                                            }
                                            (None, None) => raw_o,
                                        };
                                        (o.clamp(0.0, (total - 200.0).max(0.0)), i0, d0)
                                    }
                                    Mode::Left => {
                                        let min_d = (-i0).max(-o0);
                                        let max_d = d0 - 200.0;
                                        let mut delta = d.clamp(min_d, max_d);
                                        if let Some(t) = find_snap(o0 + delta) {
                                            let sd = (t - o0).clamp(min_d, max_d);
                                            if (o0 + sd - t).abs() < 1.0 {
                                                delta = sd;
                                                prev.snap_line = Some(t);
                                            }
                                        }
                                        (o0 + delta, i0 + delta, d0 - delta)
                                    }
                                    Mode::Right => {
                                        let max_dur = (if file_dur > 0.0 { file_dur } else { d0 + i0 } - i0).max(200.0);
                                        let mut dur = (d0 + d).clamp(200.0, max_dur);
                                        if let Some(t) = find_snap(o0 + dur) {
                                            let sd = (t - o0).clamp(200.0, max_dur);
                                            if (o0 + sd - t).abs() < 1.0 {
                                                dur = sd;
                                                prev.snap_line = Some(t);
                                            }
                                        }
                                        (o0, i0, dur)
                                    }
                                };
                                prev.music = Some(v);
                                prev.a = v.0;
                                prev.b = v.0 + v.2;
                            }
                            Kind::Clip => {
                                let sl = st.project.scene.slices.iter().find(|s| s.id == id).cloned();
                                if let Some(s) = sl {
                                    match mode {
                                        Mode::Move => {
                                            // drop slot = number of other clips whose centre is left of the pointer
                                            let n = blocks.iter().filter(|b| matches!(b.kind, Kind::Clip | Kind::Ramp) && b.id != id).filter(|b| (x_of(b.a) + x_of(b.b)) / 2.0 < pos.x).count();
                                            prev.drop = Some(n);
                                            prev.a = a0 + d;
                                            prev.b = b0 + d;
                                        }
                                        Mode::Left => {
                                            let mut na = b0 - (s.source_end_ms - (s.source_start_ms + d * s.time_scale).clamp(0.0, s.source_end_ms - 200.0)) / s.time_scale;
                                            if let Some(t) = find_snap(na) {
                                                let cand_ns = (s.source_end_ms - (b0 - t) * s.time_scale).clamp(0.0, s.source_end_ms - 200.0);
                                                let cand_na = b0 - (s.source_end_ms - cand_ns) / s.time_scale;
                                                if (cand_na - t).abs() <= snap_tol {
                                                    na = cand_na;
                                                    prev.snap_line = Some(t);
                                                }
                                            }
                                            let ns = (s.source_end_ms - (b0 - na) * s.time_scale).clamp(0.0, s.source_end_ms - 200.0);
                                            prev.a = b0 - (s.source_end_ms - ns) / s.time_scale;
                                            edge_src = Some(ns);
                                        }
                                        Mode::Right => {
                                            let dur = st.project.media.duration_ms;
                                            let mut nb = a0 + ((s.source_end_ms + d * s.time_scale).clamp(s.source_start_ms + 200.0, dur) - s.source_start_ms) / s.time_scale;
                                            if let Some(t) = find_snap(nb) {
                                                let cand_ne = (s.source_start_ms + (t - a0) * s.time_scale).clamp(s.source_start_ms + 200.0, dur);
                                                let cand_nb = a0 + (cand_ne - s.source_start_ms) / s.time_scale;
                                                if (cand_nb - t).abs() <= snap_tol {
                                                    nb = cand_nb;
                                                    prev.snap_line = Some(t);
                                                }
                                            }
                                            let ne = (s.source_start_ms + (nb - a0) * s.time_scale).clamp(s.source_start_ms + 200.0, dur);
                                            prev.b = a0 + (ne - s.source_start_ms) / s.time_scale;
                                            edge_src = Some(ne);
                                        }
                                    }
                                }
                            }
                            Kind::Ramp => {}
                        }
                        if matches!(mode, Mode::Left | Mode::Right) {
                            if st.is_playing() {
                                st.pause();
                            }
                            st.preview_override_src = edge_src;
                        }
                        st.timeline.preview = Some(prev);
                        st.timeline.drag = Some(Drag::Block { kind, id, mode, x0, a0, b0, moved, group, music });
                    }
                }
                Drag::Marker { id, x0, t0, mut moved } => {
                    if (pos.x - x0).abs() >= 3.0 || moved {
                        moved = true;
                        let new_t = (t0 + (pos.x - x0) as f64 / ppm).clamp(0.0, total);
                        let key = format!("marker-move-{id}");
                        st.edit_keyed(Some(&key), |p| {
                            if let Some(m) = p.scene.markers.iter_mut().find(|m| m.id == id) {
                                m.time_ms = new_t;
                            }
                        });
                        st.timeline.drag = Some(Drag::Marker { id, x0, t0, moved });
                    }
                }
                Drag::Bar { grab } => {
                    let track = tracks_w;
                    let thumb_w = (track * track / inner_w).max(24.0);
                    let x = (pos.x - tracks_left - grab).clamp(0.0, track - thumb_w);
                    st.timeline.scroll_x = (x / (track - thumb_w).max(1.0) * max_scroll).clamp(0.0, max_scroll);
                }
                Drag::VBar { grab } => {
                    let track_h = body_rect.height();
                    let thumb_h = (track_h * track_h / content_h.max(1.0)).max(24.0);
                    let y = (pos.y - body_rect.min.y - grab).clamp(0.0, (track_h - thumb_h).max(1.0));
                    v_off = (y / (track_h - thumb_h).max(1.0) * max_v).clamp(0.0, max_v);
                    ui.ctx().memory_mut(|m| m.data.insert_temp(ui.id().with("tl-voff"), v_off));
                }
            }
        }
    }

    let released = resp_all.drag_stopped() || (resp_all.clicked() && st.timeline.drag.is_some());
    if released {
        st.preview_override_src = None;
        if let Some(drag) = st.timeline.drag.take() {
            let prev = st.timeline.preview.take();
            match drag {
                Drag::Scrub { was_playing } => {
                    if was_playing {
                        st.play();
                    }
                }
                Drag::Bar { .. } | Drag::VBar { .. } => {}
                Drag::Marker { t0, moved, .. } => {
                    if !moved {
                        st.seek(t0);
                    }
                }
                Drag::Block { kind, id, mode, moved, group, a0, b0, .. } => {
                    if !moved {
                        // a click on a clip seeks there
                        if matches!(kind, Kind::Clip | Kind::Ramp) {
                            if let Some(p) = pointer {
                                st.seek(t_of(p.x));
                            }
                        }
                    } else if let Some(pv) = prev {
                        commit(st, kind, &id, mode, group, a0, b0, &pv);
                    }
                }
            }
        }
        st.timeline.preview = None;
    }

    // ---- paint blocks -----------------------------------------------------------------
    let pv = st.timeline.preview.clone();
    for b in &blocks {
        let mut r = rect_of(b, &pv, v_off);
        let mut dragging = false;
        if let Some(p) = &pv {
            if p.id == b.id && matches!(b.kind, Kind::Clip) {
                if p.drop.is_some() {
                    r = r.translate(Vec2::new(((p.a - b.a) * ppm) as f32, 0.0));
                    dragging = true;
                } else {
                    r = Rect::from_min_max(Pos2::new(x_of(p.a), r.min.y), Pos2::new((x_of(p.b) - 2.0).max(x_of(p.a) + 8.0), r.max.y));
                }
            }
        }
        // group followers
        if let Some(Drag::Block { group: true, kind, id, mode: Mode::Move, a0, .. }) = &st.timeline.drag {
            if let Some(p) = &pv {
                let same_group = match (kind, b.kind) {
                    (Kind::Zoom, Kind::Zoom) => st.is_selected(&Sel::Zoom(b.id.clone())),
                    (Kind::Layout, Kind::Layout) => st.is_selected(&Sel::Layout(b.id.clone())),
                    (Kind::Annot, Kind::Annot) => st.is_selected(&Sel::Annot(b.id.clone())),
                    (Kind::Caption, Kind::Caption) => st.is_selected(&Sel::Caption(b.id.clone())),
                    (Kind::Music, Kind::Music) => st.is_selected(&Sel::Music(b.id.clone())),
                    _ => false,
                };
                if same_group && &b.id != id {
                    r = r.translate(Vec2::new(((p.a - a0) * ppm) as f32, 0.0));
                }
            }
        }
        if r.max.x < tracks_clip.min.x || r.min.x > tracks_clip.max.x || r.max.y < tracks_clip.min.y || r.min.y > tracks_clip.max.y {
            continue;
        }
        paint_block(ui, &tpainter, b, r, dragging);
    }
    if let Some(snap_t) = pv.as_ref().and_then(|p| p.snap_line) {
        let sx = x_of(snap_t);
        if sx >= tracks_clip.min.x && sx <= tracks_clip.max.x {
            tpainter.line_segment([Pos2::new(sx, tracks_clip.min.y), Pos2::new(sx, tracks_clip.max.y)], Stroke::new(1.5, alpha(SNAP_GUIDE, 0.9)));
            let tag = fmt_ruler(snap_t);
            let tw = kit::text_width(ui, &tag, 10.0) + 10.0;
            let badge = Rect::from_center_size(Pos2::new(sx, ruler_rect.min.y + 11.0), Vec2::new(tw, 16.0));
            rpainter.rect_filled(badge, CornerRadius::same(4), SNAP_GUIDE);
            rpainter.text(badge.center(), Align2::CENTER_CENTER, tag, kit::font(10.0), Color32::from_rgb(0x16, 0x1a, 0x22));
        }
    }
    // transition markers
    for (t, si) in &markers {
        let c = Pos2::new(x_of(*t), ty(0, v_off) + TRACK_H / 2.0);
        if c.x < tracks_clip.min.x - 12.0 || c.x > tracks_clip.max.x + 12.0 {
            continue;
        }
        let has = st.project.scene.slices.get(*si).map(|s| s.transition.is_some()).unwrap_or(false);
        let a = if has { 255 } else { 140 };
        tpainter.circle_filled(c + Vec2::new(0.0, 2.0), 9.0, Color32::from_black_alpha(60));
        tpainter.circle_filled(c, 9.0, Color32::from_white_alpha(a));
        tpainter.text(c, Align2::CENTER_CENTER, if has { "◐" } else { "+" }, kit::font(10.0), Color32::from_rgb(0x22, 0x22, 0x22));
    }
    if let Some(r) = add_music_rect {
        let r = Rect::from_min_max(Pos2::new(r.min.x, ty(5, v_off)), Pos2::new(r.max.x, ty(5, v_off) + TRACK_H));
        let hov = ui.rect_contains_pointer(r);
        let col = if hov { BLOCK_MUSIC } else { LINE_2 };
        if hov {
            tpainter.rect_filled(r, CornerRadius::same(6), alpha(BLOCK_MUSIC, 0.08));
        }
        for w in [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()].windows(2) {
            tpainter.extend(Shape::dashed_line(&[w[0], w[1]], Stroke::new(1.0, col), 4.0, 3.0));
        }
        tpainter.text(r.center(), Align2::CENTER_CENTER, "+ Add music", kit::font(13.0), if hov { Color32::from_rgb(0xd3, 0xf5, 0xe5) } else { MUTED });
    }

    // playhead (cap pinned in the ruler; line clipped to the tracks area)
    let px = x_of(st.playhead_ms);
    if px >= ruler_clip.min.x - 8.0 && px <= ruler_clip.max.x + 8.0 {
        let top = ruler_rect.min.y;
        let bot = (origin_y - v_off + content_h).min(tracks_clip.max.y);
        if bot > tracks_clip.min.y {
            tpainter.rect_filled(Rect::from_min_max(Pos2::new(px - 1.0, tracks_clip.min.y), Pos2::new(px + 1.0, bot)), 0.0, ACCENT_2);
        }
        rpainter.rect_filled(Rect::from_min_size(Pos2::new(px - 6.0, top + 9.0), Vec2::splat(12.0)), CornerRadius { nw: 3, ne: 3, sw: 6, se: 6 }, ACCENT_2);
    }

    // timeline chapter markers on the ruler (drawn after playhead so they stay visible at the playhead)
    for m in &tl_markers {
        let mx = x_of(m.time_ms);
        if mx < ruler_clip.min.x - 10.0 || mx > ruler_clip.max.x + 10.0 {
            continue;
        }
        let col = if m.color.trim().is_empty() {
            parse_hex("#f59e0b")
        } else {
            parse_hex(&m.color)
        };
        if tracks_clip.height() > 2.0 {
            tpainter.line_segment(
                [Pos2::new(mx, tracks_clip.min.y), Pos2::new(mx, tracks_clip.max.y)],
                Stroke::new(1.0, alpha(col, 0.24)),
            );
        }
        if !m.label.is_empty() {
            let short: String = m.label.chars().take(12).collect();
            let text = if m.label.chars().count() > 12 { format!("{short}…") } else { short };
            let tag_rect = Rect::from_min_size(Pos2::new(mx + 6.0, ruler_rect.min.y + 3.0), Vec2::new((text.len() as f32 * 5.8 + 10.0).min(78.0), 15.0));
            if tag_rect.min.x < ruler_clip.max.x - 12.0 {
                rpainter.rect_filled(tag_rect, CornerRadius::same(4), alpha(col, 0.22));
                rpainter.rect_stroke(tag_rect, CornerRadius::same(4), Stroke::new(1.0, alpha(col, 0.65)), egui::StrokeKind::Inside);
                rpainter.text(Pos2::new(tag_rect.min.x + 5.0, tag_rect.center().y), Align2::LEFT_CENTER, text, kit::font(10.0), TEXT);
            }
        }
        let cy = ruler_rect.max.y - 6.0;
        let diamond = vec![
            Pos2::new(mx, cy - 6.0),
            Pos2::new(mx + 6.0, cy),
            Pos2::new(mx, cy + 6.0),
            Pos2::new(mx - 6.0, cy),
        ];
        rpainter.add(Shape::convex_polygon(diamond, col, Stroke::new(1.2, BG)));
    }
    // keep the playhead visible while playing a zoomed-in timeline
    if st.is_playing() && zoom > 1.0 && (px > tracks_clip.max.x - 20.0 || px < tracks_clip.min.x) {
        st.timeline.scroll_x = ((st.playhead_ms * ppm) as f32 - tracks_w * 0.2).clamp(0.0, max_scroll);
    }

    // vertical scrollbar when tracks overflow
    if vbar_w > 0.0 {
        let track_h = body_rect.height();
        let bar = Rect::from_min_size(Pos2::new(body_rect.max.x + 2.0, body_rect.min.y), Vec2::new(8.0, track_h));
        let thumb_h = (track_h * track_h / content_h.max(1.0)).max(24.0);
        let y = bar.min.y + v_off / max_v.max(1.0) * (track_h - thumb_h);
        let thumb = Rect::from_min_size(Pos2::new(bar.min.x, y), Vec2::new(8.0, thumb_h));
        let r = ui.interact(thumb.expand2(Vec2::new(4.0, 0.0)), ui.id().with("tl-vbar"), Sense::drag());
        if r.drag_started() {
            if let Some(p) = r.interact_pointer_pos() {
                st.timeline.drag = Some(Drag::VBar { grab: p.y - thumb.min.y });
            }
        }
        if r.dragged() {
            if let Some(p) = r.interact_pointer_pos() {
                let grab = if let Some(Drag::VBar { grab }) = st.timeline.drag { grab } else { thumb_h / 2.0 };
                let y = (p.y - bar.min.y - grab).clamp(0.0, (track_h - thumb_h).max(1.0));
                v_off = (y / (track_h - thumb_h).max(1.0) * max_v).clamp(0.0, max_v);
                ui.ctx().memory_mut(|m| m.data.insert_temp(ui.id().with("tl-voff"), v_off));
            }
        }
        if r.drag_stopped() {
            st.timeline.drag = None;
        }
        ui.painter().rect_filled(thumb, CornerRadius::same(4), Color32::from_rgb(0x2b, 0x38, 0x50));
    }

    // horizontal scrollbar when zoomed
    if scrollbar_h > 0.0 {
        let bar = Rect::from_min_size(Pos2::new(tracks_left, body_rect.max.y + 2.0), Vec2::new(tracks_w, 8.0));
        let thumb_w = (tracks_w * tracks_w / inner_w).max(24.0);
        let x = bar.min.x + scroll_x / max_scroll.max(1.0) * (tracks_w - thumb_w);
        let thumb = Rect::from_min_size(Pos2::new(x, bar.min.y), Vec2::new(thumb_w, 8.0));
        let r = ui.interact(thumb.expand2(Vec2::new(0.0, 4.0)), ui.id().with("tl-hbar"), Sense::drag());
        if r.drag_started() {
            if let Some(p) = r.interact_pointer_pos() {
                st.timeline.drag = Some(Drag::Bar { grab: p.x - thumb.min.x });
            }
        }
        if r.dragged() {
            if let Some(p) = r.interact_pointer_pos() {
                let grab = if let Some(Drag::Bar { grab }) = st.timeline.drag { grab } else { thumb_w / 2.0 };
                let x = (p.x - bar.min.x - grab).clamp(0.0, tracks_w - thumb_w);
                st.timeline.scroll_x = (x / (tracks_w - thumb_w).max(1.0) * max_scroll).clamp(0.0, max_scroll);
            }
        }
        if r.drag_stopped() {
            st.timeline.drag = None;
        }
        ui.painter().rect_filled(thumb, CornerRadius::same(4), Color32::from_rgb(0x2b, 0x38, 0x50));
    }
    ui.advance_cursor_after_rect(Rect::from_min_max(avail.min, avail.max));

    // cursor feedback on trim handles and ruler markers
    if let Some(h) = resp_all.hover_pos() {
        if let Some((_, t_ms, lbl)) = hit_tl_marker(h) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let tip = if lbl.is_empty() {
                format!("Marker · {}", fmt_ruler(t_ms))
            } else {
                format!("{lbl} ({})", fmt_ruler(t_ms))
            };
            resp_all.clone().on_hover_text(tip);
        } else if let Some((_, mode)) = hit_block(h, &pv, v_off) {
            if mode != Mode::Move {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
    }
    if st.timeline.drag.is_some() && ui.ctx().input(|i| i.pointer.any_down()) {
        ui.ctx().request_repaint();
    }
    clip_context_menu(st, ui.ctx(), recordings_dir);
    marker_context_menu(st, ui.ctx());
    chapters_dropdown_menu(st, ui.ctx());
}

const MARKER_COLORS: [(&str, &str); 5] = [
    ("#f59e0b", "Amber"),
    ("#06b6d4", "Cyan"),
    ("#22c55e", "Green"),
    ("#f43f5e", "Rose"),
    ("#8b5cf6", "Violet"),
];

fn clamp_popup_pos(ctx: &egui::Context, pos: Pos2, w: f32, h: f32) -> Pos2 {
    let scr = ctx.content_rect();
    Pos2::new(
        pos.x.clamp(scr.min.x + 8.0, (scr.max.x - w - 8.0).max(scr.min.x + 8.0)),
        pos.y.clamp(scr.min.y + 8.0, (scr.max.y - h - 8.0).max(scr.min.y + 8.0)),
    )
}

fn marker_context_menu(st: &mut EditorState, ctx: &egui::Context) {
    let Some((marker_id, raw_pos, mut buf)) = st.timeline.marker_menu.clone() else {
        return;
    };
    let Some(cur_color) = st.project.scene.markers.iter().find(|m| m.id == marker_id).map(|m| m.color.clone()) else {
        st.timeline.marker_menu = None;
        return;
    };
    let pos = clamp_popup_pos(ctx, raw_pos, 224.0, 140.0);
    let mut picked_color: Option<String> = None;
    let mut label_changed = false;
    let mut delete_marker = false;
    let mut submit_close = false;

    let area = egui::Area::new(egui::Id::new("tl-marker-ctx"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(PANEL_2)
                .stroke(Stroke::new(1.0, LINE_2))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(10))
                .shadow(egui::Shadow { offset: [0, 14], blur: 44, spread: 0, color: Color32::from_black_alpha(140) })
                .show(ui, |ui| {
                    ui.set_width(204.0);
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);
                    ui.label(egui::RichText::new("Edit Marker").size(12.0).color(MUTED));
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut buf)
                            .desired_width(200.0)
                            .font(kit::font(13.0))
                            .hint_text("Chapter label")
                            .margin(egui::Margin::symmetric(8, 5)),
                    );
                    if te.changed() {
                        label_changed = true;
                    }
                    if te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_close = true;
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for (hex, name) in MARKER_COLORS {
                            let col = parse_hex(hex);
                            let active = cur_color.eq_ignore_ascii_case(hex);
                            let (r, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                            ui.painter().circle_filled(r.center(), 8.5, col);
                            if active {
                                ui.painter().circle_stroke(r.center(), 10.0, Stroke::new(1.5, Color32::WHITE));
                            } else if resp.hovered() {
                                ui.painter().circle_stroke(r.center(), 9.5, Stroke::new(1.0, LINE_2));
                            }
                            if resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                picked_color = Some(hex.to_string());
                            }
                        }
                    });
                    let (dr, dresp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
                    if dresp.hovered() {
                        ui.painter().rect_filled(dr, CornerRadius::same(6), alpha(DANGER, 0.18));
                    }
                    ui.painter().text(Pos2::new(dr.min.x + 8.0, dr.center().y), Align2::LEFT_CENTER, "Delete marker", kit::font(12.5), DANGER);
                    if dresp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        delete_marker = true;
                    }
                });
        });

    if label_changed {
        let new_lbl = buf.clone();
        let id = marker_id.clone();
        st.edit_keyed(Some(&format!("marker-lbl-{id}")), |p| {
            if let Some(m) = p.scene.markers.iter_mut().find(|m| m.id == id) {
                m.label = new_lbl;
            }
        });
    }
    if let Some(col) = picked_color {
        let id = marker_id.clone();
        st.edit(|p| {
            if let Some(m) = p.scene.markers.iter_mut().find(|m| m.id == id) {
                m.color = col;
            }
        });
    }
    if delete_marker {
        let id = marker_id.clone();
        st.edit(|p| p.scene.markers.retain(|m| m.id != id));
        st.timeline.marker_menu = None;
        return;
    }

    let outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p));
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    if submit_close || outside || esc {
        st.timeline.marker_menu = None;
    } else {
        st.timeline.marker_menu = Some((marker_id, raw_pos, buf));
    }
}

fn chapters_dropdown_menu(st: &mut EditorState, ctx: &egui::Context) {
    let Some(raw_pos) = st.timeline.chapters_menu else {
        return;
    };
    let est_h = (150.0 + st.project.scene.markers.len() as f32 * 28.0).min(390.0);
    let pos = clamp_popup_pos(ctx, raw_pos, 260.0, est_h);
    enum Act {
        Seek(f64),
        Delete(String),
        ClearAll,
        CopyYt,
        SaveYt,
        SaveCsv,
    }
    let mut act: Option<Act> = None;
    let mut sorted_markers = st.project.scene.markers.clone();
    sorted_markers.sort_by(|a, b| a.time_ms.partial_cmp(&b.time_ms).unwrap_or(std::cmp::Ordering::Equal));
    let use_hours = sorted_markers.last().is_some_and(|m| m.time_ms >= 3_600_000.0);

    let area = egui::Area::new(egui::Id::new("tl-chapters-menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(PANEL_2)
                .stroke(Stroke::new(1.0, LINE_2))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(6))
                .shadow(egui::Shadow { offset: [0, 14], blur: 44, spread: 0, color: Color32::from_black_alpha(140) })
                .show(ui, |ui| {
                    ui.set_min_width(248.0);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if !sorted_markers.is_empty() {
                        ui.label(egui::RichText::new("Markers (drag on ruler to move, right-click to rename)").size(10.5).color(MUTED));
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical().max_height(170.0).show(ui, |ui| {
                            for m in &sorted_markers {
                                let col = if m.color.trim().is_empty() { parse_hex("#f59e0b") } else { parse_hex(&m.color) };
                                let ts = fmt_yt_timestamp(m.time_ms, use_hours);
                                let lbl = if m.label.trim().is_empty() { "Chapter" } else { m.label.trim() };
                                let (row_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
                                let del_r = Rect::from_min_size(Pos2::new(row_r.max.x - 24.0, row_r.min.y + 2.0), Vec2::new(22.0, 22.0));
                                let seek_r = Rect::from_min_max(row_r.min, Pos2::new(del_r.min.x - 2.0, row_r.max.y));
                                let seek_resp = ui.interact(seek_r, ui.id().with(("chap-seek", &m.id)), Sense::click());
                                let del_resp = ui.interact(del_r, ui.id().with(("chap-del", &m.id)), Sense::click());
                                if seek_resp.hovered() {
                                    ui.painter().rect_filled(seek_r, CornerRadius::same(5), RAISE);
                                }
                                ui.painter().circle_filled(Pos2::new(seek_r.min.x + 10.0, seek_r.center().y), 4.0, col);
                                ui.painter().text(
                                    Pos2::new(seek_r.min.x + 20.0, seek_r.center().y),
                                    Align2::LEFT_CENTER,
                                    format!("{ts}  {lbl}"),
                                    kit::font(12.0),
                                    TEXT,
                                );
                                if del_resp.hovered() {
                                    ui.painter().rect_filled(del_r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(0xf4, 0x3f, 0x5e, 45));
                                }
                                ui.painter().text(del_r.center(), Align2::CENTER_CENTER, "×", kit::font(13.5), if del_resp.hovered() { DANGER } else { MUTED });
                                if seek_resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    act = Some(Act::Seek(m.time_ms));
                                }
                                if del_resp.on_hover_text("Delete marker").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    act = Some(Act::Delete(m.id.clone()));
                                }
                            }
                        });
                        let (cr, cresp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::click());
                        if cresp.hovered() {
                            ui.painter().rect_filled(cr, CornerRadius::same(6), Color32::from_rgba_unmultiplied(0xf4, 0x3f, 0x5e, 32));
                        }
                        ui.painter().text(Pos2::new(cr.min.x + 10.0, cr.center().y), Align2::LEFT_CENTER, "Clear all markers", kit::font(12.0), DANGER);
                        if cresp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            act = Some(Act::ClearAll);
                        }
                        ui.add_space(4.0);
                        let (sr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                        ui.painter().rect_filled(sr, 0.0, LINE_2);
                        ui.add_space(4.0);
                    }
                    let item = |ui: &mut egui::Ui, label: &str| -> bool {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(6), RAISE);
                        }
                        ui.painter().text(Pos2::new(r.min.x + 10.0, r.center().y), Align2::LEFT_CENTER, label, kit::font(12.5), TEXT);
                        resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    };
                    if item(ui, "Copy YouTube Chapters") {
                        act = Some(Act::CopyYt);
                    }
                    if item(ui, "Save YouTube Chapters (.txt)") {
                        act = Some(Act::SaveYt);
                    }
                    if item(ui, "Save Markers CSV (.csv)") {
                        act = Some(Act::SaveCsv);
                    }
                });
        });

    let outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p));
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    if let Some(a) = act {
        match a {
            Act::Seek(t) => {
                st.seek(t);
                st.timeline.chapters_menu = None;
            }
            Act::Delete(id) => {
                st.edit(|p| p.scene.markers.retain(|m| m.id != id));
            }
            Act::ClearAll => {
                st.edit(|p| p.scene.markers.clear());
                st.timeline.chapters_menu = None;
                st.show_toast("Cleared all markers");
            }
            Act::CopyYt | Act::SaveYt | Act::SaveCsv => {
                st.timeline.chapters_menu = None;
                if st.project.scene.markers.is_empty() {
                    st.show_toast("No markers yet — press M to add one");
                    return;
                }
                match a {
                    Act::CopyYt => {
                        let text = format_youtube_chapters(&st.project.scene.markers);
                        ctx.copy_text(text);
                        let n = st.project.scene.markers.len();
                        st.show_toast(format!("Copied {n} YouTube chapter{} to clipboard", if n == 1 { "" } else { "s" }));
                    }
                    Act::SaveYt => {
                        let text = format_youtube_chapters(&st.project.scene.markers);
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name(format!("{}-chapters.txt", st.project.name))
                            .add_filter("Text", &["txt"])
                            .save_file()
                        {
                            match std::fs::write(&path, text) {
                                Ok(()) => st.show_toast("Saved YouTube chapters"),
                                Err(e) => st.error = Some(format!("Could not save chapters: {e}")),
                            }
                        }
                    }
                    Act::SaveCsv => {
                        let csv = format_markers_csv(&st.project.scene.markers);
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name(format!("{}-markers.csv", st.project.name))
                            .add_filter("CSV", &["csv"])
                            .save_file()
                        {
                            match std::fs::write(&path, csv) {
                                Ok(()) => st.show_toast("Saved markers CSV"),
                                Err(e) => st.error = Some(format!("Could not save markers CSV: {e}")),
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    } else if outside || esc {
        st.timeline.chapters_menu = None;
    }
}

fn fmt_yt_timestamp(ms: f64, use_hours: bool) -> String {
    let total_sec = (ms.max(0.0) / 1000.0).floor() as u64;
    let h = total_sec / 3600;
    let m = (total_sec % 3600) / 60;
    let s = total_sec % 60;
    if use_hours {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_youtube_chapters(markers: &[TimelineMarker]) -> String {
    if markers.is_empty() {
        return String::new();
    }
    let mut sorted = markers.to_vec();
    sorted.sort_by(|a, b| a.time_ms.partial_cmp(&b.time_ms).unwrap_or(std::cmp::Ordering::Equal));
    let max_ms = sorted.last().map(|m| m.time_ms).unwrap_or(0.0);
    let use_hours = max_ms >= 3_600_000.0;
    let mut lines = Vec::with_capacity(sorted.len() + 1);
    if (sorted[0].time_ms.max(0.0) / 1000.0).floor() as u64 > 0 {
        lines.push(format!("{} Intro", fmt_yt_timestamp(0.0, use_hours)));
    }
    for m in &sorted {
        let lbl = m.label.trim();
        let lbl = if lbl.is_empty() { "Chapter" } else { lbl };
        lines.push(format!("{} {lbl}", fmt_yt_timestamp(m.time_ms, use_hours)));
    }
    lines.join("\n")
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub fn format_markers_csv(markers: &[TimelineMarker]) -> String {
    let mut sorted = markers.to_vec();
    sorted.sort_by(|a, b| a.time_ms.partial_cmp(&b.time_ms).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = String::from("timecode,time_ms,label,color\n");
    for m in &sorted {
        let ms = m.time_ms.max(0.0);
        let total_ms = ms.round() as u64;
        let sec = total_ms / 1000;
        let rem = total_ms % 1000;
        let tc = format!("{}:{:02}:{:02}.{:03}", sec / 3600, (sec % 3600) / 60, sec % 60, rem);
        out.push_str(&format!("{tc},{:.0},{},{}\n", ms, csv_escape(&m.label), csv_escape(&m.color)));
    }
    out
}

fn clip_context_menu(st: &mut EditorState, ctx: &egui::Context, recordings_dir: &std::path::Path) {
    let Some((clip_id, pos)) = st.timeline.ctx_menu.clone() else {
        return;
    };
    let Some(slice_idx) = st.project.scene.slices.iter().position(|s| s.id == clip_id) else {
        st.timeline.ctx_menu = None;
        return;
    };
    let can_delete = st.project.scene.slices.len() > 1;
    enum ClipMenuAct {
        Add(usize),
        Record(usize),
        Duplicate,
        Delete,
    }
    let mut action: Option<ClipMenuAct> = None;
    let area = egui::Area::new(egui::Id::new("tl-clip-ctx"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(PANEL_2)
                .stroke(Stroke::new(1.0, LINE_2))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(6))
                .shadow(egui::Shadow { offset: [0, 14], blur: 44, spread: 0, color: Color32::from_black_alpha(140) })
                .show(ui, |ui| {
                    ui.set_min_width(210.0);
                    ui.set_max_width(260.0);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    fn item(ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
                        if enabled && resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(6), RAISE);
                        }
                        let col = if enabled { TEXT } else { MUTED };
                        ui.painter().text(Pos2::new(r.min.x + 10.0, r.center().y), Align2::LEFT_CENTER, label, kit::font(13.0), col);
                        enabled && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    }
                    fn sep(ui: &mut egui::Ui) {
                        ui.add_space(4.0);
                        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                        ui.painter().rect_filled(r, 0.0, LINE_2);
                        ui.add_space(4.0);
                    }
                    if item(ui, "Insert video after…", true) {
                        action = Some(ClipMenuAct::Add(slice_idx + 1));
                    }
                    if item(ui, "Record new clip after", true) {
                        action = Some(ClipMenuAct::Record(slice_idx + 1));
                    }
                    sep(ui);
                    if item(ui, "Insert video before…", true) {
                        action = Some(ClipMenuAct::Add(slice_idx));
                    }
                    if item(ui, "Record new clip before", true) {
                        action = Some(ClipMenuAct::Record(slice_idx));
                    }
                    sep(ui);
                    if item(ui, "Duplicate clip", true) {
                        action = Some(ClipMenuAct::Duplicate);
                    }
                    if item(ui, "Delete clip", can_delete) {
                        action = Some(ClipMenuAct::Delete);
                    }
                });
        });

    let outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p));
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    if let Some(act) = action {
        st.timeline.ctx_menu = None;
        match act {
            ClipMenuAct::Add(idx) => {
                if let Some(path) = super::dialogs::pick_footage(recordings_dir) {
                    st.footage_request = Some(super::FootageRequest::Add { path, insert_at: Some(idx) });
                }
            }
            ClipMenuAct::Record(idx) => {
                st.footage_request = Some(super::FootageRequest::RecordMore { insert_at: Some(idx) });
            }
            ClipMenuAct::Duplicate => {
                st.select(Sel::Slice(clip_id));
                st.duplicate_selected();
            }
            ClipMenuAct::Delete => {
                st.select(Sel::Slice(clip_id));
                st.delete_selected();
            }
        }
    } else if outside || esc {
        st.timeline.ctx_menu = None;
    }
}

fn paint_waveform(clip: &egui::Painter, r: Rect, inner: Rect, peaks: &[f32], in_ms: f64, dur_ms: f64, file_ms: f64, height_frac: f32, color: Color32) {
    if peaks.is_empty() || r.width() <= 0.0 {
        return;
    }
    let total = peaks.len() as f64;
    let fd = if file_ms > 0.0 { file_ms } else { in_ms + dur_ms }.max(1.0);
    let (i0, i1) = (in_ms / fd * total, (in_ms + dur_ms) / fd * total);
    let mid = r.center().y;
    let mut x = r.min.x.max(inner.min.x - HANDLE_W).floor();
    let end = r.max.x.min(inner.max.x + HANDLE_W);
    while x < end {
        let f0 = (x - r.min.x) as f64 / r.width() as f64;
        let f1 = (x + 1.0 - r.min.x) as f64 / r.width() as f64;
        let a = (i0 + (i1 - i0) * f0).floor().max(0.0) as usize;
        let bb = ((i0 + (i1 - i0) * f1).floor() as usize).max(a + 1);
        let m = (a..bb.min(peaks.len())).map(|i| peaks[i]).fold(0.0f32, f32::max);
        let bar = (m * r.height() * height_frac).max(1.0);
        clip.rect_filled(Rect::from_min_max(Pos2::new(x, mid - bar / 2.0), Pos2::new(x + 1.0, mid + bar / 2.0)), 0.0, color);
        x += 1.0;
    }
}

fn paint_block(ui: &egui::Ui, p: &egui::Painter, b: &Block, r: Rect, dragging: bool) {
    let cr = CornerRadius::same(6);
    let mut fill = b.color;
    if b.disabled {
        fill = alpha(fill, 0.35);
    }
    if dragging {
        p.rect_filled(r.translate(Vec2::new(0.0, 8.0)).expand(2.0), CornerRadius::same(8), Color32::from_black_alpha(90));
        fill = alpha(fill, 0.88);
    }
    let jump = b.kind == Kind::Clip && b.disabled;
    if b.freeze || b.kind == Kind::Ramp || jump {
        // diagonal hatch
        let (c0, c1) = if jump { (Color32::from_rgb(0x24, 0x2c, 0x3b), Color32::from_rgb(0x2c, 0x35, 0x46)) } else if b.freeze { (Color32::from_rgb(0x5d, 0x6b, 0x82), Color32::from_rgb(0x4f, 0x5c, 0x72)) } else { (Color32::from_rgb(0xc9, 0x8a, 0x63), Color32::from_rgb(0xbe, 0x7d, 0x57)) };
        p.rect_filled(r, cr, c0);
        let clipped = p.with_clip_rect(r);
        let step = if b.freeze || jump { 16.0 } else { 20.0 };
        let mut x = r.min.x - r.height();
        while x < r.max.x {
            clipped.add(Shape::convex_polygon(
                vec![Pos2::new(x + step / 2.0, r.min.y), Pos2::new(x + step, r.min.y), Pos2::new(x + step - r.height(), r.max.y), Pos2::new(x + step / 2.0 - r.height(), r.max.y)],
                c1,
                Stroke::NONE,
            ));
            x += step;
        }
    } else {
        p.rect_filled(r, cr, fill);
    }
    let tiny = r.width() < 24.0;
    let clip = p.with_clip_rect(r);
    if !tiny {
        // trim handles
        if b.kind != Kind::Ramp {
            let hl = Rect::from_min_size(r.min, Vec2::new(HANDLE_W, r.height()));
            let hr = Rect::from_min_max(Pos2::new(r.max.x - HANDLE_W, r.min.y), r.max);
            clip.rect_filled(hl, CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, Color32::from_black_alpha(56));
            clip.rect_filled(hr, CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 }, Color32::from_black_alpha(56));
            let bar = if jump { Color32::from_rgb(0x7d, 0x8a, 0xa3) } else if b.kind == Kind::Clip { Color32::from_rgb(0x2d, 0x14, 0x05) } else if b.kind == Kind::Music { Color32::from_rgb(0x0b, 0x3a, 0x28) } else { Color32::from_white_alpha(235) };
            for h in [hl, hr] {
                clip.rect_filled(Rect::from_center_size(h.center(), Vec2::new(2.0, 14.0)), CornerRadius::same(2), bar);
            }
        }
        let inner = Rect::from_min_max(Pos2::new(r.min.x + HANDLE_W, r.min.y), Pos2::new(r.max.x - HANDLE_W, r.max.y));
        let ic = p.with_clip_rect(inner);
        let cx = r.center().x;
        if b.kind == Kind::Clip {
            if let Some((peaks, in_ms, dur_ms, file_ms)) = &b.wave {
                paint_waveform(&ic, r, inner, peaks, *in_ms, *dur_ms, *file_ms, 0.78, alpha(b.text, 0.28));
            }
        }
        if let Some(pill) = &b.pill {
            let w = kit::text_width(ui, pill, 11.0) + 18.0;
            let pr = Rect::from_center_size(r.center(), Vec2::new(w.max(34.0), 20.0));
            let bg = if b.kind == Kind::Clip || b.kind == Kind::Ramp { Color32::from_rgba_unmultiplied(45, 20, 5, 41) } else { Color32::from_black_alpha(77) };
            ic.rect_filled(pr, CornerRadius::same(10), bg);
            ic.text(pr.center(), Align2::CENTER_CENTER, pill, kit::font(11.0), b.text);
        } else if b.kind == Kind::Music {
            if let Some((peaks, in_ms, dur_ms, file_ms)) = &b.wave {
                paint_waveform(&clip, r, inner, peaks, *in_ms, *dur_ms, *file_ms, 0.9, Color32::from_white_alpha(191));
            }
            let mname = b.label.clone();
            let w = kit::text_width(ui, &mname, 11.0) + 12.0;
            let lr = Rect::from_min_size(Pos2::new(inner.min.x + 2.0, r.max.y - 3.0 - 17.0), Vec2::new(w.min(inner.width() - 4.0).max(10.0), 17.0));
            ic.rect_filled(lr, CornerRadius::same(4), Color32::from_black_alpha(82));
            ic.text(Pos2::new(lr.min.x + 6.0, lr.center().y), Align2::LEFT_CENTER, mname, kit::font(11.0), Color32::WHITE);
        } else if let Some(sub) = &b.sub {
            ic.text(Pos2::new(cx, r.center().y - 7.0), Align2::CENTER_CENTER, &b.label, kit::font(12.0), b.text);
            let sc = if jump { Color32::from_rgb(0x7d, 0x8a, 0xa3) } else if b.kind == Kind::Clip { Color32::from_rgba_unmultiplied(45, 20, 5, 178) } else { alpha(b.text, 0.85) };
            ic.text(Pos2::new(cx, r.center().y + 8.0), Align2::CENTER_CENTER, sub, kit::font(11.0), sc);
        } else {
            let size = if matches!(b.kind, Kind::Annot) { 11.5 } else { 12.0 };
            ic.text(r.center(), Align2::CENTER_CENTER, &b.label, kit::font(size), b.text);
        }
    }
    if b.sel {
        p.rect_stroke(r, cr, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
    }
}

/// Apply a finished drag.
fn commit(st: &mut EditorState, kind: Kind, id: &str, mode: Mode, group: bool, a0: f64, b0: f64, pv: &Preview) {
    let slices = st.project.scene.slices.clone();
    let dur = st.project.media.duration_ms;
    match kind {
        Kind::Zoom | Kind::Layout | Kind::Annot | Kind::Caption => {
            if group && mode == Mode::Move {
                let delta = ops::out_to_src(&slices, pv.a).0 - ops::out_to_src(&slices, a0).0;
                let ids = st.selected_ids();
                st.edit(|p| match kind {
                    Kind::Zoom => {
                        for r in p.scene.zooms.iter_mut().filter(|r| ids.contains(&r.id)) {
                            let len = r.source_end_ms - r.source_start_ms;
                            let s = (r.source_start_ms + delta).clamp(0.0, (dur - len).max(0.0));
                            r.source_start_ms = s;
                            r.source_end_ms = s + len;
                        }
                    }
                    Kind::Layout => {
                        for r in p.scene.camera_layouts.iter_mut().filter(|r| ids.contains(&r.id)) {
                            let len = r.source_end_ms - r.source_start_ms;
                            let s = (r.source_start_ms + delta).clamp(0.0, (dur - len).max(0.0));
                            r.source_start_ms = s;
                            r.source_end_ms = s + len;
                        }
                    }
                    Kind::Annot => {
                        for r in p.scene.annotations.iter_mut().filter(|r| ids.contains(&r.id)) {
                            let len = r.source_end_ms - r.source_start_ms;
                            let s = (r.source_start_ms + delta).clamp(0.0, (dur - len).max(0.0));
                            r.source_start_ms = s;
                            r.source_end_ms = s + len;
                        }
                    }
                    _ => {
                        for r in p.scene.subtitles.iter_mut().filter(|r| ids.contains(&r.id)) {
                            let len = r.source_end_ms - r.source_start_ms;
                            let s = (r.source_start_ms + delta).clamp(0.0, (dur - len).max(0.0));
                            r.source_start_ms = s;
                            r.source_end_ms = s + len;
                        }
                    }
                });
                return;
            }
            let ns = ops::out_to_src(&slices, pv.a).0;
            let ne = ops::out_to_src(&slices, pv.b).0;
            if group {
                st.select(match kind {
                    Kind::Zoom => Sel::Zoom(id.to_string()),
                    Kind::Layout => Sel::Layout(id.to_string()),
                    Kind::Annot => Sel::Annot(id.to_string()),
                    _ => Sel::Caption(id.to_string()),
                });
            }
            let id = id.to_string();
            let mut new_ids: Vec<String> = (0..8).map(|_| st.new_id("zoom")).collect();
            st.edit(|p| match kind {
                Kind::Zoom => {
                    let Some(i) = p.scene.zooms.iter().position(|z| z.id == id) else { return };
                    let z = p.scene.zooms[i].clone();
                    let spans = ops::spans_out(&slices, z.source_start_ms, z.source_end_ms);
                    if z.ease_in_ms == Some(1.0) {
                        p.scene.zooms[i].ease_in_ms = None;
                    }
                    if z.ease_out_ms == Some(1.0) {
                        p.scene.zooms[i].ease_out_ms = None;
                    }
                    if spans.len() <= 1 {
                        p.scene.zooms[i].source_start_ms = ns;
                        p.scene.zooms[i].source_end_ms = ne.max(ns + 100.0);
                        return;
                    }
                    // the region shows up in several places: detach the stretch that was dragged
                    let k = spans.iter().position(|sp| (sp[0] - a0).abs() < 2.0 && (sp[1] - b0).abs() < 2.0).unwrap_or(0);
                    let copies: Vec<ZoomRegion> = spans
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != k)
                        .map(|(_, sp)| {
                            let mut c = p.scene.zooms[i].clone();
                            c.id = new_ids.pop().unwrap_or_else(|| "zoom-x".into());
                            c.source_start_ms = sp[2];
                            c.source_end_ms = sp[3];
                            c
                        })
                        .collect();
                    p.scene.zooms[i].source_start_ms = ns;
                    p.scene.zooms[i].source_end_ms = ne.max(ns + 100.0);
                    for (n, c) in copies.into_iter().enumerate() {
                        p.scene.zooms.insert(i + 1 + n, c);
                    }
                }
                Kind::Layout => {
                    if let Some(x) = p.scene.camera_layouts.iter_mut().find(|x| x.id == id) {
                        x.source_start_ms = ns;
                        x.source_end_ms = ne.max(ns + 100.0);
                    }
                }
                Kind::Annot => {
                    if let Some(x) = p.scene.annotations.iter_mut().find(|x| x.id == id) {
                        x.source_start_ms = ns;
                        x.source_end_ms = ne.max(ns + 100.0);
                    }
                }
                _ => {
                    if let Some(x) = p.scene.subtitles.iter_mut().find(|x| x.id == id) {
                        x.source_start_ms = ns;
                        x.source_end_ms = ne.max(ns + 100.0);
                    }
                }
            });
        }
        Kind::Music => {
            if group && mode == Mode::Move {
                let delta_out = pv.a - a0;
                let ids = st.selected_music_ids();
                st.edit(|p| {
                    for c in p.scene.music_clips.iter_mut().filter(|c| ids.contains(&c.id)) {
                        c.offset_ms = (c.offset_ms + delta_out).max(0.0).round();
                    }
                });
                return;
            }
            if group {
                st.select(Sel::Music(id.to_string()));
            }
            if let Some(v) = pv.music {
                let id = id.to_string();
                st.edit(|p| {
                    if let Some(c) = p.scene.music_clips.iter_mut().find(|c| c.id == id) {
                        c.offset_ms = v.0.round();
                        c.in_ms = v.1.round();
                        c.dur_ms = v.2.round();
                    }
                });
            }
        }
        Kind::Clip => {
            let id = id.to_string();
            match mode {
                Mode::Move => {
                    if let Some(drop) = pv.drop {
                        st.edit(|p| {
                            if let Some(from) = p.scene.slices.iter().position(|x| x.id == id) {
                                if drop != from {
                                    let it = p.scene.slices.remove(from);
                                    p.scene.slices.insert(drop.min(p.scene.slices.len()), it);
                                }
                            }
                        });
                    }
                }
                Mode::Left | Mode::Right => {
                    let Some(s) = slices.iter().find(|s| s.id == id).cloned() else { return };
                    let scale = s.time_scale.max(1e-3);
                    let (ns, ne) = if mode == Mode::Left {
                        (s.source_end_ms - (b0 - pv.a) * scale, s.source_end_ms)
                    } else {
                        (s.source_start_ms, s.source_start_ms + (pv.b - a0) * scale)
                    };
                    st.edit(|p| {
                        let Some(i) = p.scene.slices.iter().position(|x| x.id == id) else { return };
                        let (old_s, old_e, dis) = (p.scene.slices[i].source_start_ms, p.scene.slices[i].source_end_ms, p.scene.slices[i].disabled);
                        // a jump cut's edge is shared with the clip beside it: that clip gives or takes the time
                        let joined = |o: &Slice, edge: f64, at_end: bool| (if at_end { o.source_end_ms } else { o.source_start_ms } - edge).abs() < 1.0 && o.disabled != dis && !o.freeze;
                        let (mut ns, mut ne) = (ns, ne);
                        let prev_joined = mode == Mode::Left && i > 0 && joined(&p.scene.slices[i - 1], old_s, true);
                        let next_joined = mode == Mode::Right && i + 1 < p.scene.slices.len() && joined(&p.scene.slices[i + 1], old_e, false);
                        if prev_joined {
                            ns = ns.max(p.scene.slices[i - 1].source_start_ms + 40.0);
                        }
                        if next_joined {
                            ne = ne.min(p.scene.slices[i + 1].source_end_ms - 40.0);
                        }
                        let before = p.scene.slices.clone();
                        let x = &mut p.scene.slices[i];
                        x.source_start_ms = ns.clamp(0.0, ne - 200.0);
                        x.source_end_ms = ne.clamp(x.source_start_ms + 200.0, dur);
                        let (new_s, new_e) = (x.source_start_ms, x.source_end_ms);
                        if prev_joined {
                            p.scene.slices[i - 1].source_end_ms = new_s;
                        }
                        if next_joined {
                            p.scene.slices[i + 1].source_start_ms = new_e;
                        }
                        super::ops::ripple_music(p, &before, &id);
                    });
                }
            }
        }
        Kind::Ramp => {}
    }
}

fn update_range_selection(ordered_ids: &[String], current: &[String], clicked_id: &str, shift: bool) -> Vec<String> {
    if shift && !current.is_empty() {
        if let (Some(i0), Some(i1)) = (ordered_ids.iter().position(|x| x == &current[0]), ordered_ids.iter().position(|x| x == clicked_id)) {
            let mut range: Vec<String> = ordered_ids[i0.min(i1)..=i0.max(i1)].to_vec();
            if i0 > i1 {
                range.reverse();
            }
            return range;
        }
    }
    let mut ids = current.to_vec();
    if let Some(p) = ids.iter().position(|x| x == clicked_id) {
        ids.remove(p);
    } else {
        ids.push(clicked_id.to_string());
    }
    ids
}

fn find_snap_target(val: f64, targets: &[f64], tol: f64) -> Option<f64> {
    targets
        .iter()
        .copied()
        .filter(|t| (*t - val).abs() <= tol)
        .min_by(|a, b| (a - val).abs().partial_cmp(&(b - val).abs()).unwrap_or(std::cmp::Ordering::Equal))
}

fn snap_move_range(raw_a: f64, width: f64, targets: &[f64], tol: f64) -> (f64, Option<f64>) {
    let raw_b = raw_a + width;
    match (find_snap_target(raw_a, targets, tol), find_snap_target(raw_b, targets, tol)) {
        (Some(ta), Some(tb)) => {
            if (ta - raw_a).abs() <= (tb - raw_b).abs() {
                (ta, Some(ta))
            } else {
                (tb - width, Some(tb))
            }
        }
        (Some(ta), None) => (ta, Some(ta)),
        (None, Some(tb)) => (tb - width, Some(tb)),
        (None, None) => (raw_a, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnetic_snap_picks_nearest_target_for_either_edge() {
        let targets = [0.0, 1000.0, 2500.0, 5000.0];
        // Leading edge near 1000 ms
        let (a, g) = snap_move_range(992.0, 400.0, &targets, 15.0);
        assert_eq!(a, 1000.0);
        assert_eq!(g, Some(1000.0));

        // Trailing edge near 2500 ms (2093 + 400 = 2493)
        let (a, g) = snap_move_range(2093.0, 400.0, &targets, 15.0);
        assert_eq!(a, 2100.0);
        assert_eq!(g, Some(2500.0));

        // Outside tolerance -> no snap
        let (a, g) = snap_move_range(1500.0, 400.0, &targets, 15.0);
        assert_eq!(a, 1500.0);
        assert_eq!(g, None);
    }

    #[test]
    fn range_selection_ctrl_toggle_and_shift_range() {
        let ordered: Vec<String> = ["a", "b", "c", "d", "e"].into_iter().map(String::from).collect();

        // Ctrl+click adds and removes individual items
        let sel = update_range_selection(&ordered, &["a".into()], "c", false);
        assert_eq!(sel, vec!["a", "c"]);
        let sel = update_range_selection(&ordered, &sel, "a", false);
        assert_eq!(sel, vec!["c"]);

        // Shift+click forward range selects inclusive slice
        let sel = update_range_selection(&ordered, &["b".into()], "d", true);
        assert_eq!(sel, vec!["b", "c", "d"]);

        // Shift+click backward from the same anchor ("b") reverses so anchor stays first
        let sel = update_range_selection(&ordered, &sel, "a", true);
        assert_eq!(sel, vec!["b", "a"]);

        // Re-expanding forward from the same anchor ("b") updates the range cleanly
        let sel = update_range_selection(&ordered, &sel, "e", true);
        assert_eq!(sel, vec!["b", "c", "d", "e"]);

        // Shift+click with no prior selection selects the clicked item
        let sel = update_range_selection(&ordered, &[], "c", true);
        assert_eq!(sel, vec!["c"]);
    }

    #[test]
    fn youtube_chapters_and_csv_formatting() {
        let markers = vec![
            TimelineMarker { id: "m2".into(), time_ms: 65_000.0, label: "Deep, \"Dive\"".into(), color: "#06b6d4".into() },
            TimelineMarker { id: "m1".into(), time_ms: 12_500.0, label: "Setup".into(), color: "#f59e0b".into() },
        ];
        let yt = format_youtube_chapters(&markers);
        assert_eq!(yt, "0:00 Intro\n0:12 Setup\n1:05 Deep, \"Dive\"");

        let csv = format_markers_csv(&markers);
        assert!(csv.starts_with("timecode,time_ms,label,color\n"));
        assert!(csv.contains("0:00:12.500,12500,Setup,#f59e0b\n"));
        assert!(csv.contains("0:01:05.000,65000,\"Deep, \"\"Dive\"\"\",#06b6d4\n"));
    }
}
