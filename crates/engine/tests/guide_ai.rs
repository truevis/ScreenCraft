//! Mock OpenRouter / OpenAI-compatible HTTP server tests for live Markdown guide enrichment.

use screencraft_capture::input::LiveInputEvent;
use screencraft_core::input::Button;
use screencraft_core::project::Rect;
use screencraft_engine::{GuideAiOptions, GuideMsg, GuideOptions, GuideWriter};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "screencraft-guide-ai-{name}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn spawn_mock_server(
    status_line: &'static str,
    response_body: String,
    delay: Duration,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_bg = seen.clone();

    thread::spawn(move || {
        for stream in listener.incoming().take(1) {
            let Ok(mut s) = stream else { break };
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut content_len = 0usize;
            let mut header_end = None;
            loop {
                match s.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let hdr = String::from_utf8_lossy(&buf[..pos]);
                                for line in hdr.lines() {
                                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if buf.len() >= end + content_len {
                                break;
                            }
                        }
                    }
                }
            }
            seen_bg.lock().unwrap().push(String::from_utf8_lossy(&buf).into_owned());
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });

    (format!("http://{addr}/v1"), seen)
}

#[test]
fn context_only_mode_updates_markdown_without_images() {
    let body = r#"{"choices":[{"message":{"content":"Click the Export button to save"}}]}"#.to_string();
    let (base_url, seen) = spawn_mock_server("200 OK", body, Duration::ZERO);
    let dir = temp_dir("context");
    let zero = Instant::now();

    let writer = GuideWriter::start(
        GuideOptions {
            output_dir: dir.clone(),
            annotate_clicks: true,
            zoom_crop: false,
            ai: Some(GuideAiOptions {
                api_key: "sk-test-secret".into(),
                base_url,
                model: "google/gemini-helium".into(),
                vision: false,
                language: "English".into(),
            }),
        },
        "AI Demo".into(),
        Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
        zero,
    )
    .unwrap();
    writer.try_send(GuideMsg::Frame { width: 64, height: 64, bgra: vec![50u8; 64 * 64 * 4] });
    writer.try_send(GuideMsg::Input(LiveInputEvent::Click {
        at: zero + Duration::from_millis(200),
        x: 32.0,
        y: 32.0,
        button: Button::Left,
    }));
    writer.finish(1000.0);

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(!reqs[0].contains("data:image/png;base64,"));
    assert!(reqs[0].contains("google/gemini-helium"));

    let md = std::fs::read_to_string(dir.join("guide.md")).unwrap();
    assert!(md.contains("Click the Export button to save"), "got md:\n{md}");
    assert!(!md.contains("sk-test-secret"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn vision_mode_includes_base64_image_crop() {
    let body = r#"{"choices":[{"message":{"content":"Select the highlighted area"}}]}"#.to_string();
    let (base_url, seen) = spawn_mock_server("200 OK", body, Duration::ZERO);
    let dir = temp_dir("vision");
    let zero = Instant::now();

    let writer = GuideWriter::start(
        GuideOptions {
            output_dir: dir.clone(),
            annotate_clicks: true,
            zoom_crop: false,
            ai: Some(GuideAiOptions {
                api_key: "sk-test-vision".into(),
                base_url,
                model: "google/gemini-helium".into(),
                vision: true,
                language: "English".into(),
            }),
        },
        "Vision Demo".into(),
        Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
        zero,
    )
    .unwrap();
    writer.try_send(GuideMsg::Frame { width: 64, height: 64, bgra: vec![90u8; 64 * 64 * 4] });
    writer.try_send(GuideMsg::Input(LiveInputEvent::Click {
        at: zero + Duration::from_millis(200),
        x: 32.0,
        y: 32.0,
        button: Button::Left,
    }));
    writer.finish(1000.0);

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].contains("data:image/png;base64,"));

    let md = std::fs::read_to_string(dir.join("guide.md")).unwrap();
    assert!(md.contains("Select the highlighted area"), "got md:\n{md}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn http_errors_keep_rule_based_markdown() {
    for status in ["401 Unauthorized", "429 Too Many Requests", "500 Internal Server Error"] {
        let (base_url, _seen) = spawn_mock_server(status, r#"{"error":"boom"}"#.into(), Duration::ZERO);
        let dir = temp_dir("err");
        let zero = Instant::now();

        let writer = GuideWriter::start(
            GuideOptions {
                output_dir: dir.clone(),
                annotate_clicks: false,
                zoom_crop: false,
                ai: Some(GuideAiOptions {
                    api_key: "sk-must-not-leak".into(),
                    base_url,
                    model: "google/gemini-helium".into(),
                    vision: false,
                    language: "English".into(),
                }),
            },
            "Err Demo".into(),
            Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
            zero,
        )
        .unwrap();
        writer.try_send(GuideMsg::Input(LiveInputEvent::Shortcut {
            at: zero + Duration::from_millis(200),
            mods: 8,
            label: "S".into(),
        }));
        writer.finish(1000.0);

        let md = std::fs::read_to_string(dir.join("guide.md")).unwrap();
        assert!(md.contains("Press Ctrl+S"), "status {status} md:\n{md}");
        assert!(!md.contains("sk-must-not-leak"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn offline_endpoint_keeps_rule_based_markdown() {
    let dir = temp_dir("offline");
    let zero = Instant::now();
    // Port 1 is closed on loopback.
    let writer = GuideWriter::start(
        GuideOptions {
            output_dir: dir.clone(),
            annotate_clicks: false,
            zoom_crop: false,
            ai: Some(GuideAiOptions {
                api_key: "sk-offline".into(),
                base_url: "http://127.0.0.1:1/v1".into(),
                model: "google/gemini-helium".into(),
                vision: false,
                language: "English".into(),
            }),
        },
        "Offline Demo".into(),
        Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
        zero,
    )
    .unwrap();
    writer.try_send(GuideMsg::Input(LiveInputEvent::Shortcut {
        at: zero + Duration::from_millis(200),
        mods: 8,
        label: "C".into(),
    }));
    writer.finish(1000.0);

    let md = std::fs::read_to_string(dir.join("guide.md")).unwrap();
    assert!(md.contains("Press Ctrl+C"), "got md:\n{md}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slow_ai_response_respects_stop_drain_timeout() {
    let body = r#"{"choices":[{"message":{"content":"Too late"}}]}"#.to_string();
    let (base_url, _seen) = spawn_mock_server("200 OK", body, Duration::from_secs(8));
    let dir = temp_dir("timeout");
    let zero = Instant::now();

    let writer = GuideWriter::start(
        GuideOptions {
            output_dir: dir.clone(),
            annotate_clicks: false,
            zoom_crop: false,
            ai: Some(GuideAiOptions {
                api_key: "sk-slow".into(),
                base_url,
                model: "google/gemini-helium".into(),
                vision: false,
                language: "English".into(),
            }),
        },
        "Timeout Demo".into(),
        Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
        zero,
    )
    .unwrap();
    writer.try_send(GuideMsg::Input(LiveInputEvent::Shortcut {
        at: zero + Duration::from_millis(100),
        mods: 8,
        label: "V".into(),
    }));
    let t0 = Instant::now();
    writer.finish(1000.0);
    let elapsed = t0.elapsed();
    assert!(elapsed < Duration::from_secs(7), "finish hung for {:?}", elapsed);

    let md = std::fs::read_to_string(dir.join("guide.md")).unwrap();
    assert!(md.contains("Press Ctrl+V"), "got md:\n{md}");
    let _ = std::fs::remove_dir_all(&dir);
}
