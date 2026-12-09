//! Timeline interchange exports (OpenTimelineIO and FCPXML 1.10).

use crate::project::{MediaSegment, Project, TimelineMarker};
use crate::timeline::display_to_effective;
use serde_json::{json, Value};

fn output_fps(project: &Project) -> u32 {
    if project.config.output.fps > 0 {
        project.config.output.fps
    } else {
        30
    }
}

fn rational_time(ms: f64, fps: f64) -> Value {
    let frames = (ms.max(0.0) / 1000.0) * fps;
    let rounded = (frames * 1_000_000.0).round() / 1_000_000.0;
    json!({
        "OTIO_SCHEMA": "RationalTime.1",
        "value": rounded,
        "rate": fps,
    })
}

fn time_range(start_ms: f64, duration_ms: f64, fps: f64) -> Value {
    json!({
        "OTIO_SCHEMA": "TimeRange.1",
        "start_time": rational_time(start_ms, fps),
        "duration": rational_time(duration_ms, fps),
    })
}

fn otio_marker_color(hex: &str) -> &'static str {
    match hex.trim().to_ascii_lowercase().as_str() {
        "#06b6d4" => "CYAN",
        "#22c55e" => "GREEN",
        "#f43f5e" => "RED",
        "#8b5cf6" => "PURPLE",
        "#f59e0b" => "ORANGE",
        _ => "ORANGE",
    }
}

fn segment_for_source<'a>(segments: &'a [MediaSegment], source_start_ms: f64) -> (usize, &'a MediaSegment) {
    for (idx, seg) in segments.iter().enumerate() {
        if source_start_ms >= seg.offset_ms && source_start_ms < seg.offset_ms + seg.duration_ms {
            return (idx, seg);
        }
    }
    (0, &segments[0])
}

fn sorted_markers(project: &Project) -> Vec<(f64, &TimelineMarker)> {
    let mut out: Vec<(f64, &TimelineMarker)> = project
        .scene
        .markers
        .iter()
        .map(|m| (display_to_effective(&project.scene.slices, m.time_ms), m))
        .collect();
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// Export the project's effective timeline as an OpenTimelineIO (`.otio`) JSON string.
pub fn export_otio(project: &Project) -> String {
    let fps = output_fps(project) as f64;
    let eff = project.effective();
    let segments = project.media.resolved_segments();

    let video_clips: Vec<Value> = eff
        .scene
        .slices
        .iter()
        .map(|s| {
            let src_dur_ms = (s.source_end_ms - s.source_start_ms).max(0.0);
            let (_, seg) = segment_for_source(&segments, s.source_start_ms);
            let seg_start_ms = (s.source_start_ms - seg.offset_ms).max(0.0);
            let mut effects = Vec::new();
            if (s.time_scale - 1.0).abs() > 1e-6 {
                effects.push(json!({
                    "OTIO_SCHEMA": "LinearTimeWarp.1",
                    "name": "Speed",
                    "effect_name": "LinearTimeWarp",
                    "time_scalar": s.time_scale,
                }));
            }
            json!({
                "OTIO_SCHEMA": "Clip.1",
                "name": s.id,
                "source_range": time_range(seg_start_ms, src_dur_ms, fps),
                "effects": effects,
                "media_reference": {
                    "OTIO_SCHEMA": "ExternalReference.1",
                    "target_url": seg.screen,
                    "available_range": time_range(0.0, seg.duration_ms.max(src_dur_ms), fps),
                },
            })
        })
        .collect();

    let markers: Vec<Value> = sorted_markers(project)
        .into_iter()
        .map(|(eff_ms, m)| {
            json!({
                "OTIO_SCHEMA": "Marker.2",
                "name": m.label,
                "color": otio_marker_color(&m.color),
                "marked_range": time_range(eff_ms, 0.0, fps),
                "metadata": {
                    "id": m.id,
                    "color": m.color,
                },
            })
        })
        .collect();

    let mut music_sorted = eff.scene.music_clips.clone();
    music_sorted.sort_by(|a, b| a.offset_ms.partial_cmp(&b.offset_ms).unwrap_or(std::cmp::Ordering::Equal));
    let mut audio_children: Vec<Value> = Vec::new();
    let mut cursor_ms = 0.0;
    for mc in &music_sorted {
        if mc.offset_ms > cursor_ms + 0.5 {
            audio_children.push(json!({
                "OTIO_SCHEMA": "Gap.1",
                "name": "Gap",
                "source_range": time_range(0.0, mc.offset_ms - cursor_ms, fps),
            }));
        }
        let name = if mc.name.is_empty() { mc.file.as_str() } else { mc.name.as_str() };
        audio_children.push(json!({
            "OTIO_SCHEMA": "Clip.1",
            "name": name,
            "source_range": time_range(mc.in_ms.max(0.0), mc.dur_ms.max(0.0), fps),
            "media_reference": {
                "OTIO_SCHEMA": "ExternalReference.1",
                "target_url": mc.file,
                "available_range": time_range(0.0, mc.file_dur_ms.max(mc.in_ms + mc.dur_ms), fps),
            },
        }));
        cursor_ms = (mc.offset_ms + mc.dur_ms).max(cursor_ms);
    }

    let video_track = json!({
        "OTIO_SCHEMA": "Track.1",
        "name": "Video 1",
        "kind": "Video",
        "children": video_clips,
        "markers": markers,
    });

    let audio_track = json!({
        "OTIO_SCHEMA": "Track.1",
        "name": "Audio 1",
        "kind": "Audio",
        "children": audio_children,
    });

    let timeline = json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": project.name,
        "global_start_time": rational_time(0.0, fps),
        "tracks": {
            "OTIO_SCHEMA": "Stack.1",
            "name": "tracks",
            "children": [video_track, audio_track],
        },
    });

    serde_json::to_string_pretty(&timeline).unwrap_or_else(|_| timeline.to_string())
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn fcpxml_time(ms: f64) -> String {
    let ms_i = ms.max(0.0).round() as u64;
    if ms_i == 0 {
        "0s".to_string()
    } else if ms_i % 1000 == 0 {
        format!("{}s", ms_i / 1000)
    } else {
        format!("{ms_i}/1000s")
    }
}

/// Export the project's effective timeline as Final Cut Pro XML 1.10 (`.fcpxml`).
pub fn export_fcpxml(project: &Project) -> String {
    use std::fmt::Write;

    let fps = output_fps(project);
    let eff = project.effective();
    let segments = project.media.resolved_segments();
    let width = project.media.width.max(1);
    let height = project.media.height.max(1);

    let mut out = String::with_capacity(2048);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE fcpxml><fcpxml version=\"1.10\">\n");
    out.push_str("  <resources>\n");
    let _ = writeln!(
        out,
        "    <format id=\"r1\" name=\"FFVideoFormat{}p{fps}\" frameDuration=\"1/{fps}s\" width=\"{width}\" height=\"{height}\"/>",
        height
    );

    let mut next_res_id = 2usize;
    let mut seg_res_ids: Vec<String> = Vec::with_capacity(segments.len());
    for seg in &segments {
        let rid = format!("r{next_res_id}");
        next_res_id += 1;
        let has_audio = if seg.system_track.is_some()
            || seg.mic_track.is_some()
            || project.media.has_system_audio
            || project.media.has_microphone
        {
            "1"
        } else {
            "0"
        };
        let _ = writeln!(
            out,
            "    <asset id=\"{rid}\" name=\"{}\" src=\"{}\" start=\"0s\" duration=\"{}\" hasVideo=\"1\" format=\"r1\" hasAudio=\"{has_audio}\"/>",
            xml_escape(&seg.screen),
            xml_escape(&seg.screen),
            fcpxml_time(seg.duration_ms.max(0.0)),
        );
        seg_res_ids.push(rid);
    }

    let mut music_sorted = eff.scene.music_clips.clone();
    music_sorted.sort_by(|a, b| a.offset_ms.partial_cmp(&b.offset_ms).unwrap_or(std::cmp::Ordering::Equal));
    let mut music_res_ids: Vec<String> = Vec::with_capacity(music_sorted.len());
    for mc in &music_sorted {
        let rid = format!("r{next_res_id}");
        next_res_id += 1;
        let name = if mc.name.is_empty() { &mc.file } else { &mc.name };
        let _ = writeln!(
            out,
            "    <asset id=\"{rid}\" name=\"{}\" src=\"{}\" start=\"0s\" duration=\"{}\" hasVideo=\"0\" hasAudio=\"1\"/>",
            xml_escape(name),
            xml_escape(&mc.file),
            fcpxml_time(mc.file_dur_ms.max(mc.in_ms + mc.dur_ms)),
        );
        music_res_ids.push(rid);
    }
    out.push_str("  </resources>\n");

    let total_out_ms: f64 = eff
        .scene
        .slices
        .iter()
        .map(|s| (s.source_end_ms - s.source_start_ms).max(0.0) / s.time_scale.max(1e-3))
        .sum();
    let markers = sorted_markers(project);

    out.push_str("  <library>\n");
    out.push_str("    <event name=\"ScreenCraft\">\n");
    let _ = writeln!(out, "      <project name=\"{}\">", xml_escape(&project.name));
    let _ = writeln!(
        out,
        "        <sequence format=\"r1\" duration=\"{}\" tcStart=\"0s\" tcFormat=\"NDF\">",
        fcpxml_time(total_out_ms),
    );
    out.push_str("          <spine>\n");

    let mut acc_out_ms = 0.0;
    let slice_count = eff.scene.slices.len();
    for (idx, s) in eff.scene.slices.iter().enumerate() {
        let out_dur_ms = (s.source_end_ms - s.source_start_ms).max(0.0) / s.time_scale.max(1e-3);
        let (seg_idx, seg) = segment_for_source(&segments, s.source_start_ms);
        let rid = &seg_res_ids[seg_idx];
        let seg_start_ms = (s.source_start_ms - seg.offset_ms).max(0.0);
        let clip_end_out_ms = acc_out_ms + out_dur_ms;
        let is_last = idx + 1 == slice_count;

        let clip_markers: Vec<(f64, &TimelineMarker)> = markers
            .iter()
            .copied()
            .filter(|(t, _)| *t >= acc_out_ms - 0.5 && (*t < clip_end_out_ms - 0.5 || is_last))
            .collect();
        let attach_music = idx == 0 && !music_sorted.is_empty();

        let _ = write!(
            out,
            "            <asset-clip ref=\"{rid}\" offset=\"{}\" name=\"{}\" start=\"{}\" duration=\"{}\"",
            fcpxml_time(acc_out_ms),
            xml_escape(&s.id),
            fcpxml_time(seg_start_ms),
            fcpxml_time(out_dur_ms),
        );
        if clip_markers.is_empty() && !attach_music {
            out.push_str("/>\n");
        } else {
            out.push_str(">\n");
            for (t_ms, m) in clip_markers {
                let rel_ms = (t_ms - acc_out_ms).max(0.0) * s.time_scale.max(1e-3);
                let _ = writeln!(
                    out,
                    "              <marker start=\"{}\" duration=\"1/{fps}s\" value=\"{}\"/>",
                    fcpxml_time(seg_start_ms + rel_ms),
                    xml_escape(&m.label),
                );
            }
            if attach_music {
                for (mc, mrid) in music_sorted.iter().zip(&music_res_ids) {
                    let mname = if mc.name.is_empty() { &mc.file } else { &mc.name };
                    let _ = writeln!(
                        out,
                        "              <asset-clip ref=\"{mrid}\" lane=\"-1\" offset=\"{}\" name=\"{}\" start=\"{}\" duration=\"{}\" role=\"music\"/>",
                        fcpxml_time(mc.offset_ms),
                        xml_escape(mname),
                        fcpxml_time(mc.in_ms),
                        fcpxml_time(mc.dur_ms),
                    );
                }
            }
            out.push_str("            </asset-clip>\n");
        }
        acc_out_ms = clip_end_out_ms;
    }

    out.push_str("          </spine>\n");
    out.push_str("        </sequence>\n");
    out.push_str("      </project>\n");
    out.push_str("    </event>\n");
    out.push_str("  </library>\n");
    out.push_str("</fcpxml>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Media, MusicClip, Slice, TimelineMarker};

    fn sample_project() -> Project {
        let mut p = Project::from_recording(
            "Demo & <Test>",
            Media {
                screen: "screen.mp4".into(),
                duration_ms: 10_000.0,
                width: 1920,
                height: 1080,
                has_system_audio: true,
                ..Default::default()
            },
        );
        p.config.output.fps = 60;
        p.scene.slices = vec![
            Slice { id: "s1".into(), source_start_ms: 0.0, source_end_ms: 4000.0, ..Default::default() },
            Slice { id: "cut".into(), source_start_ms: 4000.0, source_end_ms: 6000.0, disabled: true, ..Default::default() },
            Slice { id: "s2".into(), source_start_ms: 6000.0, source_end_ms: 10_000.0, ..Default::default() },
        ];
        p.scene.markers = vec![
            TimelineMarker { id: "m1".into(), time_ms: 1500.0, label: "Intro & \"Setup\"".into(), color: "#f59e0b".into() },
            TimelineMarker { id: "m2".into(), time_ms: 7000.0, label: "Part <2>".into(), color: "#06b6d4".into() },
        ];
        p.scene.music_clips = vec![MusicClip {
            id: "mu1".into(),
            file: "music/track.mp3".into(),
            name: "BG Track".into(),
            offset_ms: 1000.0,
            in_ms: 500.0,
            dur_ms: 5000.0,
            file_dur_ms: 20_000.0,
            ..Default::default()
        }];
        p
    }

    #[test]
    fn otio_exports_valid_json_with_slices_markers_and_music() {
        let p = sample_project();
        let out = export_otio(&p);
        let v: Value = serde_json::from_str(&out).expect("valid OTIO JSON");
        assert_eq!(v["OTIO_SCHEMA"], "Timeline.1");
        assert_eq!(v["tracks"]["OTIO_SCHEMA"], "Stack.1");

        let tracks = v["tracks"]["children"].as_array().unwrap();
        assert_eq!(tracks.len(), 2);

        let video = &tracks[0];
        assert_eq!(video["OTIO_SCHEMA"], "Track.1");
        assert_eq!(video["kind"], "Video");
        let clips = video["children"].as_array().unwrap();
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0]["name"], "s1");
        assert_eq!(clips[0]["source_range"]["duration"]["value"], 240.0);
        assert_eq!(clips[0]["source_range"]["duration"]["rate"], 60.0);
        assert_eq!(clips[1]["name"], "s2");
        assert_eq!(clips[1]["source_range"]["start_time"]["value"], 360.0);

        let markers = video["markers"].as_array().unwrap();
        assert_eq!(markers.len(), 2);
        assert_eq!(markers[0]["OTIO_SCHEMA"], "Marker.2");
        assert_eq!(markers[0]["name"], "Intro & \"Setup\"");
        assert_eq!(markers[0]["color"], "ORANGE");
        assert_eq!(markers[0]["marked_range"]["start_time"]["value"], 90.0);
        // Marker at display 7000ms maps to effective 5000ms (2000ms jump cut removed) -> 300 frames @ 60fps
        assert_eq!(markers[1]["color"], "CYAN");
        assert_eq!(markers[1]["marked_range"]["start_time"]["value"], 300.0);

        let audio = &tracks[1];
        assert_eq!(audio["kind"], "Audio");
        let ach = audio["children"].as_array().unwrap();
        assert_eq!(ach.len(), 2); // Gap + Music Clip
        assert_eq!(ach[0]["OTIO_SCHEMA"], "Gap.1");
        assert_eq!(ach[1]["OTIO_SCHEMA"], "Clip.1");
        assert_eq!(ach[1]["name"], "BG Track");
    }

    #[test]
    fn fcpxml_exports_valid_xml_with_escaped_labels_and_markers() {
        let p = sample_project();
        let xml = export_fcpxml(&p);
        assert!(xml.contains("<!DOCTYPE fcpxml><fcpxml version=\"1.10\">"));
        assert!(xml.contains("<resources>"));
        assert!(xml.contains("<library>"));
        assert!(xml.contains("<event name=\"ScreenCraft\">"));
        assert!(xml.contains("<project name=\"Demo &amp; &lt;Test&gt;\">"));
        assert!(xml.contains("<sequence format=\"r1\" duration=\"8s\""));
        assert!(xml.contains("<spine>"));
        assert!(xml.contains("<asset-clip ref=\"r2\" offset=\"0s\" name=\"s1\" start=\"0s\" duration=\"4s\""));
        assert!(xml.contains("<asset-clip ref=\"r2\" offset=\"4s\" name=\"s2\" start=\"6s\" duration=\"4s\""));
        assert!(xml.contains("<marker start=\"1500/1000s\" duration=\"1/60s\" value=\"Intro &amp; &quot;Setup&quot;\"/>"));
        assert!(xml.contains("<marker start=\"7s\" duration=\"1/60s\" value=\"Part &lt;2&gt;\"/>"));
        assert!(xml.contains("lane=\"-1\""));
    }
}
