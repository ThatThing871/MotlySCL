# Contributing to MotlySCL

Thanks for taking the time to contribute. MotlySCL is a native Rust desktop SoundCloud client (`winit` + `glutin` + `egui_glow` + `rodio` + `rustls`) built to stay fast, predictable, and light on memory (~3.9 MB playing minimized to tray, ~34.9 MB with the window open on Windows 11).

---

## 1. Prerequisites & Local Build

All Rust sources live under `desktop/`.

### Windows (MSVC)
- [Rust stable](https://rustup.rs/) (`x86_64-pc-windows-msvc`)
- Visual Studio Build Tools with **Desktop development with C++** and Windows SDK (`rc.exe` is used by `desktop/build.rs` to embed the icon and version metadata)

```powershell
cd desktop
cargo run --locked
```

### Linux
Install the ALSA, D-Bus, and `pkg-config` development headers for your distro:

- **Debian / Ubuntu:**
  ```bash
  sudo apt-get install build-essential pkg-config libasound2-dev libdbus-1-dev
  ```
- **Fedora / RHEL:**
  ```bash
  sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel dbus-devel
  ```
- **Arch Linux:**
  ```bash
  sudo pacman -S base-devel pkgconf alsa-lib dbus
  ```

Then build and run:
```bash
cd desktop
cargo run --locked
```

### macOS (Apple Silicon & Intel)
- Xcode Command Line Tools (`xcode-select --install`)
- Rust stable (`aarch64-apple-darwin` and/or `x86_64-apple-darwin`)

```bash
cd desktop
cargo run --locked
```

To build a Universal `.app` and `.dmg` bundle from the repository root:
```bash
./scripts/build-macos.sh --universal --dmg
```

---

## 2. Verification Before Opening a PR

Run these checks inside `desktop/` before pushing:

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo check --locked --features demo-capture
```

If your PR changes `desktop/Cargo.toml`:
- Prefer `std` or crates already present in `desktop/Cargo.lock` over adding new dependencies.
- Keep `panic = "unwind"` under `[profile.release]` (`decode.rs` relies on `catch_unwind` to recover from malformed audio streams).
- Refresh `desktop/Cargo.lock` and confirm `cargo metadata --locked --format-version 1 >/dev/null` succeeds.
- Gate every OS-only import (`windows-sys`, `objc2`, Unix `PermissionsExt`/`OpenOptionsExt`, etc.) cleanly with `#[cfg(...)]` so Linux, Windows, and macOS CI all pass `-D warnings`.

### Audio DSP benchmarks (CodSpeed)

`desktop/benches/audio_dsp.rs` measures the real-time audio chain every played sample goes through (EQ, speed/pitch, loudness, bass boost, reverb, limiter, resampler). The [CodSpeed workflow](.github/workflows/codspeed.yml) runs it on every pull request and reports CPU regressions as a PR comment.

The bench compiles the DSP modules in `desktop/src/audio/` directly with `#[path]`, so keep `bass_boost`, `eq`, `fx_chain`, `loudness`, `pitch`, `resampler` and `space_reverb` free of dependencies on the rest of the app (UI, network, config).

Run them locally inside `desktop/`:

```bash
cargo install cargo-codspeed --locked
cargo codspeed build -m simulation
cargo codspeed run -m simulation
```

Without the [CodSpeed CLI](https://codspeed.io/docs/cli) this only checks that the benchmarks run; `codspeed run -m simulation -- cargo codspeed run -m simulation` measures them.

---

## 3. Hard Guardrails (Protecting ~3.9 MB Tray RAM & Reliability)

Changes that regress background memory usage, idle CPU, or audio stability will be asked to adjust before merge:

1. **Zero-Spin Event Loop (`desktop/src/platform/runner.rs`)**
   - Never use `ControlFlow::Poll`.
   - Do not spawn background polling timers or retained idle HTTP pools. One-shot network calls (such as `updater.rs`) must drop their transient client immediately after completion.
2. **Tray Memory & GPU Cleanup**
   - Keep `egui` `default_fonts` disabled and load system fonts via read-only `desktop/src/platform/font_mmap.rs`.
   - Do not break `release_idle_ui_resources` / `on_hide_to_tray` texture and idle resource cleanup.
   - Keep `ActiveRunner`'s GL config minimal (`num_samples=0, depth=0, stencil=0`) and drop order intact (`painter` before `gl_state`).
3. **Audio Lock Order (`desktop/src/audio/engine.rs`)**
   - Always follow strict lock order `active` -> `player` -> `fading_out` (never lock `player` before `active`).
4. **Cancel-Safe Async I/O**
   - Never poll multi-`read_exact` readers inside `tokio::select!` (`cast/cast_proto.rs`, `presence/discord.rs`); use buffered `read_buf` framing.
5. **User-Initiated Updates & Security**
   - Updates are strictly user-initiated (never add silent background auto-updaters or scheduled update tasks).
   - Release artifacts must remain verifiable against `SHA256SUMS.txt`.
   - Never write plaintext OAuth tokens or cookies to disk; use the platform credential store (`config.rs`) and `write_atomic_private`.

---

## 4. Code Organization & Pull Requests

- **Keep modules focused:** Place independent logic in dedicated modules rather than growing `main.rs` or `desktop/src/ui/mod.rs`.
- **Add unit tests:** Bug fixes, parsers, caches, and update/security checks should include focused unit tests.
- **Localization:** When adding user-visible UI strings, update all 6 language files in `desktop/src/i18n/` (`en.rs`, `vi.rs`, `de.rs`, `es.rs`, `ru.rs`, `zh_cn.rs`).
- **Benchmark claims:** If your change improves memory or startup performance, follow the methodology in [docs/BENCHMARKS.md](docs/BENCHMARKS.md) and attach reproducible measurements.
