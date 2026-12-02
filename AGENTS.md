# Agent notes

## Builds

The owner compiles through an agent. **Build locally on this Windows machine** with:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
```

Pass `-Fast` for quicker `--profile fast` dev builds.

- **Toolchain on this machine:** Rust stable MSVC (rustup), Visual Studio 2026 Build Tools with the C++ workload, CMake, LLVM (libclang), NSIS, and sccache. Don't reinstall them. If one is missing, install it with `winget install --id <Kitware.CMake | LLVM.LLVM | NSIS.NSIS | Mozilla.sccache> -e`. Some of these show a Windows admin (UAC) prompt that only the owner can approve.

- **Caching:** keep `target\` between builds and never run `cargo clean` unless a build is broken. The script turns on sccache (cache in `%LOCALAPPDATA%\sccache`, 20 GB) for C/C++ dependencies (`whisper.cpp`, `libopus`) when sccache is on PATH—not for `rustc` (`RUSTC_WRAPPER` is cleared to avoid Windows' 32 KB command-line limit with `whisper-rs-sys`).
- **Tests worth running before an installer (from the repo root):** `cargo test --release -p screencraft-encode --test roundtrip h264_mp4_roundtrip_decodes` and `cargo test --release -p screencraft-engine --test record_synthetic`. They exercise Media Foundation encode/decode and a full synthetic recording.
- **After changes:** if app is closed, run `scripts\build-windows.ps1` and notify the owner.
- **Cloud fallback:** the GitHub Actions workflow [build-windows.yml](.github/workflows/build-windows.yml) (`workflow_dispatch`, branch `ci/windows-installer` on `truevis/ScreenCraft`) builds the same installer and runs the same tests. Use it when the local toolchain is unavailable: `gh workflow run build-windows.yml --ref ci/windows-installer`, then `gh run download`.

## Testing the app

- Installing: `build-windows.ps1` automatically copies `ScreenCraft.exe` and `screencraft-mcp.exe` to `%LOCALAPPDATA%\Programs\ScreenCraft` (close any running `ScreenCraft.exe` first), or you can run the installer with `/S` (installs per user to `%LOCALAPPDATA%\Programs\ScreenCraft`).
- The recorder bar excludes itself from screen capture (`WDA_EXCLUDEFROMCAPTURE`), so screenshots and computer use can't see it. For a scripted recording test, run with `SCREENCRAFT_AUTORECORD=<seconds>` (and optionally `SCREENCRAFT_AUTORECORD_MODE=camera`): it records the main display (or camera), stops and quits.
- Results and errors go to `%LOCALAPPDATA%\ScreenCraft\screencraft.log`. Recordings are saved under `%USERPROFILE%\Videos\ScreenCraft\*.screencraft\screen.mp4`; check them with `ffprobe` (installed through winget).
- Settings: `%APPDATA%\ScreenCraft\settings.json` (`bar_anchor` = the remembered position of the recorder bar).

## Scope

- Windows only. Don't spend effort on macOS or Linux code paths.
- Review notes and plans go in `notes/`.
- Update `README.md` after feature changes.
