# Concat Architecture

System architecture and data flow for Concat (local workspace `Corkcat`), a cross-platform video editor built in Rust with a Slint + Skia desktop UI, a Kotlin/Jetpack Compose Android app, a headless CLI, a JSON-RPC socket server, and an embedded MCP server.

---

## 1. System Context & Entry Points

Concat runs 100% locally on the user's machine. Four user/agent surfaces drive the same `concat-host` and `concat-api` core without duplicating edit or render logic.

```mermaid
flowchart TB
    User([Desktop / Mobile User])
    Agent([AI Agent / Script])

    subgraph Surfaces["Entry Points"]
        Desktop["Desktop GUI<br/>concat (Slint + Skia + wgpu)"]
        Android["Android App<br/>android-native (Kotlin + Compose)"]
        CLI["Headless CLI<br/>concat-cli (probe, render, api, serve)"]
        MCP["MCP Adapter<br/>concat --mcp (stdio)"]
    end

    subgraph Transport["API & Transport"]
        Server["Socket Server<br/>concat-server (TCP / Unix, token auth)"]
        API["JSON-RPC 2.0 Dispatcher<br/>concat-api (OpenProjects, schemars)"]
        UniFFI["UniFFI Bridge<br/>concat-mobile (cdylib + JNI)"]
    end

    subgraph Engine["Host & Engine"]
        Host["Application Host<br/>concat-host (Session, Monitor, Playback, Export)"]
        Worker["Subprocess Worker<br/>concat --worker export (JSON lines)"]
    end

    Media[(Media Files<br/>FFmpeg 7+)]
    Models[(Local AI Models<br/>Whisper, Kokoro, ONNX)]

    User -->|Interacts| Desktop
    User -->|Interacts| Android
    Agent -->|stdio MCP| MCP
    Agent -->|JSON-RPC| CLI
    Agent -->|TCP / Unix socket| Server

    Desktop -->|Direct commands & Monitor| Host
    Android -->|UniFFI| UniFFI
    UniFFI --> API
    UniFFI --> Host
    MCP -->|auto: window or headless| Server
    MCP -->|headless fallback| API
    CLI -->|in-process| API
    Server -->|serialized dispatch| API
    API --> Host

    Host -->|spawns| Worker
    Host --> Media
    Worker --> Media
    Host --> Models

    classDef actor fill:#FFE66D,stroke:#F08C00,stroke-width:2px,color:#000000
    classDef surface fill:#87CEEB,stroke:#1864AB,stroke-width:2px,color:#000000
    classDef transport fill:#E6E6FA,stroke:#5F3DC4,stroke-width:2px,color:#000000
    classDef engine fill:#90EE90,stroke:#2B8A3E,stroke-width:2px,color:#000000
    classDef store fill:#F8F9FA,stroke:#495057,stroke-width:2px,color:#000000

    class User,Agent actor
    class Desktop,Android,CLI,MCP surface
    class Server,API,UniFFI transport
    class Host,Worker engine
    class Media,Models store
```

---

## 2. One-Way Crate Dependency DAG

All 23 Rust crates under `src/crates/` follow a strict one-way dependency graph. `concat-core` is `std`-only and never depends on `concat-media` or higher layers.

```mermaid
flowchart TB
    subgraph UI_App["Desktop & Mobile Apps"]
        concat["concat<br/>(Slint UI, studio.rs, gpu.rs)"]
        concat_mobile["concat-mobile<br/>(UniFFI cdylib, Android Surface/AAudio)"]
    end

    subgraph Transports["CLI, Server & MCP"]
        concat_cli["concat-cli"]
        concat_mcp["concat-mcp"]
        concat_server["concat-server"]
        concat_api["concat-api"]
    end

    subgraph Orchestration["Host & Speech"]
        concat_speech["concat-speech<br/>(whisper-rs, Kokoro/Chatterbox, DeepFilterNet 3)"]
        concat_host["concat-host<br/>(Session, Monitor, Playback, export_apart)"]
    end

    subgraph Domain["Engine Subsystems"]
        concat_export["concat-export<br/>(flatten, render loop, audio mix)"]
        concat_doc["concat-doc<br/>(Document, Draft, History, Tick)"]
        concat_render["concat-render<br/>(plan_frame, WgpuCompositor, CpuCompositor)"]
        concat_effects["concat-effects<br/>(Catalogue, WGSL shaders, naga)"]
        concat_media["concat-media<br/>(FFmpeg 7+, ReaderPool, FrameCache)"]
        concat_text["concat-text<br/>(fontdb, rustybuzz, tiny-skia)"]
        concat_stretch["concat-stretch<br/>(Bungee C++20, PFFFT)"]
        concat_vision["concat-vision<br/>(cutout, stabilize, enhance)"]
        concat_infer["concat-infer<br/>(ort session cache)"]
        concat_import["concat-import<br/>(legacy JSON migration)"]
        concat_sched["concat-sched<br/>(lane scheduler, CancelToken)"]
        concat_worker["concat-worker<br/>(subprocess isolation, heartbeat)"]
        concat_log["concat-log<br/>(rotating crash-safe logs)"]
    end

    subgraph Foundation["Foundation"]
        concat_core["concat-core<br/>(std-only: Rational, arena, Frame, Timeline)"]
    end

    subgraph Verification["End-to-End Verification"]
        concat_corpus["concat-corpus<br/>(52 golden cases, NV-FLIP, cancel)"]
    end

    concat --> concat_speech
    concat --> concat_host
    concat --> concat_server
    concat --> concat_mcp
    concat --> concat_worker

    concat_mobile --> concat_api
    concat_mobile --> concat_host

    concat_cli --> concat_server
    concat_cli --> concat_api
    concat_mcp --> concat_server
    concat_mcp --> concat_api
    concat_server --> concat_api
    concat_api --> concat_host

    concat_speech --> concat_host
    concat_speech --> concat_infer
    concat_speech --> concat_media

    concat_host --> concat_export
    concat_host --> concat_doc
    concat_host --> concat_media
    concat_host --> concat_render
    concat_host --> concat_effects
    concat_host --> concat_text
    concat_host --> concat_vision
    concat_host --> concat_import
    concat_host --> concat_sched
    concat_host --> concat_worker
    concat_host --> concat_log

    concat_export --> concat_render
    concat_export --> concat_effects
    concat_export --> concat_media
    concat_export --> concat_doc
    concat_export --> concat_stretch
    concat_export --> concat_text

    concat_effects --> concat_doc
    concat_render --> concat_core
    concat_vision --> concat_infer
    concat_vision --> concat_core
    concat_media --> concat_core
    concat_doc --> concat_core
    concat_import --> concat_doc
    concat_sched --> concat_core
    concat_worker --> concat_core
    concat_text --> concat_core
    concat_stretch --> concat_core
    concat_infer --> concat_core
    concat_log --> concat_core

    concat_corpus --> concat_api
    concat_corpus --> concat_host

    classDef app fill:#87CEEB,stroke:#1864AB,stroke-width:2px,color:#000000
    classDef transport fill:#E6E6FA,stroke:#5F3DC4,stroke-width:2px,color:#000000
    classDef host fill:#90EE90,stroke:#2B8A3E,stroke-width:2px,color:#000000
    classDef domain fill:#FFF3BF,stroke:#E67700,stroke-width:2px,color:#000000
    classDef core fill:#FFD8A8,stroke:#D9480F,stroke-width:2px,color:#000000
    classDef test fill:#F1F3F5,stroke:#495057,stroke-width:2px,color:#000000

    class concat,concat_mobile app
    class concat_cli,concat_mcp,concat_server,concat_api transport
    class concat_speech,concat_host host
    class concat_export,concat_doc,concat_render,concat_effects,concat_media,concat_text,concat_stretch,concat_vision,concat_infer,concat_import,concat_sched,concat_worker,concat_log domain
    class concat_core core
    class concat_corpus test
```

---

## 3. Runtime Data Flow: Edits, GPU Preview & Worker Export

Every edit is validated transactionally before entering `History`. Preview shares a single `wgpu::Device` between Slint Skia and `Monitor` for zero-readback GPU rendering, while desktop exports run in an isolated worker process with automatic CPU fallback.

```mermaid
sequenceDiagram
    participant Caller as UI / JSON-RPC / MCP
    participant Host as concat-host (Session)
    participant Doc as concat-doc (Draft & History)
    participant Monitor as Monitor (concat-host)
    participant GPU as Shared wgpu::Device
    participant Worker as concat --worker export

    Note over Caller,Doc: 1. Transactional Edit Flow
    Caller->>Host: Dispatch Command (e.g. split, addTextClip)
    Host->>Doc: commands::run(Draft, Command)
    Doc->>Doc: Validate Model invariants & compute TableChanges
    Doc-->>Host: Commit immutable Document<Model> to History
    Host-->>Caller: Updated snapshot + canUndo/canRedo

    Note over Monitor,GPU: 2. Zero-Readback GPU Preview
    Caller->>Monitor: Request frame at Tick
    Monitor->>Monitor: Decode via ReaderPool / Prefetcher
    Monitor->>GPU: plan_frame -> WgpuCompositor
    GPU-->>Caller: Present texture directly in Slint Skia surface

    Note over Caller,Worker: 3. Isolated Desktop Export
    Caller->>Host: Start export job
    Host->>Worker: Spawn subprocess (JSON lines over stdin/stdout)
    loop Per-frame render & heartbeat
        Worker->>Worker: concat-export -> WgpuCompositor -> FFmpeg Encoder
        Worker-->>Host: Heartbeat (2s) & export.progress
    end
    alt GPU driver crash or 30s freeze
        Host->>Worker: Respawn with CPU fallback policy
        Worker-->>Host: Retry on CpuCompositor
    end
    Worker-->>Host: export.done
```

---

## 4. Build, Packaging & GitHub Actions Pipeline

Because full Rust + Slint + Skia + FFmpeg + `whisper.cpp` + ONNX Runtime + Android NDK builds are resource-intensive, CI and release builds run on GitHub Actions.

```mermaid
flowchart LR
    PR[Feature Branch / PR] --> CI_Checks["ci.yml: checks<br/>cargo fmt, locales.py, models.py"]
    PR --> CI_Engine["ci.yml: engine (Linux)<br/>clippy, nextest, concat-corpus, doctests"]
    PR --> CI_Desktop["ci.yml: desktop<br/>macOS-15, Windows-2022/2025"]
    PR --> Mobile["mobile.yml: android<br/>arm64-v8a + x86_64 emulator smoke"]
    PR --> Nix["nix.yml: nix build<br/>flake.nix + ldd check"]

    Tag["Git Tag v*"] --> Release["release.yml"]
    Release --> CI_Engine
    Release --> BuildApp["build-app.yml<br/>macOS, Linux (.deb/.rpm/AppImage/Arch), Windows (.exe/.msi)"]
    Release --> MobileSign["mobile.yml (sign: true)<br/>APK + 16KB page check"]
    BuildApp --> Publish["Draft GitHub Release<br/>SHA256SUMS + manifest.json"]
    MobileSign --> Publish

    classDef trigger fill:#FFE66D,stroke:#F08C00,stroke-width:2px,color:#000000
    classDef ci fill:#87CEEB,stroke:#1864AB,stroke-width:2px,color:#000000
    classDef release fill:#90EE90,stroke:#2B8A3E,stroke-width:2px,color:#000000

    class PR,Tag trigger
    class CI_Checks,CI_Engine,CI_Desktop,Mobile,Nix ci
    class Release,BuildApp,MobileSign,Publish release
```

---

## 5. Crate & Module Reference

| Crate / Path | Role | Key Dependencies / Notes |
|---|---|---|
| `src/crates/concat-core` | Core vocabulary: `Rational`, `FrameRate`, `TimeRange`, `arena`, `Frame`, `Signal`, `Timeline`, `SpeedCurve`, `Halt` | `std`-only |
| `src/crates/concat-doc` | Immutable `Document<Model>`, `Draft`, `History`, integer `Tick` (`705_600_000`/s), `TypedId`, atomic save | `serde`, `serde_json` (`float_roundtrip`) |
| `src/crates/concat-import` | One-way importer for legacy Concat JSON projects | `concat-doc` |
| `src/crates/concat-media` | FFmpeg 7+ `Decoder`/`Encoder`, `ReaderPool`, `FrameCache`, `Prefetcher`, `resvg`, Android `MediaCodec` AAC | Only crate linking FFmpeg (`ffmpeg-the-third`) |
| `src/crates/concat-stretch` | Pitch-preserving audio time-stretching via `TimeMap` | Vendored Bungee (C++20) + PFFFT (C) |
| `src/crates/concat-effects` | Effect `Catalogue` (`effect.toml`, WGSL shaders, `.cube` LUTs, FFmpeg audio templates) | `naga` validation, embedded `BUILTIN_SOURCES` |
| `src/crates/concat-text` | Pure-Rust text, bidi, color emoji, and shape rasterization | `fontdb`, `rustybuzz`, `tiny-skia` |
| `src/crates/concat-render` | Pure `plan::plan_frame` -> `FramePlan`, `WgpuCompositor`, `CpuCompositor` fallback | `wgpu` 30 (optional `gpu` feature) |
| `src/crates/concat-vision` | Person/object segmentation, stabilization, enhancement | Built-in `selfie-256` + `concat-infer` |
| `src/crates/concat-infer` | Shared ONNX Runtime session cache (CoreML, DirectML, NNAPI, CPU) | `ort` `=2.0.0-rc.13` |
| `src/crates/concat-speech` | Whisper transcription, Kokoro/Chatterbox TTS, DeepFilterNet 3 voice isolation | `whisper-rs`, `ort`, `realfft` |
| `src/crates/concat-export` | Timeline flattening, transition resolution, render loop, single-pass audio mix | `concat-render`, `concat-media`, `concat-stretch` |
| `src/crates/concat-sched` | Cooperative lane `Scheduler` (`Frame`, `Save`, `Foreground`, `Prefetch`, `Background`, `Io`) | `CancelToken`, failure memoization |
| `src/crates/concat-worker` | Subprocess isolation (`--worker <name>`) with 2s heartbeat / 30s freeze detection | stdin/stdout JSON lines |
| `src/crates/concat-log` | Process-wide `log` backend (`CONCAT_LOG`), rotating crash-safe logs | Masks home directory as `~` |
| `src/crates/concat-host` | `Session`, `Monitor`, `Playback` (`cpal`), `export_apart::Export`, `models`, `templates` | `cpal`, `memmap2`, `ureq` + `rustls` |
| `src/crates/concat-api` | Single JSON-RPC 2.0 dispatcher + `schemars` contract schema | `concat-host`, `concat-doc`, `concat-export` |
| `src/crates/concat-server` | Multi-caller TCP/Unix socket server with constant-time token auth | `concat-api` |
| `src/crates/concat-mcp` | Stdio MCP adapter (`concat --mcp [auto\|window\|headless]`) | Derives tool schemas from `concat-api` |
| `src/crates/concat-cli` | Headless CLI (`probe`, `render`, `api`, `serve`, `preview`, `check`) | `concat-server`, `concat-api` |
| `src/crates/concat-mobile` | `cdylib` UniFFI (`0.32.2`) + Android `Surface`/`ANativeWindow`/`AAudio` JNI bindings | `uniffi`, `android-native/` |
| `src/crates/concat` | Desktop editor window (`ui/*.slint`, `studio.rs`, `host.rs`, `gpu.rs`, `platform.rs`) | `slint` `1.19.1` (patched Skia) |
| `src/crates/concat-corpus` | End-to-end GPU/CPU test harness over `src/corpus/cases/` | `concat-api`, `concat-host` (`gpu`) |

---

## 6. Key Architectural Invariants & Sharp Edges

- **Exact Time Representation**: `concat-core` uses `Rational` and `concat-doc` uses integer `Tick` (`705_600_000` ticks/sec). `serde_json` enables `float_roundtrip` workspace-wide so saved floats never drift across save/reopen cycles.
- **Threads, Not `async`**: Rendering and exporting are CPU/GPU-bound; concurrency uses `std::thread`, `concat-sched` lanes, and `slint::invoke_from_event_loop`.
- **Vendored Crate Patches (`src/patches/`)**: Three crates are patched via `[patch.crates-io]` in `src/Cargo.toml`: `i-slint-renderer-skia` (1.19.1 pixel-snapping and ClearType), `whisper-rs-sys` (0.15.0 `GGML_BACKEND_DL` + `GGML_CPU_ALL_VARIANTS`), and `wgpu-hal` (30.0.1 Vulkan BAR memory-budget fallback).
- **Android Dual-Bridge (`android-native/`)**: `app/build.gradle.kts` checks whether `uniffi` Kotlin bindings exist; without them it compiles `FakeEngineBridge` for UI iteration, while release builds require `build-rust.sh` + `uniffi-bindgen` (`NativeEngineBridge`).
- **Locale & Model Parity**: `scripts/locales.py --check` enforces parity across 27 languages (`locales/*.json`, `src/crates/concat/src/i18n.rs`, `docs/README.*.md`, and Android `strings.xml`), and `scripts/models.py --check` validates `models/manifest.toml` against Rust model tables.
