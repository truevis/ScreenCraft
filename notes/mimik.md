# Optional Mimik-Style Markdown Guide & OpenAI/OpenRouter Integration Plan

## 1. Context & Reference (`westpoint-io/mimik`)

[Mimik](https://github.com/westpoint-io/mimik) (MIT license) is a local-first browser extension (Chrome, Firefox, Edge) and Electron desktop app that turns recorded workflows into step-by-step guides with annotated, zoomed screenshots. Key ideas worth adopting in ScreenCraft (Windows-only):

- **Local-first, zero backend:** guides and screenshots stay on the user's machine; no account or telemetry.
- **Automatic step capture:** clicks, typing, keyboard shortcuts, and focus changes become numbered steps; rapid clicks on nearby elements and consecutive typed characters are merged into clean steps.
- **Annotated & zoomed screenshots:** each step highlights the clicked target and optionally zooms in on the region.
- **Optional BYOK AI descriptions:** using the user's own OpenAI, OpenRouter, or OpenAI-compatible API key, turn rule-based actions into readable instructions (e.g., *"Click the **Export** button to save changes"*) using lightweight UI context (~50–100 tokens/step) or optional screenshot vision.

### Goal for ScreenCraft

Add an **optional, off-by-default** live guide writer that runs **simultaneously while the initial recording is being made**, writing **only** a clean Markdown file (`guide.md`) and PNG screenshots (`screenshots/step-NNN.png`) into a folder in real time, with:

1. Full global keystroke capture (including ordinary typing text) and click/shortcut steps.
2. Optional OpenAI-compatible / **OpenRouter** (BYOK) integration to enrich step descriptions concurrently without slowing down capture.

> No `.mimik` archive format and no sidecar `steps.json` file on disk—keep step state in memory during the recording session and only emit Markdown + images.

---

## 2. Output Layout

Default location: `%USERPROFILE%\Videos\ScreenCraft\Recording <timestamp>.screencraft\guide\` — paired with the recording so zero setup is required, discarding a recording cleans up its guide, and the editor can offer a 1-click **Open Guide Folder** button.

When **Custom folder** is chosen instead, it defaults to `%USERPROFILE%\Documents\ScreenCraft Guides` if unset and creates a timestamped subfolder per recording (`Guide <timestamp>\`) so recordings never overwrite each other.

```text
guide/
  guide.md              # Atomically updated after each step (guide.md.tmp -> rename)
  screenshots/
    step-001.png        # Annotated (and optionally zoomed) PNG snapshot
    step-002.png
    ...
```

### `guide.md` format

Portable Markdown with relative image links so the folder works directly in GitHub, Notion, Obsidian, or VS Code:

```markdown
# Recording Guide — 2026-12-19 03:27

- **Duration:** 01:42
- **Steps:** 4

1. **Click the Export button** _(00:08)_

   ![Step 1](screenshots/step-001.png)

2. **Type `quarterly report`** _(00:12)_

   ![Step 2](screenshots/step-002.png)

3. **Press Ctrl+S** _(00:15)_

   ![Step 3](screenshots/step-003.png)
```

In-memory step structs inside `GuideWriter` hold each step's index, timestamp, action metadata, UIA context, rule-based text, optional AI text, and screenshot filename, so `guide.md` can be atomically re-rendered whenever a new step is captured or an async AI description arrives—without writing any extra metadata files to disk.

---

## 3. Live Capture Architecture (Simultaneous with Recording)

Keep the 30/60 fps Windows Graphics Capture / Media Foundation video pipeline completely isolated from guide generation.

### Hook points

- `crates/engine/src/recorder.rs`: add an optional `guide: Option<GuideOptions>` field to `RecordOptions`, and forward step events + latest BGRA frame snapshots from the recorder worker loop.
- `crates/engine/src/guide.rs` (new module): owns the `GuideWriter` background thread, step debouncing, typing-burst coalescing, PNG encoding, atomic `guide.md` writes, Windows UIA lookup, and optional OpenAI/OpenRouter worker.

### Pipeline

1. **Step trigger detection (clicks, shortcuts, and full typing text):**
   - **Clicks:** consume `ClickEvent` (`down == true`), with a debounce/merge window (~400–600 ms) to collapse rapid repeated clicks in the same vicinity.
   - **Keystrokes anywhere (including ordinary typing):** extend the Windows keyboard hook / guide listener to capture global keystrokes across any app, including ordinary typed characters (translated via `ToUnicodeEx` / layout-aware mapping), Backspace handling, shortcuts, and special keys.
   - **Typing coalescing:** buffer consecutive typed characters into a single step (e.g., `Type "quarterly report"`), flushing on `Enter`, `Tab`, mouse click, window focus change, shortcut press, or a ~1.2 s idle pause.
   - Keep `InputLog` (`input.json`) unchanged if desired, using a dedicated guide-only text event stream so existing video/zoom behavior stays unaffected.
2. **Non-blocking frame snapshot:**
   - On trigger, grab a snapshot of the latest BGRA frame and send it to `GuideWriter` over a **bounded channel using `try_send`**.
   - If the guide thread falls behind, drop the snapshot and log a warning rather than ever blocking or stalling video/audio capture.
3. **Windows UI Automation (UIA) context (Phase 2):**
   - On the background thread (or a lightweight COM-initialized helper thread), capture:
     - Foreground window title via `GetForegroundWindow` + `GetWindowTextW`.
     - Clicked/focused element metadata via `IUIAutomation::ElementFromPoint` (or focused element for typing steps: element name, control type, and bounding rectangle).
   - Graceful fallback if UIA times out or returns no useful label (e.g., canvas apps, games, remote desktop).
4. **Screenshot annotation & optional zoom:**
   - Convert global screen click coordinates into captured frame pixels via `InputLog::normalize`.
   - Draw a subtle highlight ring and step number badge at the click location.
   - Optionally generate a zoomed crop centered around the clicked element or point.
   - Encode PNG to `screenshots/step-NNN.png` and atomically write `guide.md` via `guide.md.tmp` + rename.

---

## 4. Optional OpenAI-Compatible / OpenRouter Integration (BYOK)

Off by default. Holding a key never activates network calls unless the user explicitly enables AI descriptions.

Using the standard OpenAI-compatible Chat Completions API supports all of the following with a single client:
- **OpenRouter:** `https://openrouter.ai/api/v1` (recommended for switching between Gemini, OpenAI, and other models with one key)
- **OpenAI:** `https://api.openai.com/v1`
- **Local / custom servers:** Ollama, LM Studio, vLLM, etc.

### Configuration

- **API key (secure local storage):** once entered in the UI, save the key to **Windows Credential Manager** (`CredWriteW` / `CredReadW` / `CredDeleteW` under a generic target such as `ScreenCraft/OpenRouterApiKey`, or DPAPI `CryptProtectData` scoped to the current Windows user)—never written in plaintext to `settings.json` or `%LOCALAPPDATA%\ScreenCraft\screencraft.log`. `OPENROUTER_API_KEY` / `OPENAI_API_KEY` env vars remain supported as an optional override/fallback for headless or scripted runs.
- **Base URL:** configurable (e.g., `https://openrouter.ai/api/v1` or `https://api.openai.com/v1`).
- **Model:** configurable (e.g., `google/gemini-helium`).
- **Language:** configurable output language independent of the app UI language.

### Recommended OpenRouter Models

These presets seed the editable **Model** drop-down list on first run; the user's selected model and any added or deleted models are saved locally in `settings.json`.

| Model ID | Best For | Notes |
|---|---|---|
| **`google/gemini-helium`** | Best all-round default (text + vision) | Fast, multimodal, strong instruction quality, low latency, ~1M context window (`$1.50` / `$7.50` per 1M input/output tokens). Great default for turning clicks, typed text, and optional screenshot crops into crisp steps. |
| **`google/gemini-3.5-flash-lite`** | Ultra-cheap, high-volume steps | Very low latency and cost for frequent context-only or screenshot-annotated steps. |
| **`google/gemini-3.1-flash-lite`** | Lightweight multimodal fallback | GA multimodal Flash Lite variant optimized for fast, low-cost workloads. |
| **`openai/gpt-4o-mini`** | Well-tested OpenAI alternative | Reliable option if you want a non-Gemini model for both text and vision. |

### Two modes

1. **Context-only mode (default, Mimik-style):**
   - Sends only structured text (~50–100 tokens/step): action type, typed text or shortcut label, window title, UIA element name/control type, and a short summary of the previous 1–2 steps.
   - Fast, inexpensive, and does not upload screenshots.
2. **Vision mode (explicit opt-in):**
   - Attaches a downscaled crop of `step-NNN.png` for apps where UIA provides little or no accessibility metadata (custom OpenGL/DirectX UIs, canvas editors, remote desktop sessions).

### Non-blocking live updates

- Immediately write the rule-based description to `guide.md` as soon as the screenshot is saved, so the folder is always valid and usable live.
- Queue an async/background HTTP request for that step.
- When the response arrives, update the in-memory step and atomically re-render `guide.md`.
- On recording stop, wait for a short drain timeout (e.g., 5 seconds) to flush in-flight responses; any timed-out or failed requests cleanly retain their rule-based description.
- Handle offline/rate-limit/auth errors gracefully (log sanitized status code without leaking the key, do not interrupt recording).

---

## 5. Settings & UI Integration

### `crates/app/src/prefs.rs`

Add a `GuidePrefs` struct with `#[serde(default)]` so existing `settings.json` files continue loading cleanly:

- `enabled: bool` (default `false`)
- `output_dir_mode: GuideDirMode` (`InsidePackage` default | `Custom`)
- `custom_dir: Option<PathBuf>`
- `annotate_clicks: bool` (default `true`)
- `zoom_crop: bool` (default `false`)
- `ai_enabled: bool` (default `false`)
- `ai_base_url: String` (default `"https://openrouter.ai/api/v1"`)
- `ai_model: String` (default `"google/gemini-helium"`)
- `ai_models: Vec<String>` (seeded on first run with `["google/gemini-helium", "google/gemini-3.5-flash-lite", "google/gemini-3.1-flash-lite", "openai/gpt-4o-mini"]`; persisted in `settings.json` as models are added or deleted)
- `ai_vision: bool` (default `false`)
- `language: String` (default `"English"`)

> The API key is **not** stored in `GuidePrefs` / `settings.json`. The recorder settings popover provides a masked key input, a "Saved securely" indicator when present in Windows Credential Manager, and a **Clear key** button.

### `crates/app/src/recorder.rs`

- Add a compact **Guide** toggle on the recorder bar (off by default).
- Provide a small settings popover/section containing:
  - Output folder radio/dropdown: **Inside recording folder** *(default)* vs **Custom folder**.
  - When **Custom folder** is selected: a path field (defaulting to `%USERPROFILE%\Documents\ScreenCraft Guides` if unset) and a **Browse…** button opening the native Windows folder picker (`rfd::FileDialog::new().pick_folder()`), persisted to `GuidePrefs.custom_dir` in `settings.json`.
  - Click annotation/zoom options.
  - Optional AI configuration (enabled toggle, masked key input + "Saved securely" indicator + **Clear key** button, base URL, **Model** drop-down selector backed by `GuidePrefs.ai_models` and persisting `GuidePrefs.ai_model`—supports adding a new model ID and deleting any model from the list, falling back to the next remaining model or re-seeding defaults if empty—vision opt-in, language).

### Editor integration

- When opening a `.screencraft` package that contains `guide/guide.md`, expose an **Open Guide Folder** / **Open `guide.md`** action in the editor UI.

---

## 6. Phased Implementation Plan

1. **Phase 1 — Live Rule-Based Markdown & Screenshots**
   - Add `crates/engine/src/guide.rs` with bounded channel, click debounce, global keystroke/typing burst capture (`ToUnicodeEx` + coalescing), PNG encoding, in-memory step state, and atomic `guide.md` writes.
   - Add `guide: Option<GuideOptions>` to `RecordOptions` and wire it in `crates/engine/src/recorder.rs`.
   - Add `GuidePrefs` to `crates/app/src/prefs.rs` and a **Guide** toggle in `crates/app/src/recorder.rs`.

2. **Phase 2 — Windows UIA Context & Annotated/Zoomed Screenshots**
   - Query foreground window title (`GetForegroundWindow` / `GetWindowTextW`) and `IUIAutomation::ElementFromPoint` (plus focused element for typing steps) on a dedicated COM-initialized thread.
   - Add click highlight ring, step badge, and optional zoomed crop rendering before PNG save.
   - Tune debounce/merge thresholds for rapid multi-clicks, drag gestures, and typing pauses.

3. **Phase 3 — Optional OpenAI / OpenRouter BYOK Enrichment**
   - Add a Windows Credential Manager helper (e.g., `crates/app/src/secrets.rs` using `CredWriteW` / `CredReadW` / `CredDeleteW` or `keyring`) to save/load/delete the OpenRouter API key securely.
   - Add a lightweight blocking HTTP client (e.g., `ureq`, or `reqwest` blocking) running on the background enrichment worker.
   - Implement context-only prompt formatting (default) and opt-in Vision crop upload against the OpenAI-compatible Chat Completions endpoint (`https://openrouter.ai/api/v1` default).
   - Re-render `guide.md` atomically as responses return; add stop-time drain timeout and offline/error fallback.
   - Wire AI fields into the recorder settings popover.

4. **Phase 4 — Polish & Verification**
   - Add editor **Open Guide Folder** / **Open `guide.md`** button.
   - Update `README.md` to document the optional feature.
   - Add automated tests and manual verification steps.

---

## 7. Risks, Pitfalls & Verification

### Risks & Mitigations

- **Capture performance:** use a bounded channel with `try_send` so PNG encoding, UIA calls, or HTTP latency can never stall the video/audio encoder threads.
- **DPI & multi-monitor alignment:** reuse `InputLog::normalize` so click overlays and zoom crops match the captured frame dimensions across mixed-DPI displays.
- **Keyboard layout accuracy:** use `ToUnicodeEx` with the foreground thread's keyboard layout (`GetKeyboardLayout`) so ordinary typed text reflects Shift, Caps Lock, and non-US layouts accurately.
- **API key hygiene:** store the key in Windows Credential Manager via `crates/app/src/secrets.rs` (never in plaintext `settings.json`), and never log the key or raw Authorization headers to `screencraft.log`.
- **COM / UIA hangs:** run UIA calls off the capture thread; fall back cleanly to rule-based descriptions if an application is unresponsive.
- **Crash safety:** always write `guide.md` via temporary file + rename so partially written files are avoided.

### Test Plan

1. **Unit tests (`crates/engine/src/guide.rs` & `crates/app/src/prefs.rs`)**
   - **Click debounce & merge:** rapid clicks within ~400–600 ms and close coordinates collapse into 1 step; distant or slower clicks produce separate steps.
   - **Typing-burst coalescing:** consecutive typed characters merge into one `Type "..."` step, handle `Backspace` edits properly, and flush on `Enter`, `Tab`, mouse click, window focus change, shortcut, or ~1.2 s pause.
   - **Markdown rendering & atomic writes:** verifies `guide.md` formatting (header, duration, step count, timestamps, escaped special characters in typed text, relative `screenshots/step-NNN.png` links), confirms `guide.md.tmp` is cleaned up, and confirms no `.mimik` or `steps.json` files are created.
   - **Screenshot annotation & zoom crop:** synthetic BGRA buffer + normalized click coordinates produce valid PNGs (`screenshots/step-001.png`), with click highlight ring pixels at the expected coordinates and bounded crop dimensions at screen edges/corners.
   - **Output folder resolution:** tests both `InsidePackage` (`<pkg>.screencraft\guide\`) and `Custom` (`<custom_dir>\Guide <timestamp>\`, with collision suffix if a folder already exists).
   - **Prefs backward compatibility & model list persistence:** loading an existing `settings.json` without `guide` fields succeeds with `GuidePrefs::default()` (`enabled: false`, `ai_enabled: false`, default `ai_models`, and no `ai_api_key` field serialized). Saving `ai_model`, adding a custom model to `ai_models`, and deleting models (including deleting the currently selected model or emptying the list) persist accurately.

2. **Secure key storage tests (`crates/app/src/secrets.rs`)**
   - Round-trip save → read → overwrite → delete against Windows Credential Manager using a dedicated test target name (e.g., `ScreenCraft/TestOpenRouterApiKey`) so it never touches a real user key, with cleanup on drop.
   - Env-var fallback precedence (`OPENROUTER_API_KEY` / `OPENAI_API_KEY`) when no stored credential exists.

3. **Mock OpenRouter / OpenAI-compatible HTTP tests (`crates/engine/tests/guide_ai.rs`)**
   - Local loopback HTTP server (`std::net::TcpListener`) returning canned Chat Completions JSON:
     - **Context-only mode:** verifies the request payload contains no image/base64 data, includes action/typed text/UIA context, and atomically updates `guide.md` when the response arrives.
     - **Vision mode:** verifies the request payload includes a downscaled base64 image crop.
     - **Error & offline handling:** 401 unauthorized, 429 rate limit, 500 server error, and connection refused all retain the immediate rule-based step text in `guide.md` without failing or blocking recording, and never log the API key.
     - **Stop drain timeout:** a slow mock response exceeding the drain timeout still exits cleanly with rule-based fallback text.

4. **Engine & synthetic recording integration tests (`crates/engine/tests/record_synthetic.rs`)**
   - Extend `record_synthetic` (or add a companion `record_synthetic_with_guide` test) injecting synthetic clicks, shortcuts, and typed text while recording:
     - Verifies `screen.mp4` decodes normally.
     - Verifies `guide/guide.md` and `guide/screenshots/step-*.png` exist and match the injected steps.
     - Verifies a full bounded channel (`try_send`) never stalls or drops video encoding.

5. **Windows end-to-end & release regression tests**
   - Run `ScreenCraft.exe` with `SCREENCRAFT_AUTORECORD=<seconds>` and guide enabled; inspect `%LOCALAPPDATA%\ScreenCraft\screencraft.log` (no errors, no leaked API key), `%USERPROFILE%\Videos\ScreenCraft\*.screencraft\guide\guide.md`, and generated PNGs.
   - Standard pre-installer checks from `AGENTS.md`:
     - `cargo test --release -p screencraft-encode --test roundtrip h264_mp4_roundtrip_decodes`
     - `cargo test --release -p screencraft-engine --test record_synthetic`
