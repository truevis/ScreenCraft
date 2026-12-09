# Architecture Note: Unified Typed Command Layer for Editor UI & MCP

Status: design note only. No Rust code has changed.

## 1. Current State

Today, ScreenCraft mutates `Project` (`screencraft-core`) through two independent code paths with different abstractions, defaults, and persistence behavior:

- **Desktop Editor (`crates/app/src/editor/`)**
  - `EditorState` ([`mod.rs`](../crates/app/src/editor/mod.rs), [`actions.rs`](../crates/app/src/editor/actions.rs)) exposes UI-driven methods (`auto_jump_cuts`, `clear_jump_cuts`, `toggle_jump_cut`, `ease_all`, `freeze_at_playhead`, `cut_source_ranges`, `restore_source_ranges`, `take_caption_results`, `add_music`, `import_srt`, `auto_zoom`, `add_zoom_at_playhead`, `add_layout`, `add_annotation`, `add_caption`, `split_at_playhead`, `duplicate_selected`, `delete_selected`).
  - Mutations run inside ad-hoc closures passed to `EditorState::edit` / `EditorState::edit_keyed`, which clone the entire `Project` before and after to maintain `undo: Vec<Project>` / `redo: Vec<Project>` (capped at 200 snapshots, coalesced within 250 ms / 900 ms for keyed drags).
  - Pure slice/project math (`ease_speed_changes`, `freeze_at`, `apply_idle`, `new_annotation`, `ripple_music`, `out_to_src`, `src_to_out`) lives in [`crates/app/src/editor/ops.rs`](../crates/app/src/editor/ops.rs), unreachable from `screencraft-mcp`.
- **Headless MCP Server (`crates/mcp/src/lib.rs`)**
  - `McpServer` parses raw `serde_json::Value` arguments in `call_tool` across 13 tools (`list_projects`, `get_project_summary`, `list_capture_sources`, `start_recording`, `stop_recording`, `trim_or_cut`, `set_clip_speed`, `add_zoom`, `add_annotation`, `apply_preset`, `generate_captions`, `render_frame`, `export_video`).
  - Mutating tools call `resolve_package()` → `pkg.load_project()` → mutate `Project` → `pkg.save_project(&project)` directly on disk.

### Observed Gaps

1. **Duplicated & diverging mutation logic**:
   - `crates/mcp/src/lib.rs` defines its own `delete_ranges`, `trim_to_range`, and `set_range_speed`, separate from `crates/app/src/editor/ops.rs` and `screencraft_core::transcript`.
   - `McpServer::tool_add_annotation` builds `Annotation` defaults inline (kind-specific `x`/`y`/`w`/`h`/`color`/`fill`/`anim`), whereas `EditorState::add_annotation` uses `ops::new_annotation`.
   - `McpServer::tool_stop_recording` / `tool_add_zoom` duplicate `AutoZoomOptions` and `JumpCutSettings` wiring used in `EditorState::auto_zoom` and `EditorState::auto_jump_cuts`.
2. **Feature asymmetry**:
   - UI-only operations (`ease_all`, `freeze_at_playhead`, `split_at_playhead`, `add_layout`, `add_caption`, `add_music`, `ripple_music`) are absent from MCP.
   - MCP-only operations (`trim_to_range`, `delete_ranges`, `set_range_speed`, partial `camera` JSON merge in `tool_apply_preset`) are absent from `ops.rs`.
3. **No live editor synchronization**:
   - When the desktop app has a `.screencraft` package open, headless `McpServer` writes to `project.json` on disk behind `EditorState`'s back. The open window neither refreshes nor records the change in its undo stack, and a subsequent auto-save (`dirty_since`) can overwrite the MCP edit.
4. **Untyped dispatch & coarse undo**:
   - MCP lacks typed request/response structs outside manual `serde_json::Value` field extraction, while `EditorState` cannot attach command metadata (labels, coalescing keys, or selection hints) to mutations.

---

## 2. Target Architecture: `EditorCommand` in `crates/core`

`screencraft-core` (`crates/core/Cargo.toml`) already holds `Project` and depends only on `serde` and `serde_json`. Placing a pure, serializable `EditorCommand` layer in `crates/core/src/command.rs` lets both `crates/app` and `crates/mcp` share one validated mutation semantics without pulling in `eframe`, `wgpu`, or `screencraft-engine`.

### Core Types (`crates/core/src/command.rs`)

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EditorCommand {
    // Timeline / Slices
    CutRanges { ranges: Vec<[f64; 2]> },
    RestoreRanges { ranges: Vec<[f64; 2]> },
    DeleteRanges { ranges: Vec<[f64; 2]>, ripple_music: bool },
    TrimToRange { start_ms: f64, end_ms: f64 },
    SetClipSpeed { target: SpeedTarget, speed: f64 },
    ApplyJumpCuts { ranges: Vec<[f64; 2]> },
    ClearJumpCuts,
    ToggleSliceDisabled { slice_ids: Vec<String> },
    EaseSpeedChanges { ramp_ms: f64, only_index: Option<usize> },
    FreezeAt { out_ms: f64, hold_ms: f64 },
    SplitAt { out_ms: f64, target: Option<SelRef> },

    // Zooms, Layouts, Annotations, Captions, Music
    SetZooms { zooms: Vec<ZoomRegion>, replace: bool },
    AddZoom(AddZoomArgs),
    AddLayout { start_ms: f64, end_ms: f64, layout: String },
    AddAnnotation(AddAnnotationArgs),
    AddSubtitles { items: Vec<SubtitleInput>, replace: bool },
    AddMusicClip(MusicClipInput),
    DeleteItems { kind: ItemKind, ids: Vec<String> },

    // Styles & Config
    ApplyPreset {
        preset: Option<String>,
        user_presets: Vec<(String, serde_json::Value)>,
        aspect_ratio: Option<String>,
        subtitle_style: Option<String>,
        camera_patch: Option<serde_json::Value>,
    },

    // Escape hatch for continuous UI drags (e.g. slider/preview drag) until granularized
    Batch(Vec<EditorCommand>),
}
```

### Pure Execution Contract

Separate **I/O & analysis** (audio level extraction, Whisper transcription, file pickers, image resizing into the package directory) from **deterministic project mutation**:

```rust
pub struct CommandContext<'a> {
    pub next_id: &'a mut dyn FnMut(&str) -> String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub changed: bool,
    pub audio_changed: bool,
    /// Newly created entity IDs (e.g. for UI auto-selection).
    pub created_ids: Vec<String>,
    /// Optional suggested selection/tab after UI execution.
    pub select: Option<SelRef>,
}

pub fn apply_command(
    project: &mut Project,
    cmd: &EditorCommand,
    ctx: &mut CommandContext<'_>,
) -> Result<CommandOutcome, String>
```

- **Pure & synchronous**: `apply_command` never touches the filesystem, GPU, or audio threads.
- **Shared timeline math**: Move `out_to_src`, `src_to_out`, `region_at`, `new_annotation`, `ease_speed_changes`, `freeze_at`, `ripple_music` (from `crates/app/src/editor/ops.rs`) and `delete_ranges`, `trim_to_range`, `set_range_speed` (from `crates/mcp/src/lib.rs`) into `crates/core` so both UI and MCP execute identical geometry and edge-case clamping.
- **Side-effectful workflows stay in `engine` / `app` / `mcp`**:
  - *Audio silence detection*: `screencraft_engine::jumpcuts::audio_levels` + `find_silences` computes `ranges`, then dispatches `EditorCommand::ApplyJumpCuts { ranges }`.
  - *Auto-zoom*: `screencraft_core::zoom::generate(&input, ...)` computes `zooms`, then dispatches `EditorCommand::SetZooms { zooms, replace }`.
  - *Captions*: `whisper` / `srt::parse` produces `Vec<SubtitleInput>`, then dispatches `EditorCommand::AddSubtitles { items, replace }`.
  - *Image / music assets*: `save_annotation_image` / `music::import` writes media into the package folder, then dispatches `AddAnnotation` / `AddMusicClip` with the package-relative filename.

### Adapter Pattern (UI & MCP)

- **UI (`EditorState::dispatch`)**: Wraps `apply_command` inside `edit_keyed`, updates `Sel` from `CommandOutcome::select`, triggers `changed(outcome.audio_changed)`, and restarts audio if `audio_changed`.
- **MCP (`McpServer`)**: Deserializes tool arguments into typed `EditorCommand` (or runs the engine pre-step first), executes `apply_command`, saves `project.json` (or forwards over the live control channel when connected), and serializes `CommandOutcome` + updated summary fields.

---

## 3. Undo / Redo Integration

`EditorState` currently stores full `Project` snapshots in `undo: Vec<Project>` and `redo: Vec<Project>` (`crates/app/src/editor/mod.rs`). That snapshot model is simple and already guards against partial-mutation bugs, so the command layer can integrate cleanly in two stages:

1. **Phase A (Immediate, zero risk) — Metadata-enriched snapshots**:
   - Keep `undo: Vec<UndoEntry>` where `UndoEntry` holds `{ before: Project, label: &'static str, coalesce_key: Option<String>, command: Option<EditorCommand> }`.
   - `EditorCommand::label()` supplies human-readable undo labels (e.g., `"Auto jump cuts"`, `"Freeze frame"`, `"Add annotation"`) for UI tooltips/menus ("Undo Freeze frame").
   - `EditorCommand::coalesce_key()` replaces ad-hoc string keys in `edit_keyed` for continuous inspector drags (e.g., `"zoom_scale:<id>"`, `"annot_rect:<id>"`).
   - `CommandOutcome::audio_changed` feeds `EditorState::changed(audio_changed)` directly without needing `Self::audio_differs(&after, &before)` on every edit (though `audio_differs` can remain as a debug assertion).
2. **Phase B (Optional) — Inverse / Command-sourced history**:
   - If memory pressure from 200 cloned `Project` structs becomes noticeable on large subtitle projects, `EditorCommand` + `before` diffing allows compact inverse commands or selective field snapshots while preserving the `dispatch(EditorCommand)` API unchanged.

---

## 4. Optional Live Window Control Channel

When the user has a `.screencraft` project open in `ScreenCraft.exe` and invokes `screencraft-mcp` from an AI client, MCP edits should update the live window instead of racing with it on `project.json`.

### Transport & Discovery (Windows)

- **Local IPC**: Named pipe (`\\.\pipe\screencraft-control-<pid>` or a per-workspace/per-project lockfile) or localhost loopback JSON-RPC socket (`127.0.0.1:<ephemeral_port>`) advertised via `%LOCALAPPDATA%\ScreenCraft\active-editors.json` (mapping canonical `package.dir` → `{ pid, endpoint, token }`).
- **Lifecycle**:
  - `EditorState` registers its package path on open and unregisters on close/drop (plus stale-PID pruning on lookup).
  - Protocol uses the same `EditorCommand` JSON schema (`serde` tagged enum) plus a small query/transport envelope:
    - `Ping` / `GetState` (returns live `Project`, `playhead_ms`, `dirty`)
    - `Execute(EditorCommand)` → runs `EditorState::dispatch(cmd)` on the UI thread via an `mpsc::Sender<ControlRequest>` polled in `EditorState::update`, automatically pushing onto `EditorState::undo`, refreshing `RenderTrack` / preview, and marking `dirty` (or saving immediately if requested).
    - `Undo` / `Redo` / `Save` / `Seek { out_ms }` (optional live preview control).

### Fallback Behavior

- **Project not open in GUI** (or pipe unreachable): `McpServer` falls back transparently to its existing headless disk flow (`Package::open` → `load_project` → `apply_command` → `save_project`).
- **Conflict safety**: Because `EditorCommand` is `Serialize + Deserialize`, the exact same command struct runs either in-process (headless) or across IPC (live GUI), guaranteeing identical validation and project mutations in both modes.

---

## 5. Migration Phases

1. **Phase 1 — Extract pure `ops` into `crates/core` (no behavior change)**
   - Move `ops.rs` pure slice/annotation/ripple helpers (`ease_speed_changes`, `freeze_at`, `apply_idle`, `new_annotation`, `ripple_music`, `out_to_src`, `src_to_out`, `region_at`) and `crates/mcp/src/lib.rs` slice helpers (`delete_ranges`, `trim_to_range`, `set_range_speed`) into `crates/core/src/ops.rs` (or `timeline.rs` / `scene_ops.rs`).
   - Point both `crates/app/src/editor/ops.rs` and `crates/mcp/src/lib.rs` to the shared core functions; keep existing unit tests passing.
2. **Phase 2 — Introduce `EditorCommand` & `apply_command` in `crates/core`**
   - Define `EditorCommand`, `CommandContext`, and `CommandOutcome` in `crates/core/src/command.rs`.
   - Cover all discrete mutations shared by `actions.rs`, `mod.rs`, and `crates/mcp/src/lib.rs` first (`CutRanges`, `RestoreRanges`, `DeleteRanges`, `TrimToRange`, `SetClipSpeed`, `ApplyJumpCuts`, `ClearJumpCuts`, `ToggleSliceDisabled`, `EaseSpeedChanges`, `FreezeAt`, `SplitAt`, `AddZoom`, `SetZooms`, `AddAnnotation`, `AddLayout`, `AddSubtitles`, `AddMusicClip`, `ApplyPreset`).
   - Add unit tests in `crates/core` verifying round-trip serialization and invariants (slice ordering, ID uniqueness, `ripple_music`).
3. **Phase 3 — Adopt `EditorState::dispatch` in `crates/app`**
   - Route `crates/app/src/editor/actions.rs` and discrete operations in `crates/app/src/editor/mod.rs` through `EditorState::dispatch(EditorCommand)`.
   - Keep `edit_keyed` for continuous pointer/slider drags (`panels.rs`, `timeline.rs`) until inspector controls emit keyed `EditorCommand` variants where worthwhile.
4. **Phase 4 — Route `McpServer` tools through `EditorCommand`**
   - Refactor `tool_trim_or_cut`, `tool_set_clip_speed`, `tool_add_zoom`, `tool_add_annotation`, `tool_apply_preset`, `tool_generate_captions`, and `tool_stop_recording` post-processing to construct `EditorCommand` values and call `apply_command`.
   - Expose newly shared capabilities as MCP tools (e.g., `ease_speed_changes`, `freeze_frame`, `split_at`, `add_camera_layout`, `delete_items`, `import_srt` / `export_srt`) with minimal glue.
5. **Phase 5 — Optional Live Editor Control Channel**
   - Add the lightweight IPC endpoint in `crates/app` and an `EditorTarget` (`Disk(Package)` vs `Live(ControlClient)`) abstraction in `crates/mcp`.
   - When a project is open in the desktop editor, MCP edits apply live with full undo/redo and instant preview refresh.
