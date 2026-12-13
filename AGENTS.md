# Repository Guidelines

## Project Overview
Concat is a free, open-source, cross-platform video editor for macOS, Windows, Linux, and Android (AGPL-3.0-or-later, with MIT-0 contributor licensing per `CLA.md`). It provides a Rust media/render/export engine, a Slint + Skia desktop UI (`concat`), a Kotlin/Jetpack Compose Android app (`android-native/`), a CLI (`concat-cli`), a JSON-RPC socket server (`concat-server`), and an embedded MCP server (`concat-mcp`, `concat --mcp`).

## Architecture & Data Flow
- **One-Way Crate Dependency DAG (`src/crates/`)**:
  ```text
  concat -> concat-speech -> concat-host -> {concat-export, concat-doc, concat-media, concat-render, concat-effects, concat-text, concat-vision, concat-import, concat-sched, concat-worker} -> concat-core
  concat-cli / concat-mcp -> concat-server -> concat-api -> concat-host
  concat-mobile -> {concat-api, concat-host}
  ```
  Never introduce reverse dependencies (e.g., `concat-core` must remain `std`-only and never depend on `concat-media`).
- **Core Engine & Document Model**:
  - `concat-core`: Zero-dependency vocabulary (`Rational`/`FrameRate`/`TimeRange`, generational `arena`, RGBA8 `Frame`/`Signal`, `Timeline`/`Track`/`Clip`, `SpeedCurve`, `Halt`).
  - `concat-doc`: Immutable `Document<Model>` snapshots, transactional `Draft` (`commands::apply`/`run`), `History` undo/redo, integer `Tick` (`705_600_000` ticks/sec), typed non-reusable `TypedId`s, multi-track video audio placement (`commands/clips.rs` `spawn_extra_audio_tracks`: Track 1 stays on the video clip, Tracks 2..N spawn as unlinked `Take::Sound` clips on free lanes), and atomic save.
  - `concat-media`: Only crate linking FFmpeg 7+ (`ffmpeg-the-third`, without `libavdevice`); handles `Decoder`/`Encoder` (`RateMode::{Vbr, Cbr, Average, Cqp}`, `hardware: bool` toggle with `VideoCodec::ten_bit_available_for`), `ReaderPool`/`FrameCache`/`Prefetcher`, `resvg`, and Android NDK `MediaCodec` AAC.
  - `concat-render` & `concat-effects`: Pure `plan::plan_frame` -> `FramePlan` executed by `WgpuCompositor` (`wgpu` 30) or `CpuCompositor` fallback; built-in effects under `concat-effects/packages/` (`effect.toml`, WGSL shaders validated via `naga`, FFmpeg audio templates) plus downloadable Hub packs (`concat-host/src/packs.rs`).
  - `concat-text` & `concat-stretch`: Pure-Rust text/shape rasterization (`fontdb`, `rustybuzz`, `tiny-skia`) and pitch-preserving audio time-stretching (vendored Bungee + PFFFT).
  - `concat-vision`, `concat-infer`, `concat-speech`: Local AI models via ONNX Runtime (`ort`) and `whisper-rs` (transcription, Kokoro/Chatterbox/Pocket TTS, DeepFilterNet 3 voice isolation, cutout/stabilize/enhance).
- **Host, Workers, & UI Data Flow**:
  - **Edits**: UI (`concat/src/studio.rs`, `studio/{crop.rs,paste_settings.rs,review.rs}`) or `concat-api` dispatches `concat_doc::commands::Command` -> `Session` (`concat-host`) -> `Draft` validation -> immutable `Document<Model>` in `History`.
  - **Preview & Audio Playback**: `Host::start` (`concat/src/host.rs`) shares one `wgpu::Device` (`concat/src/gpu.rs`) between Slint Skia (`unstable-wgpu-30`) and `Monitor` (`concat-host/src/preview.rs`) for zero-readback GPU preview. Ordinary playback ticks use lightweight `Studio::publish_playhead` (`studio/publish.rs`) rather than full `publish_lanes`. Real-time multitrack audio (`concat-host/src/playback.rs`) uses block-based `mix_block` with a 48 kHz slice fast path (`Pcm::mix_aligned_gain`), control-rate gain ramping, non-fatal `cpal::ErrorKind::{Xrun, DeviceChanged, RealtimeDenied}` handling, and `failed_keys` decode memoization.
  - **Export**: Desktop exports spawn `concat --worker export` (`concat-host/src/export_apart.rs`, `concat-worker`) over stdin/stdout JSON lines with heartbeat/freeze detection and automatic CPU-fallback retry on GPU driver stall. Export UI (`panes/export.rs`, `ui/dialogs/export.slint`) defaults to `RateMode::Cqp` (QP 20) with a Bitrate toggle and Hardware Acceleration switch (`hardware: bool`).
  - **API & MCP**: `concat-api` is the single JSON-RPC 2.0 dispatcher (`schemars` schemas behind `schema` feature); `concat-server` serves it over TCP/Unix sockets with token auth; `concat-mcp` adapts `contract_schema()` for stdio MCP (`concat --mcp [auto|window|headless]`).

## Key Directories
- `src/crates/`: All 23 Rust workspace crates (`concat-core`, `concat-media`, `concat-doc`, `concat-render`, `concat-effects`, `concat-text`, `concat-stretch`, `concat-export`, `concat-host`, `concat-sched`, `concat-worker`, `concat-log`, `concat-vision`, `concat-infer`, `concat-speech`, `concat-import`, `concat-api`, `concat-server`, `concat-mcp`, `concat-cli`, `concat-mobile`, `concat`, `concat-corpus`).
- `src/patches/`: Vendored crate patches (`i-slint-renderer-skia`, `whisper-rs-sys`, `wgpu-hal`) wired via `[patch.crates-io]` in `src/Cargo.toml`.
- `src/corpus/cases/`: Deterministic end-to-end JSON test projects for `concat-corpus`.
- `android-native/`: Kotlin + Jetpack Compose Android app (`app/`), Rust/NDK build script (`build-rust.sh`), and UniFFI host CLI (`uniffi-bindgen/`).
- `scripts/` & `scripts/ci/`: Locale/model validators (`locales.py`, `models.py`), local GPU check (`gpu-check.sh`), dependency fetchers (`fetch.sh`, `deps.lock`), ISA/page-size checks, and platform smoke scripts.
- `.github/workflows/`: CI (`ci.yml`), Linux dev AppImage (`appimage-dev.yml`), desktop release builds (`build-app.yml`), Android builds/emulator smoke (`mobile.yml`), Nix (`nix.yml`), model mirroring (`models.yml`), CLA/DCO (`terms.yml`), and release publishing (`release.yml`).
- `models/manifest.toml`: Authoritative downloadable AI model manifest.
- `docs/` & `assets/`: Documentation (`docs/MCP.md`, `docs/LOGGING.md`, `docs/KEYBOARD_SHORTCUTS.md`, translated READMEs) and packaging/brand assets.

## Build & CI Policy (GitHub Actions Only — No Exceptions)
Due to limited local device resources (heavy Rust + Slint + Skia + FFmpeg + `whisper.cpp` + ONNX Runtime + Android NDK builds):
- **NEVER run `cargo`, `rustc`, or any Rust build/test/check/clippy/fmt command on this machine — no exceptions.** All builds, tests, checks, formatting, packaging, and full test/corpus/mobile suites run ONLY on GitHub Actions. Push to a feature branch / PR or trigger the appropriate workflow (`ci.yml`, `build-app.yml`, `mobile.yml`, `nix.yml`) via GitHub Actions, then follow the run with `gh run watch` / `gh run view`.
- **This overrides any task brief, plan, or skill that tells you to run a local cargo command for verification** — including "light local checks" and TDD "run the test to verify failure". If a verification step needs a local run, do NOT run it — say so and ask the user instead.
- **Local checks allowed**: only non-Rust, lightweight validation:
  ```sh
  python3 scripts/locales.py --check
  python3 scripts/models.py --check
  ```

## Development Commands (CI & Reference)
Run inside `src/` unless noted. **These commands run on GitHub Actions ONLY — they document what CI runs, they are NOT permission to run them on the local machine:**
```sh
cargo fmt --check                                             # Format check
cargo clippy --workspace --exclude concat --all-targets -- -D warnings
cargo clippy -p concat --lib --profile test -- -D warnings
cargo nextest run --workspace --profile ci -E 'not package(concat-corpus)'
cargo nextest run --workspace --profile ci -E 'package(concat-corpus)'
cargo test --workspace --doc
cargo run --profile quick -p concat                           # Fast iterative GUI build
cargo build --profile app -p concat                           # Shipping binary (fat LTO, abort, stripped)
cargo run -p concat-cli -- probe <file>                       # Headless CLI
```
Repo-root validation scripts:
```sh
python3 scripts/locales.py --check    # Sync & validate UI/README strings (27 languages)
python3 scripts/models.py --check     # Validate models/manifest.toml vs Rust model tables
```

## Code Conventions & Common Patterns
- **Exact Time**: Use `concat_core::time::Rational` (engine) and `concat_doc` integer `Tick` (`705_600_000`/s), never `f64`, for timestamps/cuts. `serde_json` uses `float_roundtrip` workspace-wide.
- **Threads, Not `async`**: The render/export pipeline is CPU/GPU-bound; use `std::thread`, `concat-sched` lanes (`Frame`, `Save`, `Foreground`, `Prefetch`, `Background`, `Io`), and `slint::invoke_from_event_loop`.
- **Handles, Not Pointers**: Graph/timeline structures use generational arena handles (`concat_core::arena`, `TypedId`).
- **Shallow Generics & Simplicity**: Prefer concrete types until three call sites require abstraction; avoid cleverness.
- **Logging & Docs**: Log through the `log` facade (`log::info!`, `log::warn!`, `log::error!`, controlled by `CONCAT_LOG=debug`), never `println!`/`eprintln!` in app/engine paths. `missing_docs = "warn"` is enabled workspace-wide.
- **File Headers**: Every new source file must start with:
  ```rust
  // SPDX-License-Identifier: AGPL-3.0-or-later
  // SPDX-FileCopyrightText: 2026 Jareer Abdullah
  ```
  Do not add third-party copyleft (GPL/AGPL/LGPL) code; only permissive third-party code (MIT/BSD/Apache-2.0/zlib/ISC) is allowed per `CONTRIBUTING.md`.
- **Locale & Model Sync**: Any UI string change requires running `python3 scripts/locales.py`; any downloadable model change requires updating both `models/manifest.toml` and the corresponding Rust model table, verified with `python3 scripts/models.py --check`.

## Important Files
- `src/Cargo.toml` & `src/.cargo/config.toml`: Workspace dependencies, `quick`/`app`/`release` profiles, `[patch.crates-io]`, and `cargo dev` alias.
- `src/rust-toolchain.toml`: Pinned Rust toolchain (`1.95.0` with `rustfmt` and `clippy`).
- `src/README.md`, `CONTRIBUTING.md`, & `docs/ARCHITECTURE.md`: Engine architecture map, Mermaid system diagrams, Sharp Edges, and contribution/licensing rules.
- `src/crates/concat/src/main.rs` & `src/crates/concat/src/lib.rs`: Desktop binary entrypoint and UI/host wiring.
- `src/crates/concat-api/src/lib.rs` & `src/crates/concat-mcp/src/lib.rs`: Authoritative JSON-RPC API and MCP schema adapter.
- `android-native/app/build.gradle.kts` & `android-native/build-rust.sh`: Android Gradle config (`Dual-bridge` UniFFI vs fake bridge) and NDK Rust build script.
- `flake.nix`: Pinned Nix build and `devShells.default` for Linux `x86_64` and `aarch64`.

## Runtime & Tooling Preferences
- **Rust**: `1.95.0` (`edition = "2024"`).
- **Native Dependencies (CI / Build)**: FFmpeg 7+ (CI uses FFmpeg 8.1 BtbN/LGPL builds), ONNX Runtime `1.28.0` (`1.23.2` on Intel macOS), CMake, C++20 compiler, Slint `1.19.1` (patched Skia renderer), `cargo-nextest`.
- **Android**: AGP `8.7.3`, Kotlin `2.1.0`, JVM 17, `compileSdk = 35`, `minSdk = 26`, NDK `28.2.13676358`, `cargo-ndk`, UniFFI `0.32.2`, 16 KB ELF page alignment enforced (`check-16k-pages.py`).

## Testing & QA
- **Unit & Integration Tests**: Workspace crates use standard Rust tests + `proptest` (`concat-doc`) executed via `cargo nextest run --profile ci` (`src/.config/nextest.toml`).
- **End-to-End Corpus (`concat-corpus`)**: Drives `concat-api` + GPU compositor over `src/corpus/cases/*`, verifying frame codes, save/reopen parity, twin-edit parity, cancellation (`tests/cancel.rs`), and NV-FLIP golden diffs (serialized via `corpus` test-group `max-threads = 1`).
- **Platform Smoke & Packaging QA**: Enforced in GitHub Actions via `scripts/ci/smoke-{linux.sh,macos.sh,windows.ps1,android.sh}`, `isa-scan.sh`, `check-min-os.sh`, and `check-16k-pages.py`.

## Contribution, Build & Privacy Rules
1. **Always Build on GitHub Actions**: Because the local device has limited compute/memory, never run `cargo` or `rustc` locally — run all Rust builds, fmt, clippy, tests, corpus, packaging, and Android builds on GitHub Actions only. Only non-Rust checks (`python3 scripts/locales.py --check`, `python3 scripts/models.py --check`) run locally.
2. **Session Branch & PR Workflow**: Every work session that modifies repository files must create a new dedicated branch from `main`. Never push directly to protected `main`; merge changes via Pull Request once GitHub Actions CI passes, and delete unused merged feature branches afterward (local and remote), never deleting `main`.
3. **Commit Cadence & Sign-off**: Create clean, focused commits after completing a task, signed off (`git commit -s -m "..."`, required by `CONTRIBUTING.md` and `.github/workflows/terms.yml`).
4. **Clarification**: Ask clarifying questions before modifying code when requirements or scope are ambiguous.
5. **No Private Information in Git**: Never commit files or code containing private or sensitive information (credentials, API keys, tokens, passwords, emails, local home/filesystem paths, personal workflow notes, or `private.md`).
6. **Clean Repository Hygiene**: Never commit local scratchpads, temporary logs, databases, or generated AI artifacts (`progress.db`, `libs/`, `Plan/`, `.superpowers/`). `AGENTS.md` (containing only public repository guidelines) is the only committed agent instruction file.
