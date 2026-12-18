use super::*;
use crate::theme::*;
use crate::editor::{ops, Sel};
use screencraft_core::project::{CameraChromaKey, CameraColorConfig, CameraConfig, Point};

#[derive(Clone)]
enum Target {
    Whole,
    Layouts(Vec<String>),
}

fn edit_cam(st: &mut EditorState, target: &Target, key: &str, mut f: impl FnMut(&mut CameraConfig)) {
    let t = target.clone();
    st.edit_keyed(Some(key), |p| match t {
        Target::Whole => f(&mut p.config.camera),
        Target::Layouts(ids) => {
            let fallback = p.config.camera.clone();
            for l in p.scene.camera_layouts.iter_mut().filter(|l| ids.contains(&l.id)) {
                let s = l.settings.get_or_insert_with(|| fallback.clone());
                f(s);
            }
        }
    });
}

/// The bubble's settings: the project's own, or the private copy a layout block keeps.
fn bubble_controls(st: &mut EditorState, ui: &mut Ui, c: &CameraConfig, target: &Target, tag: &str) {
    let k = |n: &str| format!("{tag}{n}");
    let (t, mut v) = (target.clone(), c.clone());
    let _ = &mut v;
    macro_rules! tog {
        ($label:expr, $hint:expr, $get:expr, $set:expr) => {{
            let mut b = $get;
            if kit::toggle_row(ui, $label, $hint, &mut b) {
                edit_cam(st, &t, &k($label), |c| $set(c, b));
            }
        }};
    }
    macro_rules! sld {
        ($key:expr, $label:expr, $get:expr, $range:expr, $fmt:expr, $set:expr) => {{
            let mut x = $get;
            if kit::slider(ui, $label, &mut x, $range.0, $range.1, $range.2, $fmt) {
                edit_cam(st, &t, &k($key), |c| $set(c, x));
            }
        }};
    }
    tog!("Hide camera", None, c.hide, |c: &mut CameraConfig, b| c.hide = b);
    tog!("Mirror", None, c.mirror, |c: &mut CameraConfig, b| c.mirror = b);
    sld!("size", "Size", c.size_ratio, (0.1, 0.6, 0.01), pct, |c: &mut CameraConfig, x| c.size_ratio = x);
    sld!("round", "Roundness", c.corner_radius_ratio, (0.0, 0.5, 0.01), |v| format!("{}%", (v * 200.0).round()), |c: &mut CameraConfig, x| c.corner_radius_ratio = x);
    sld!("zs", "Scale while zoomed", c.zoomed_scale, (0.4, 1.0, 0.01), pct, |c: &mut CameraConfig, x| c.zoomed_scale = x);
    let ar = c.aspect_ratio;
    let ratios: [(f64, &str); 4] = [(1.0, "Square"), (4.0 / 3.0, "4:3"), (16.0 / 9.0, "16:9"), (3.0 / 4.0, "3:4")];
    let is_circle = (ar - 1.0).abs() < 0.05 && c.corner_radius_ratio >= 0.48;
    let mut cur_i = if is_circle {
        0
    } else {
        let cur = ratios.iter().map(|s| s.0).min_by(|a, b| (a - ar).abs().partial_cmp(&(b - ar).abs()).unwrap_or(std::cmp::Ordering::Equal)).unwrap();
        1 + ratios.iter().position(|s| s.0 == cur).unwrap()
    };
    let opts: Vec<(usize, &str)> = std::iter::once((0, "Circle")).chain(ratios.iter().enumerate().map(|(i, s)| (i + 1, s.1))).collect();
    if kit::segmented(ui, Some("Shape"), &opts, &mut cur_i) {
        if cur_i == 0 {
            edit_cam(st, &t, &k("shape"), |c| {
                c.aspect_ratio = 1.0;
                c.corner_radius_ratio = 0.5;
            });
        } else {
            let new_ar = ratios[cur_i - 1].0;
            edit_cam(st, &t, &k("shape"), |c| {
                c.aspect_ratio = new_ar;
                if cur_i == 1 && c.corner_radius_ratio >= 0.48 {
                    c.corner_radius_ratio = 0.25;
                }
            });
        }
    }
    if let Some((x, y)) = kit::pos_grid(ui, "Position", (c.position.x, c.position.y)) {
        edit_cam(st, &t, &k("pos"), |c| c.position = Point { x, y });
    }
    kit::hint(ui, "Drag or resize the camera directly on the preview (hold Alt for free placement).");
    tog!("Flush to the frame edge", Some("Ignore the padding and sit right on the edge of the video."), c.edge_flush, |c: &mut CameraConfig, b| c.edge_flush = b);
    if !c.edge_flush {
        sld!("pad", "Padding", c.padding_ratio, (0.0, 2.0, 0.05), |v| format!("{}", (v * 100.0).round() / 100.0), |c: &mut CameraConfig, x| c.padding_ratio = x);
    }
    tog!("Shadow", None, c.shadow, |c: &mut CameraConfig, b| c.shadow = b);
    if c.shadow {
        sld!("sh-int", "Shadow strength", c.shadow_intensity, (0.0, 1.0, 0.05), pct, |c: &mut CameraConfig, x| c.shadow_intensity = x);
    }
    tog!("Border", None, c.border, |c: &mut CameraConfig, b| c.border = b);
    if c.border {
        let mut hex = if c.border_color.is_empty() { "#ffffff".to_string() } else { c.border_color.clone() };
        if kit::color_row(ui, "Border color", &mut hex) {
            edit_cam(st, &t, &k("bcol"), |c| c.border_color = hex.clone());
        }
    }
    ui.add_space(10.0);
    eframe::egui::CollapsingHeader::new(eframe::egui::RichText::new("Color Correction").size(13.0).color(TEXT))
        .id_salt(k("color-corr"))
        .default_open(false)
        .show(ui, |ui| {
            let signed_pct = |v: f64| {
                let p = (v * 100.0).round() as i32;
                if p > 0 { format!("+{p}%") } else { format!("{p}%") }
            };
            macro_rules! csld {
                ($key:expr, $label:expr, $get:expr, $range:expr, $fmt:expr, $set:expr) => {{
                    let mut x = $get as f64;
                    if kit::slider_default(ui, $label, &mut x, $range.0, $range.1, $range.2, Some(0.0), $fmt) {
                        edit_cam(st, &t, &k($key), |c| $set(&mut c.color, x as f32));
                    }
                }};
            }
            csld!("cc-exp", "Exposure", c.color.exposure, (-2.0, 2.0, 0.05), |v| format!("{v:+.2} EV"), |cc: &mut CameraColorConfig, x| cc.exposure = x);
            csld!("cc-con", "Contrast", c.color.contrast, (-1.0, 1.0, 0.02), signed_pct, |cc: &mut CameraColorConfig, x| cc.contrast = x);
            csld!("cc-tmp", "Temperature", c.color.temperature, (-1.0, 1.0, 0.02), signed_pct, |cc: &mut CameraColorConfig, x| cc.temperature = x);
            csld!("cc-tnt", "Tint", c.color.tint, (-1.0, 1.0, 0.02), signed_pct, |cc: &mut CameraColorConfig, x| cc.tint = x);
            csld!("cc-sat", "Saturation", c.color.saturation, (-1.0, 1.0, 0.02), signed_pct, |cc: &mut CameraColorConfig, x| cc.saturation = x);
            csld!("cc-shp", "Sharpen", c.color.sharpen, (0.0, 1.0, 0.02), pct, |cc: &mut CameraColorConfig, x| cc.sharpen = x);
            csld!("cc-vig", "Vignette", c.color.vignette, (0.0, 1.0, 0.02), pct, |cc: &mut CameraColorConfig, x| cc.vignette = x);
            ui.add_space(4.0);
            if kit::btn_line(ui, "Reset", false).clicked() {
                edit_cam(st, &t, &k("cc-reset"), |c| c.color = CameraColorConfig::default());
            }
        });
    ui.add_space(6.0);
    eframe::egui::CollapsingHeader::new(eframe::egui::RichText::new("Chroma Key").size(13.0).color(TEXT))
        .id_salt(k("chroma-key"))
        .default_open(false)
        .show(ui, |ui| {
            let ck = &c.chroma_key;
            let mut enabled = ck.enabled;
            if kit::toggle_row(ui, "Enable chroma key", None, &mut enabled) {
                edit_cam(st, &t, &k("ck-en"), |c| c.chroma_key.enabled = enabled);
            }
            ui.horizontal(|ui| {
                let green_on = ck.color.eq_ignore_ascii_case("#00b140");
                let blue_on = ck.color.eq_ignore_ascii_case("#0047bb");
                if kit::pill(ui, None, "Green", green_on, true, false, None).clicked() {
                    edit_cam(st, &t, &k("ck-col"), |c| c.chroma_key.color = "#00b140".into());
                }
                if kit::pill(ui, None, "Blue", blue_on, true, false, None).clicked() {
                    edit_cam(st, &t, &k("ck-col"), |c| c.chroma_key.color = "#0047bb".into());
                }
            });
            let mut hex = if ck.color.is_empty() { "#00b140".to_string() } else { ck.color.clone() };
            if kit::color_row(ui, "Key color", &mut hex) {
                edit_cam(st, &t, &k("ck-col"), |c| c.chroma_key.color = hex.clone());
            }
            let def = CameraChromaKey::default();
            macro_rules! cksld {
                ($key:expr, $label:expr, $get:expr, $range:expr, $default:expr, $set:expr) => {{
                    let mut x = $get as f64;
                    if kit::slider_default(ui, $label, &mut x, $range.0, $range.1, $range.2, Some($default as f64), pct) {
                        edit_cam(st, &t, &k($key), |c| $set(&mut c.chroma_key, x as f32));
                    }
                }};
            }
            cksld!("ck-sim", "Similarity", ck.similarity, (0.05, 0.80, 0.01), def.similarity, |ck: &mut CameraChromaKey, x| ck.similarity = x);
            cksld!("ck-sm", "Smoothness", ck.smoothness, (0.01, 0.40, 0.01), def.smoothness, |ck: &mut CameraChromaKey, x| ck.smoothness = x);
            cksld!("ck-sp", "Spill", ck.spill, (0.0, 1.0, 0.02), def.spill, |ck: &mut CameraChromaKey, x| ck.spill = x);
            ui.add_space(4.0);
            if kit::btn_line(ui, "Reset", false).clicked() {
                edit_cam(st, &t, &k("ck-reset"), |c| c.chroma_key = CameraChromaKey::default());
            }
        });
}

pub fn show(st: &mut EditorState, ui: &mut Ui) {
    kit::h3(ui, "Camera", true);
    if st.project.media.camera_only {
        note(
            ui,
            "This is a webcam-only recording — your camera is the main video track. Use Appearance, Crop, Zoom, Captions, and Pace to style and edit it.",
        );
        return;
    }
    if st.project.media.camera.is_none() {
        note(ui, "This recording has no camera track. Enable a camera in the recorder toolbar before recording.");
        return;
    }
    let base = st.project.config.camera.clone();
    let blocks = st.project.scene.camera_layouts.clone();
    let lay = if let Sel::Layout(id) = &st.sel { blocks.iter().find(|l| &l.id == id).cloned() } else { None };

    let add_tiles = |st: &mut EditorState, ui: &mut Ui, title: &str, intro: &str| {
        kit::h3_help(ui, title, false, intro);
        ui.add_space(4.0);
        let kinds = ["bubble", "side-right", "side-left", "camera", "large", "hidden"];
        let mut pick = None;
        kit::grid(ui, 2, kinds.len(), 6.0, 34.0, |ui, i, cell| {
            let resp = kit::cell_response(ui, cell, ("addlay", i));
            let hov = resp.hovered();
            ui.painter().rect_filled(cell, eframe::egui::CornerRadius::same(8), if hov { RAISE } else { PANEL_2 });
            ui.painter().rect_stroke(cell, eframe::egui::CornerRadius::same(8), eframe::egui::Stroke::new(1.0, if hov { ACCENT_2 } else { LINE_2 }), eframe::egui::StrokeKind::Inside);
            ui.painter().text(cell.center(), eframe::egui::Align2::CENTER_CENTER, ops::layout_name(kinds[i]), kit::font(11.0), if hov { eframe::egui::Color32::WHITE } else { eframe::egui::Color32::from_rgb(0xcd, 0xd6, 0xe8) });
            if resp.clicked() {
                pick = Some(kinds[i]);
            }
        });
        if let Some(k) = pick {
            st.add_layout(k);
        }
    };

    if let Some(l) = lay {
        let ids = st.selected_layout_ids();
        let n = ids.len();
        // every block keeps its own settings; a block that has none yet starts from the project's
        let settings = match l.settings.clone() {
            Some(s) => s,
            None => {
                let id = l.id.clone();
                let b = base.clone();
                if let Some(x) = st.project.scene.camera_layouts.iter_mut().find(|x| x.id == id) {
                    x.settings = Some(b.clone());
                }
                st.touch();
                b
            }
        };
        let title = if n > 1 { format!("Camera blocks · {n} selected") } else { "Camera block".to_string() };
        let help = if n > 1 {
            "Showing the first block’s settings. Changing a control applies it to all selected blocks. Ctrl-click to toggle, Shift-click for a range, or Ctrl+A to select all."
        } else {
            "Drag the purple block on the Camera track to move it, its ends to trim. Ctrl-click to toggle, Shift-click for a range, or Ctrl+A to select all."
        };
        kit::h3_help(ui, &title, false, help);
        let names: Vec<(String, &str)> = ops::LAYOUT_NAMES.iter().map(|(a, b)| (a.to_string(), *b)).collect();
        let mut cur = l.layout.clone();
        if kit::segmented(ui, Some("Layout"), &names, &mut cur) {
            let ids2 = ids.clone();
            st.edit(|p| {
                for x in p.scene.camera_layouts.iter_mut().filter(|x| ids2.contains(&x.id)) {
                    x.layout = cur.clone();
                }
            });
        }
        kit::h3(ui, if n > 1 { "Selected blocks' camera" } else { "This block's camera" }, false);
        bubble_controls(st, ui, &settings, &Target::Layouts(ids.clone()), &format!("blk-{}-", l.id));
        if n < blocks.len() && kit::btn_line(ui, "Select all camera blocks", false).clicked() {
            st.select_all_layouts();
        }
        if n > 1 && kit::btn_line(ui, "Clear selection", false).clicked() {
            st.select(Sel::None);
        }
        let rm_label = if n > 1 { format!("Remove {n} blocks") } else { "Remove this block".to_string() };
        if kit::btn_line(ui, &rm_label, true).clicked() {
            st.delete_selected();
        }
        return;
    }
    if !blocks.is_empty() {
        note(ui, "Select a purple camera block to edit.");
        add_tiles(st, ui, "Add a block", "Adds a block at the playhead on the Camera track.");
        return;
    }
    // no blocks: these are the settings for the whole video
    kit::h3(ui, "Whole video", false);
    bubble_controls(st, ui, &base, &Target::Whole, "cam-");
    add_tiles(
        st,
        ui,
        "Change it over time",
        "Show the camera differently for part of the video. Adds a block at the playhead on the Camera track; every block gets its own settings.",
    );
}
