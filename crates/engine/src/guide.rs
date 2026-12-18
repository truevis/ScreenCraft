//! Optional live Markdown guide writer that runs alongside a recording.
//!
//! Outputs **only** `guide.md` and `screenshots/step-NNN.png` inside the target folder
//! (no `.mimik` archive and no `steps.json`). Step state lives in memory and `guide.md`
//! is re-rendered atomically via `guide.md.tmp` + rename whenever a new step is captured
//! or an optional OpenRouter / OpenAI-compatible AI description arrives.

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use screencraft_capture::input::LiveInputEvent;
use screencraft_core::input::Button;
use screencraft_core::project::Rect;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const CLICK_MERGE_MS: u128 = 500;
const CLICK_MERGE_PX: f64 = 32.0;
const TYPING_IDLE_FLUSH: Duration = Duration::from_millis(1200);
const AI_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const AI_REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_VISION_SIDE: u32 = 960;

/// Options for optional OpenRouter / OpenAI-compatible AI step descriptions.
#[derive(Clone, Debug)]
pub struct GuideAiOptions {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub vision: bool,
    pub language: String,
}

/// Options passed to `RecordOptions::guide` to enable simultaneous Markdown guide writing.
#[derive(Clone, Debug)]
pub struct GuideOptions {
    pub output_dir: PathBuf,
    pub annotate_clicks: bool,
    pub zoom_crop: bool,
    pub ai: Option<GuideAiOptions>,
}

/// Resolve where a recording's guide folder should live.
///
/// - When `custom_dir` is `None`: `<package_dir>/guide`.
/// - When `custom_dir` is `Some(base)`: `<base>/Guide <stamp>` (adding ` 2`, ` 3`, ... on collision).
pub fn resolve_guide_dir(package_dir: &Path, custom_dir: Option<&Path>, stamp: &str) -> PathBuf {
    let Some(base) = custom_dir else {
        return package_dir.join("guide");
    };
    let mut dir = base.join(format!("Guide {stamp}"));
    let mut n = 2u32;
    while dir.exists() {
        dir = base.join(format!("Guide {stamp} {n}"));
        n += 1;
    }
    dir
}

#[derive(Clone, Debug)]
pub enum GuideMsg {
    SetBounds(Rect),
    Frame { width: u32, height: u32, bgra: Vec<u8> },
    Input(LiveInputEvent),
    Stop { duration_ms: f64 },
}

#[derive(Clone, Debug)]
enum StepKind {
    Click { button: Button },
    Type { text: String },
    Shortcut { label: String },
}

#[derive(Clone, Debug, Default)]
struct UiContext {
    window_title: String,
    element_name: String,
    element_type: String,
}

#[derive(Clone, Debug)]
struct Step {
    index: usize,
    timestamp_ms: f64,
    rule_text: String,
    ai_text: Option<String>,
    image_rel: Option<String>,
}

impl Step {
    fn display_text(&self) -> &str {
        self.ai_text.as_deref().unwrap_or(&self.rule_text)
    }
}

#[derive(Clone, Debug)]
struct GuideState {
    title: String,
    duration_ms: Option<f64>,
    steps: Vec<Step>,
}

impl GuideState {
    fn render_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# {}\n\n", self.title));
        if let Some(ms) = self.duration_ms {
            out.push_str(&format!("- **Duration:** {}\n", fmt_mmss(ms)));
        }
        out.push_str(&format!("- **Steps:** {}\n", self.steps.len()));
        if !self.steps.is_empty() {
            out.push('\n');
        }
        for s in &self.steps {
            out.push_str(&format!(
                "{}. **{}** _({})_\n",
                s.index,
                escape_md_inline(s.display_text()),
                fmt_mmss(s.timestamp_ms)
            ));
            if let Some(rel) = &s.image_rel {
                out.push_str(&format!("\n   ![Step {}]({})\n", s.index, rel));
            }
            out.push('\n');
        }
        out
    }
}

fn fmt_mmss(ms: f64) -> String {
    let total = (ms.max(0.0) / 1000.0).floor() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}

fn escape_md_inline(s: &str) -> String {
    s.replace('\r', " ")
        .replace('\n', " ")
        .replace('*', "\\*")
        .replace('_', "\\_")
}

fn format_shortcut(mods: u8, label: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if mods & 8 != 0 {
        parts.push("Ctrl");
    }
    if mods & 4 != 0 {
        parts.push("Alt");
    }
    if mods & 2 != 0 && !matches!(label, "Return" | "Tab" | "Esc" | "Delete") {
        parts.push("Shift");
    } else if mods & 2 != 0 {
        parts.push("Shift");
    }
    if mods & 1 != 0 {
        parts.push("Win");
    }
    parts.push(label);
    parts.join("+")
}

fn rule_description(kind: &StepKind, ctx: &UiContext) -> String {
    match kind {
        StepKind::Click { button } => {
            let verb = if *button == Button::Right { "Right-click" } else { "Click" };
            if !ctx.element_name.is_empty() && !ctx.element_type.is_empty() {
                format!("{verb} the {} {}", ctx.element_name, ctx.element_type.to_lowercase())
            } else if !ctx.element_name.is_empty() {
                format!("{verb} {}", ctx.element_name)
            } else if !ctx.window_title.is_empty() {
                format!("{verb} in {}", ctx.window_title)
            } else {
                format!("{verb} here")
            }
        }
        StepKind::Type { text } => {
            let safe = text.replace('`', "'");
            if !ctx.element_name.is_empty() {
                format!("Type `{safe}` in {}", ctx.element_name)
            } else {
                format!("Type `{safe}`")
            }
        }
        StepKind::Shortcut { label } => {
            format!("Press {label}")
        }
    }
}

fn write_markdown_atomic(output_dir: &Path, markdown: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(output_dir)?;
    let target = output_dir.join("guide.md");
    let tmp = output_dir.join("guide.md.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(markdown.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &target)
}

#[derive(Clone)]
struct FrameSnap {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

struct PendingAiJob {
    step_index: usize,
    kind_desc: String,
    context: UiContext,
    prev_summary: String,
    vision_png: Option<Vec<u8>>,
}

struct GuideCore {
    opts: GuideOptions,
    bounds: Rect,
    zero: Instant,
    state: Arc<Mutex<GuideState>>,
    last_frame: Option<FrameSnap>,
    last_click: Option<(Instant, f64, f64, Button)>,
    typing_buf: String,
    typing_started: Option<Instant>,
    typing_last: Option<Instant>,
    typing_frame: Option<FrameSnap>,
    typing_ctx: Option<UiContext>,
    ai_tx: Option<Sender<PendingAiJob>>,
}

impl GuideCore {
    fn rel_ms(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.zero).as_secs_f64() * 1000.0
    }

    fn flush_typing(&mut self) {
        if self.typing_buf.is_empty() {
            self.typing_started = None;
            self.typing_last = None;
            self.typing_frame = None;
            self.typing_ctx = None;
            return;
        }
        let text = std::mem::take(&mut self.typing_buf);
        let at = self.typing_started.take().unwrap_or_else(Instant::now);
        self.typing_last = None;
        let frame = self.typing_frame.take().or_else(|| self.last_frame.clone());
        let ctx = self.typing_ctx.take().unwrap_or_else(query_focused_ui_context);
        self.emit_step(at, StepKind::Type { text }, ctx, frame, None);
    }

    fn handle_event(&mut self, ev: LiveInputEvent) {
        match ev {
            LiveInputEvent::Click { at, x, y, button } => {
                self.flush_typing();
                if let Some((prev_at, px, py, prev_btn)) = self.last_click {
                    let dt = at.saturating_duration_since(prev_at).as_millis();
                    let dist = ((x - px).powi(2) + (y - py).powi(2)).sqrt();
                    if prev_btn == button && dt <= CLICK_MERGE_MS && dist <= CLICK_MERGE_PX {
                        self.last_click = Some((at, x, y, button));
                        return;
                    }
                }
                self.last_click = Some((at, x, y, button));
                let ctx = query_point_ui_context(x, y);
                let frame = self.last_frame.clone();
                self.emit_step(at, StepKind::Click { button }, ctx, frame, Some((x, y)));
            }
            LiveInputEvent::TypedChar { at, ch } => {
                if self.typing_buf.is_empty() {
                    self.typing_started = Some(at);
                    self.typing_frame = self.last_frame.clone();
                    self.typing_ctx = Some(query_focused_ui_context());
                }
                self.typing_buf.push(ch);
                self.typing_last = Some(at);
            }
            LiveInputEvent::Backspace { at } => {
                if !self.typing_buf.is_empty() {
                    self.typing_buf.pop();
                    self.typing_last = Some(at);
                } else {
                    self.emit_step(
                        at,
                        StepKind::Shortcut { label: "Backspace".into() },
                        query_focused_ui_context(),
                        self.last_frame.clone(),
                        None,
                    );
                }
            }
            LiveInputEvent::Shortcut { at, mods, label } => {
                let flush_before = matches!(label.as_str(), "Return" | "Tab" | "Esc") || (mods & (1 | 4 | 8) != 0);
                if flush_before {
                    self.flush_typing();
                }
                let formatted = format_shortcut(mods, &label);
                let ctx = query_focused_ui_context();
                let frame = self.last_frame.clone();
                self.emit_step(at, StepKind::Shortcut { label: formatted }, ctx, frame, None);
            }
        }
    }

    fn check_typing_timeout(&mut self, now: Instant) {
        if let Some(last) = self.typing_last {
            if !self.typing_buf.is_empty() && now.saturating_duration_since(last) >= TYPING_IDLE_FLUSH {
                self.flush_typing();
            }
        }
    }

    fn emit_step(
        &mut self,
        at: Instant,
        kind: StepKind,
        ctx: UiContext,
        frame: Option<FrameSnap>,
        click_xy: Option<(f64, f64)>,
    ) {
        let (index, prev_summary) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let idx = guard.steps.len() + 1;
            let prev = guard
                .steps
                .iter()
                .rev()
                .take(2)
                .rev()
                .map(|s| format!("{}. {}", s.index, s.display_text()))
                .collect::<Vec<_>>()
                .join("; ");
            (idx, prev)
        };

        let mut image_rel = None;
        let mut vision_png = None;
        if let Some(f) = frame {
            let click_px = click_xy.map(|(gx, gy)| {
                let nx = ((gx - self.bounds.x) / self.bounds.width.max(1.0)).clamp(0.0, 1.0);
                let ny = ((gy - self.bounds.y) / self.bounds.height.max(1.0)).clamp(0.0, 1.0);
                ((nx * f.width.saturating_sub(1) as f64).round() as u32, (ny * f.height.saturating_sub(1) as f64).round() as u32)
            });
            let png_bytes = render_step_png(
                &f,
                click_px,
                index,
                self.opts.annotate_clicks,
                self.opts.zoom_crop,
            );
            if let Ok(bytes) = png_bytes {
                let shot_dir = self.opts.output_dir.join("screenshots");
                if std::fs::create_dir_all(&shot_dir).is_ok() {
                    let filename = format!("step-{index:03}.png");
                    if std::fs::write(shot_dir.join(&filename), &bytes).is_ok() {
                        image_rel = Some(format!("screenshots/{filename}"));
                    }
                }
                if self.opts.ai.as_ref().map(|a| a.vision).unwrap_or(false) {
                    vision_png = Some(render_vision_png(&f, click_px));
                }
            }
        }

        let rule_text = rule_description(&kind, &ctx);
        let kind_desc = match &kind {
            StepKind::Click { button } => {
                if *button == Button::Right {
                    "Right-click".into()
                } else {
                    "Click".into()
                }
            }
            StepKind::Type { text } => format!("Type text: {text}"),
            StepKind::Shortcut { label } => format!("Keyboard shortcut: {label}"),
        };

        let step = Step {
            index,
            timestamp_ms: self.rel_ms(at),
            rule_text,
            ai_text: None,
            image_rel,
        };

        let md = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.steps.push(step);
            guard.render_markdown()
        };
        let _ = write_markdown_atomic(&self.opts.output_dir, &md);

        if let Some(tx) = &self.ai_tx {
            let _ = tx.try_send(PendingAiJob {
                step_index: index,
                kind_desc,
                context: ctx,
                prev_summary,
                vision_png,
            });
        }
    }
}

/// Handle to the live background guide writer.
pub struct GuideWriter {
    tx: Sender<GuideMsg>,
    thread: Option<JoinHandle<()>>,
}

impl GuideWriter {
    pub fn start(opts: GuideOptions, title: String, bounds: Rect, zero: Instant) -> Result<Self, String> {
        std::fs::create_dir_all(&opts.output_dir).map_err(|e| e.to_string())?;
        let state = Arc::new(Mutex::new(GuideState {
            title,
            duration_ms: None,
            steps: Vec::new(),
        }));
        // Write an initial empty guide so the folder is valid immediately.
        let initial_md = state.lock().unwrap().render_markdown();
        write_markdown_atomic(&opts.output_dir, &initial_md).map_err(|e| e.to_string())?;

        let (tx, rx) = bounded::<GuideMsg>(64);
        let thread = thread::Builder::new()
            .name("screencraft-guide".into())
            .spawn(move || run_guide_thread(opts, bounds, zero, state, rx))
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, thread: Some(thread) })
    }

    pub fn sender(&self) -> Sender<GuideMsg> {
        self.tx.clone()
    }

    /// Non-blocking send: drops the message if the guide thread is busy.
    pub fn try_send(&self, msg: GuideMsg) -> bool {
        self.tx.try_send(msg).is_ok()
    }

    /// Flush remaining typing bursts, wait briefly for AI descriptions, write final `guide.md`, and join.
    pub fn finish(mut self, duration_ms: f64) {
        let _ = self.tx.send(GuideMsg::Stop { duration_ms });
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for GuideWriter {
    fn drop(&mut self) {
        if let Some(h) = self.thread.take() {
            let _ = self.tx.try_send(GuideMsg::Stop { duration_ms: 0.0 });
            let _ = h.join();
        }
    }
}

fn run_guide_thread(
    opts: GuideOptions,
    bounds: Rect,
    zero: Instant,
    state: Arc<Mutex<GuideState>>,
    rx: Receiver<GuideMsg>,
) {
    #[cfg(windows)]
    let _com = ComGuard::init();

    let (ai_tx, ai_handle, ai_done_rx) = if let Some(ai_opts) = opts.ai.clone() {
        let (jtx, jrx) = bounded::<PendingAiJob>(64);
        let (dtx, drx) = bounded::<()>(1);
        let st = state.clone();
        let out_dir = opts.output_dir.clone();
        let handle = thread::Builder::new()
            .name("screencraft-guide-ai".into())
            .spawn(move || {
                run_ai_worker(ai_opts, out_dir, st, jrx);
                let _ = dtx.send(());
            })
            .ok();
        (Some(jtx), handle, Some(drx))
    } else {
        (None, None, None)
    };

    let mut core = GuideCore {
        opts: opts.clone(),
        bounds,
        zero,
        state: state.clone(),
        last_frame: None,
        last_click: None,
        typing_buf: String::new(),
        typing_started: None,
        typing_last: None,
        typing_frame: None,
        typing_ctx: None,
        ai_tx,
    };

    let mut final_duration = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(GuideMsg::SetBounds(b)) => {
                core.bounds = b;
            }
            Ok(GuideMsg::Frame { width, height, bgra }) => {
                core.last_frame = Some(FrameSnap { width, height, bgra });
            }
            Ok(GuideMsg::Input(ev)) => {
                core.handle_event(ev);
            }
            Ok(GuideMsg::Stop { duration_ms }) => {
                final_duration = Some(duration_ms);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                core.check_typing_timeout(Instant::now());
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    core.flush_typing();
    if let Some(ms) = final_duration {
        let md = {
            let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
            g.duration_ms = Some(ms);
            g.render_markdown()
        };
        let _ = write_markdown_atomic(&opts.output_dir, &md);
    }

    // Drop ai_tx so the AI worker drains remaining jobs and exits, waiting at most AI_DRAIN_TIMEOUT.
    drop(core.ai_tx.take());
    if let Some(done_rx) = ai_done_rx {
        let _ = done_rx.recv_timeout(AI_DRAIN_TIMEOUT);
    }
    if let Some(h) = ai_handle {
        // Only block if it already signaled completion; otherwise detach so Stop never hangs.
        if h.is_finished() {
            let _ = h.join();
        }
    }
}

fn run_ai_worker(
    opts: GuideAiOptions,
    output_dir: PathBuf,
    state: Arc<Mutex<GuideState>>,
    rx: Receiver<PendingAiJob>,
) {
    let endpoint = format!("{}/chat/completions", opts.base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new().timeout(AI_REQUEST_TIMEOUT).build();

    while let Ok(job) = rx.recv() {
        let Ok(text) = request_step_description(&agent, &endpoint, &opts, &job) else {
            continue;
        };
        let trimmed = text.trim().trim_matches('"').to_string();
        if trimmed.is_empty() {
            continue;
        }
        let md = {
            let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(step) = g.steps.iter_mut().find(|s| s.index == job.step_index) {
                step.ai_text = Some(trimmed);
            }
            g.render_markdown()
        };
        let _ = write_markdown_atomic(&output_dir, &md);
    }
}

fn request_step_description(
    agent: &ureq::Agent,
    endpoint: &str,
    opts: &GuideAiOptions,
    job: &PendingAiJob,
) -> Result<String, ()> {
    let sys = format!(
        "You turn recorded desktop UI actions into a single concise imperative step instruction in {}. \
         Reply with ONLY the instruction line (no step number, no markdown quotes, no extra commentary).",
        opts.language
    );
    let mut prompt = format!("Action: {}", job.kind_desc);
    if !job.context.window_title.is_empty() {
        prompt.push_str(&format!("\nWindow: {}", job.context.window_title));
    }
    if !job.context.element_name.is_empty() {
        prompt.push_str(&format!("\nElement: {}", job.context.element_name));
    }
    if !job.context.element_type.is_empty() {
        prompt.push_str(&format!("\nControl type: {}", job.context.element_type));
    }
    if !job.prev_summary.is_empty() {
        prompt.push_str(&format!("\nPrevious steps: {}", job.prev_summary));
    }

    let user_content = if let Some(png_bytes) = &job.vision_png {
        let b64 = base64_encode(png_bytes);
        serde_json::json!([
            { "type": "text", "text": prompt },
            { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{b64}") } }
        ])
    } else {
        serde_json::Value::String(prompt)
    };

    let body = serde_json::json!({
        "model": opts.model,
        "temperature": 0.2,
        "max_tokens": 80,
        "messages": [
            { "role": "system", "content": sys },
            { "role": "user", "content": user_content }
        ]
    });

    let payload = serde_json::to_vec(&body).map_err(|_| ())?;
    let resp = agent
        .post(endpoint)
        .set("Authorization", &format!("Bearer {}", opts.api_key))
        .set("Content-Type", "application/json")
        .send_bytes(&payload)
        .map_err(|_| ())?;

    let val: serde_json::Value = serde_json::from_reader(resp.into_reader()).map_err(|_| ())?;
    val["choices"][0]["message"]["content"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or(())
}

// -----------------------------------------------------------------------------
// PNG rendering, click ring annotation, bounded zoom crop & base64
// -----------------------------------------------------------------------------

fn render_step_png(
    frame: &FrameSnap,
    click_px: Option<(u32, u32)>,
    step_index: usize,
    annotate: bool,
    zoom_crop: bool,
) -> Result<Vec<u8>, String> {
    let (fw, fh) = (frame.width, frame.height);
    if fw == 0 || fh == 0 || frame.bgra.len() < (fw as usize * fh as usize * 4) {
        return Err("invalid frame buffer".into());
    }

    let (cx, cy, cw, ch) = if zoom_crop {
        if let Some((px, py)) = click_px {
            compute_zoom_rect(fw, fh, px, py)
        } else {
            (0, 0, fw, fh)
        }
    } else {
        (0, 0, fw, fh)
    };

    let mut rgba = vec![0u8; cw as usize * ch as usize * 4];
    for y in 0..ch {
        let sy = (cy + y) as usize;
        for x in 0..cw {
            let sx = (cx + x) as usize;
            let si = (sy * fw as usize + sx) * 4;
            let di = (y as usize * cw as usize + x as usize) * 4;
            rgba[di] = frame.bgra[si + 2];
            rgba[di + 1] = frame.bgra[si + 1];
            rgba[di + 2] = frame.bgra[si];
            rgba[di + 3] = 255;
        }
    }

    if annotate {
        if let Some((px, py)) = click_px {
            let lx = px.saturating_sub(cx) as i32;
            let ly = py.saturating_sub(cy) as i32;
            draw_click_ring(&mut rgba, cw, ch, lx, ly);
            draw_step_badge(&mut rgba, cw, ch, lx + 20, ly - 20, step_index);
        }
    }

    encode_rgba_png(&rgba, cw, ch)
}

fn render_vision_png(frame: &FrameSnap, click_px: Option<(u32, u32)>) -> Vec<u8> {
    let (fw, fh) = (frame.width, frame.height);
    let (cx, cy, cw, ch) = if let Some((px, py)) = click_px {
        compute_zoom_rect(fw, fh, px, py)
    } else {
        (0, 0, fw, fh)
    };
    let long = cw.max(ch).max(1);
    let (tw, th) = if long > MAX_VISION_SIDE {
        let s = MAX_VISION_SIDE as f64 / long as f64;
        ((cw as f64 * s).round().max(1.0) as u32, (ch as f64 * s).round().max(1.0) as u32)
    } else {
        (cw, ch)
    };
    let mut rgba = vec![0u8; tw as usize * th as usize * 4];
    for y in 0..th {
        let sy = (cy + (y * ch / th)) as usize;
        for x in 0..tw {
            let sx = (cx + (x * cw / tw)) as usize;
            let si = (sy.min(fh as usize - 1) * fw as usize + sx.min(fw as usize - 1)) * 4;
            let di = (y as usize * tw as usize + x as usize) * 4;
            rgba[di] = frame.bgra[si + 2];
            rgba[di + 1] = frame.bgra[si + 1];
            rgba[di + 2] = frame.bgra[si];
            rgba[di + 3] = 255;
        }
    }
    encode_rgba_png(&rgba, tw, th).unwrap_or_default()
}

fn compute_zoom_rect(fw: u32, fh: u32, px: u32, py: u32) -> (u32, u32, u32, u32) {
    let cw = (fw / 2).clamp(320.min(fw), fw);
    let ch = (fh / 2).clamp(240.min(fh), fh);
    let x0 = px.saturating_sub(cw / 2).min(fw - cw);
    let y0 = py.saturating_sub(ch / 2).min(fh - ch);
    (x0, y0, cw, ch)
}

fn draw_click_ring(rgba: &mut [u8], w: u32, h: u32, cx: i32, cy: i32) {
    let r_outer = 22i32;
    let r_inner = 17i32;
    let (wi, hi) = (w as i32, h as i32);
    for dy in -r_outer..=r_outer {
        let y = cy + dy;
        if y < 0 || y >= hi {
            continue;
        }
        for dx in -r_outer..=r_outer {
            let x = cx + dx;
            if x < 0 || x >= wi {
                continue;
            }
            let d2 = dx * dx + dy * dy;
            if d2 >= r_inner * r_inner && d2 <= r_outer * r_outer {
                let i = (y as usize * w as usize + x as usize) * 4;
                // Vibrant coral-red highlight ring
                rgba[i] = 255;
                rgba[i + 1] = 82;
                rgba[i + 2] = 82;
                rgba[i + 3] = 255;
            } else if d2 <= 9 {
                let i = (y as usize * w as usize + x as usize) * 4;
                rgba[i] = 255;
                rgba[i + 1] = 230;
                rgba[i + 2] = 100;
                rgba[i + 3] = 255;
            }
        }
    }
}

fn draw_step_badge(rgba: &mut [u8], w: u32, h: u32, cx: i32, cy: i32, _index: usize) {
    let r = 10i32;
    let (wi, hi) = (w as i32, h as i32);
    let cx = cx.clamp(r, (wi - r - 1).max(r));
    let cy = cy.clamp(r, (hi - r - 1).max(r));
    for dy in -r..=r {
        let y = cy + dy;
        if y < 0 || y >= hi {
            continue;
        }
        for dx in -r..=r {
            let x = cx + dx;
            if x < 0 || x >= wi {
                continue;
            }
            let d2 = dx * dx + dy * dy;
            if d2 <= r * r {
                let i = (y as usize * w as usize + x as usize) * 4;
                if d2 >= (r - 2) * (r - 2) {
                    rgba[i] = 255;
                    rgba[i + 1] = 255;
                    rgba[i + 2] = 255;
                } else {
                    rgba[i] = 235;
                    rgba[i + 1] = 64;
                    rgba[i + 2] = 64;
                }
                rgba[i + 3] = 255;
            }
        }
    }
}

fn encode_rgba_png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

// -----------------------------------------------------------------------------
// Windows UI Automation context lookup
// -----------------------------------------------------------------------------

#[cfg(windows)]
struct ComGuard(bool);

#[cfg(windows)]
impl ComGuard {
    fn init() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
fn foreground_window_title() -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
        } else {
            String::new()
        }
    }
}

#[cfg(windows)]
fn uia_context_from_element(elem: &windows::Win32::UI::Accessibility::IUIAutomationElement) -> (String, String) {
    let name = unsafe { elem.CurrentName() }.ok().map(|b| b.to_string()).unwrap_or_default();
    let ctype = unsafe { elem.CurrentLocalizedControlType() }
        .ok()
        .map(|b| b.to_string())
        .unwrap_or_default();
    (name.trim().to_string(), ctype.trim().to_string())
}

#[cfg(windows)]
fn query_point_ui_context(x: f64, y: f64) -> UiContext {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

    let window_title = foreground_window_title();
    let mut element_name = String::new();
    let mut element_type = String::new();

    if let Ok(uia) = unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) } {
        let pt = POINT { x: x.round() as i32, y: y.round() as i32 };
        if let Ok(elem) = unsafe { uia.ElementFromPoint(pt) } {
            let (n, t) = uia_context_from_element(&elem);
            element_name = n;
            element_type = t;
        }
    }

    UiContext { window_title, element_name, element_type }
}

#[cfg(windows)]
fn query_focused_ui_context() -> UiContext {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

    let window_title = foreground_window_title();
    let mut element_name = String::new();
    let mut element_type = String::new();

    if let Ok(uia) = unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) } {
        if let Ok(elem) = unsafe { uia.GetFocusedElement() } {
            let (n, t) = uia_context_from_element(&elem);
            element_name = n;
            element_type = t;
        }
    }

    UiContext { window_title, element_name, element_type }
}

#[cfg(not(windows))]
fn query_point_ui_context(_x: f64, _y: f64) -> UiContext {
    UiContext::default()
}

#[cfg(not(windows))]
fn query_focused_ui_context() -> UiContext {
    UiContext::default()
}

// -----------------------------------------------------------------------------
// Unit tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "screencraft-guide-test-{name}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn resolves_inside_and_custom_guide_dirs() {
        let root = temp_dir("dirs");
        let pkg = root.join("Recording 1.screencraft");
        assert_eq!(resolve_guide_dir(&pkg, None, "2026-12-19"), pkg.join("guide"));

        let custom = root.join("guides");
        let d1 = resolve_guide_dir(&pkg, Some(&custom), "2026-12-19");
        assert_eq!(d1, custom.join("Guide 2026-12-19"));
        std::fs::create_dir_all(&d1).unwrap();
        let d2 = resolve_guide_dir(&pkg, Some(&custom), "2026-12-19");
        assert_eq!(d2, custom.join("Guide 2026-12-19 2"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn click_debounce_merges_nearby_rapid_clicks() {
        let dir = temp_dir("click-merge");
        let zero = Instant::now();
        let opts = GuideOptions { output_dir: dir.clone(), annotate_clicks: true, zoom_crop: false, ai: None };
        let state = Arc::new(Mutex::new(GuideState { title: "Test".into(), duration_ms: None, steps: Vec::new() }));
        let mut core = GuideCore {
            opts,
            bounds: Rect { x: 0.0, y: 0.0, width: 200.0, height: 200.0 },
            zero,
            state: state.clone(),
            last_frame: None,
            last_click: None,
            typing_buf: String::new(),
            typing_started: None,
            typing_last: None,
            typing_frame: None,
            typing_ctx: None,
            ai_tx: None,
        };
        core.handle_event(LiveInputEvent::Click { at: zero + Duration::from_millis(100), x: 50.0, y: 50.0, button: Button::Left });
        core.handle_event(LiveInputEvent::Click { at: zero + Duration::from_millis(250), x: 60.0, y: 55.0, button: Button::Left });
        // Distant click creates step 2
        core.handle_event(LiveInputEvent::Click { at: zero + Duration::from_millis(300), x: 150.0, y: 150.0, button: Button::Left });
        // Slower click at same spot creates step 3
        core.handle_event(LiveInputEvent::Click { at: zero + Duration::from_millis(1000), x: 150.0, y: 150.0, button: Button::Left });

        let count = state.lock().unwrap().steps.len();
        assert_eq!(count, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typing_burst_coalesces_handles_backspace_and_flushes() {
        let dir = temp_dir("typing");
        let zero = Instant::now();
        let opts = GuideOptions { output_dir: dir.clone(), annotate_clicks: true, zoom_crop: false, ai: None };
        let state = Arc::new(Mutex::new(GuideState { title: "Typing".into(), duration_ms: None, steps: Vec::new() }));
        let mut core = GuideCore {
            opts,
            bounds: Rect { x: 0.0, y: 0.0, width: 200.0, height: 200.0 },
            zero,
            state: state.clone(),
            last_frame: None,
            last_click: None,
            typing_buf: String::new(),
            typing_started: None,
            typing_last: None,
            typing_frame: None,
            typing_ctx: None,
            ai_tx: None,
        };
        for (i, ch) in ['h', 'e', 'x', 'l', 'o'].into_iter().enumerate() {
            if ch == 'l' {
                core.handle_event(LiveInputEvent::Backspace { at: zero + Duration::from_millis(100 + i as u64 * 10) });
            }
            core.handle_event(LiveInputEvent::TypedChar { at: zero + Duration::from_millis(100 + i as u64 * 10 + 5), ch });
        }
        // Idle timeout flush
        core.check_typing_timeout(zero + Duration::from_millis(2000));
        let steps = state.lock().unwrap().steps.clone();
        assert_eq!(steps.len(), 1);
        assert!(steps[0].rule_text.contains("helo"), "got: {}", steps[0].rule_text);

        // Flush on Return shortcut
        core.handle_event(LiveInputEvent::TypedChar { at: zero + Duration::from_millis(2100), ch: 'a' });
        core.handle_event(LiveInputEvent::TypedChar { at: zero + Duration::from_millis(2120), ch: 'b' });
        core.handle_event(LiveInputEvent::Shortcut { at: zero + Duration::from_millis(2150), mods: 0, label: "Return".into() });
        let steps = state.lock().unwrap().steps.clone();
        assert_eq!(steps.len(), 3);
        assert!(steps[1].rule_text.contains("ab"));
        assert!(steps[2].rule_text.contains("Return"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_only_markdown_and_screenshots_atomically() {
        let dir = temp_dir("md-only");
        let zero = Instant::now();
        let writer = GuideWriter::start(
            GuideOptions { output_dir: dir.clone(), annotate_clicks: true, zoom_crop: false, ai: None },
            "Demo".into(),
            Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
            zero,
        )
        .unwrap();
        writer.try_send(GuideMsg::Frame { width: 100, height: 100, bgra: vec![40u8; 100 * 100 * 4] });
        writer.try_send(GuideMsg::Input(LiveInputEvent::Click {
            at: zero + Duration::from_millis(500),
            x: 50.0,
            y: 50.0,
            button: Button::Left,
        }));
        writer.finish(2000.0);

        let md = std::fs::read_to_string(dir.join("guide.md")).unwrap();
        assert!(md.contains("screenshots/step-001.png"));
        assert!(md.contains("- **Duration:** 00:02"));
        assert!(!dir.join("guide.md.tmp").exists());
        assert!(!dir.join("steps.json").exists());
        assert!(dir.join("screenshots/step-001.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn annotation_and_zoom_crop_stay_within_bounds() {
        let bgra = vec![20u8; 640 * 480 * 4];
        let snap = FrameSnap { width: 640, height: 480, bgra };
        // Corner click should clamp zoom rect cleanly
        let (x0, y0, cw, ch) = compute_zoom_rect(640, 480, 5, 5);
        assert_eq!((x0, y0), (0, 0));
        assert!(cw <= 640 && ch <= 480);

        let png = render_step_png(&snap, Some((5, 5)), 1, true, true).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");

        // Full frame annotation should draw red ring pixel near click
        let full = render_step_png(&snap, Some((100, 100)), 1, true, false).unwrap();
        let dec = png::Decoder::new(full.as_slice());
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0u8; reader.output_buffer_size()];
        reader.next_frame(&mut buf).unwrap();
        let idx = (100 * 640 + 119) * 4;
        assert_eq!(buf[idx], 255);
        assert_eq!(buf[idx + 1], 82);
    }
}
