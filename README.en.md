<p align="center">
  <img src="./assets/banner.jpg" alt="ios-eye — Glass-Truth iOS Testing CLI for AI Agents" width="100%" />
</p>

<p align="center">
  <a href="./README.md">简体中文</a> | <strong>English</strong>
</p>

# ios-eye

**Outcome-first, Glass-Truth iOS UI & Performance Testing CLI — written in Rust.**

> **Never produce a false-green PASS when the user still sees a bug on the screen.**

---

## Why `ios-eye`?

Most UI test suites test **internal code state** (view models, flags, accessibility queries) and proudly report `PASS` — even when the user opens the app and sees:
- a **blank viewport** right after a long AI streaming message finishes;
- a **scroll-anchor snap** that jumps to the top of the last bubble on the first upward swipe;
- **clipped / overlapping text** or a frozen loading spinner;
- **UI jank / dropped frames** during high-frequency streaming.

`ios-eye` flips the paradigm to **Outcome-First / Glass-Truth**:
1. **Judge PASS/FAIL strictly from the terminal pixels & user-observable state** (not internal assumptions).
2. **Zero-Key Host-AI Native Vision (`--oracle host`, default)**: When run by a multimodal coding agent (Antigravity, Claude Code, Cursor, etc.), `ios-eye` does **not** ask you to configure a separate `OPENAI_API_KEY` or `GEMINI_API_KEY`. It runs deterministic pixel & anchor gates first, then emits `[NEEDS_HOST_REVIEW]` + `host-review.json` so your host AI inspects the terminal screenshots directly with its built-in vision.
3. **Reverse-Diagnose on Failure**: Pairs terminal screenshots and contrast-stretched perceptual Diff PNGs with synchronized OSLog anchor telemetry and `xctrace` performance traces.

---

## Key Capabilities

- **OKLab Perceptual Diff + Highlight Diff PNG** (`ios-eye visual diff`)
  - Pure-Rust OKLab Delta-E (`--perceptual-precision 0.98` ≈ Delta-E ≤ 2.0, human JND) filters subpixel anti-aliasing noise while catching real layout/content defects.
  - Fast-path raw-byte exact-match short-circuit.
  - Optional contrast-stretched magenta/red highlight Diff PNG (`--diff-out`).
- **Anti-Flakiness Static Gate** (`ios-eye visual wait-static` / YAML `wait_until_static`)
  - Polls consecutive frames until `stable_frames` consecutive pairs settle within perceptual `max_diff` and have no blank-screen anomalies — eliminating brittle `sleep()` hacks.
- **Chat Positioning & Blanking Probe** (`ios-eye chat probe-position` / `watch-log`)
  - Continuously samples a live chat screen to detect `BLANK_FULL_CONTENT`, `BLANK_AT_BOTTOM`, `BLANK_TO_CONTENT_SNAP`, `SUDDEN_FULL_JUMP`, and `SNAPPED_TO_LAST_BUBBLE_TOP`.
  - Generates JSON + visual HTML filmstrip reports.
- **Declarative YAML Scenarios** (`ios-eye run <scenario.yaml>`)
  - Combines `wait_until_static`, `assert_terminal` (pixel + OSLog `ioseye.anchor` + `ai_assert` / `ai_no_defects`), and automatic Diff PNG export on unexpected jumps.
- **Host-AI Vision Protocol + Headless CI Fallback** (`--oracle host` | `--oracle api`)
  - Ships with [`SKILL.md`](./SKILL.md) so host AI agents automatically inspect `host-review.json` PNGs before declaring final `PASS`.
  - Supports `--oracle api` (`IOS_EYE_VLM_API_KEY`, `GEMINI_API_KEY`, or `OPENAI_API_KEY`) for unattended CI pipelines.
- **Hardware Performance Tracing** (`ios-eye perf trace`)
  - Wraps `xcrun xctrace` with platform-aware template selection (`Time Profiler` on Simulator, `Animation Hitches` on physical iOS devices).

---

## Requirements

- macOS with Xcode Command Line Tools (`xcrun simctl`, `xcrun devicectl`, `xcrun xctrace`)
- Rust toolchain (`cargo` 1.85+ / Edition 2024)

## Installation

```bash
git clone https://github.com/jqlong17/ios-eye.git
cd ios-eye
cargo build --release
ln -sf "$(pwd)/target/release/ios-eye" ~/.cargo/bin/ios-eye
```

Verify your environment:

```bash
ios-eye doctor
ios-eye device list
```

---

## Quickstart

### 1. Wait until the Simulator screen settles & check for blanking

```bash
ios-eye visual wait-static --timeout-ms 5000
ios-eye visual check
```

### 2. Perceptual OKLab diff with contrast-stretched Diff PNG

```bash
ios-eye visual diff before.png after.png \
  --perceptual-precision 0.98 \
  --diff-out diff.png
```

### 3. Zero-key Host-AI semantic visual assertion

```bash
ios-eye visual ai-assert \
  --prompt "The latest chat bubble is fully visible above the composer with no blank area or clipped text"
```

In default `--oracle host` mode, `ios-eye` captures the terminal PNG and prints a `[NEEDS_HOST_REVIEW]` packet for your host AI agent to inspect directly — **no API key needed**.

In headless CI (without a host agent), pass `--oracle api`:

```bash
GEMINI_API_KEY=... ios-eye visual ai-no-defects --oracle api --fail-on-error
```

### 4. Declarative YAML scenario (`ios-eye run`)

```yaml
name: "Chat Cold-Open & Terminal Anchor Check"
target: booted
bundle: com.example.myapp
subsystem: com.example.myapp
terminate_first: true
top_inset: 0.14
bottom_inset: 0.14

steps:
  - action: wait_until_static
    timeout_ms: 8000
    interval_ms: 300
    max_diff: 0.005
    perceptual_precision: 0.98
    stable_frames: 2

  - action: assert_terminal
    label: "Terminal chat state: anchored at bottom, non-blank, zero visual defects"
    not_blank_bottom: true
    not_blank_full: true
    max_dist_from_bottom_pt: 40.0
    no_snap_to_bubble_top: true
    ai_assert: "The last message bubble is fully rendered above the composer with no large blank region or overlapping text"

  - action: wait
    ms: 600

  - action: assert_terminal
    label: "No delayed jump after 600ms idle"
    max_diff_from_prev: 0.01
    ai_no_defects: true
```

Run it:

```bash
ios-eye run examples/pobbot-chat-vlm.yaml --out /tmp/ios-eye-out --fail-on-error
```

### 5. Live chat positioning probe (filmstrip + HTML report)

```bash
ios-eye chat probe-position \
  --bundle com.example.myapp \
  --subsystem com.example.myapp \
  --duration 15 \
  --interval-ms 500 \
  --out ./reports/chat-probe \
  --fail-on-anomaly
```

---

## Command Groups

| Group | Subcommands | Purpose |
| --- | --- | --- |
| `doctor` | `ios-eye doctor` | Verify `xcrun`, `simctl`, `devicectl`, `xctrace` readiness |
| `device` | `list`, `boot` | Discover & boot iOS Simulators / physical devices |
| `app` | `launch`, `logs` | Launch app with readiness gate (`--relaunch --wait-ready`) & stream filtered OSLog |
| `visual` | `check`, `diff`, `wait-static`, `ai-assert`, `ai-no-defects` | Color-agnostic blank-card detection (non-zero exit on anomaly, `--save`/`--image`), OKLab diff, static gate, Host-AI oracle |
| `ui` | `inspect` | Recognize visible on-screen text & normalized `(nx, ny)` coordinates via macOS Vision OCR |
| `chat` | `probe-position`, `watch-log` | Continuous chat blanking / scroll-jump probe & OSLog stream |
| `run` | `ios-eye run <file.yaml>` | Execute declarative Act + Terminal-Assert scenarios (`--log-filter` + `APP_CRASHED` monitor) |
| `matrix` | `run`, `init` | Multi-tier performance stress matrix (`smoke 2 × typical 20 × stress 200`) with fixture seeding & scaling degradation report |
| `touch` | `tap`, `tap-text`, `type`, `key`, `swipe`, `scroll` | Zero-XCUITest Simulator DTUHID or Real-Device Runner; UTF-8/Chinese `type`, `key`, Vision OCR `tap-text`, reading-direction `scroll`, `--wait-static`/`--save`/`--check` |
| `driver` | `init`, `status`, `hierarchy` | Export & query the zero-dependency Swift Real-Device HTTP Runner |
| `perf` | `trace` | Record & gate Instruments traces via `xctrace` |

---

## Roadmap

- [x] Grouped Rust CLI (`doctor`, `device`, `visual`, `chat`, `run`, `driver`, `perf`)
- [x] Pure-Rust OKLab perceptual Delta-E diff & contrast-stretched highlight Diff PNG
- [x] Anti-flakiness `wait-static` terminal settle gate
- [x] Zero-key Host-AI Vision protocol (`NEEDS_HOST_REVIEW` + `host-review.json` + `SKILL.md`) with headless CI `--oracle api` fallback
- [x] **Black-Box Flight Recorder**: automatically harvests `.ips` crash reports, OSLog slices, and Diff PNGs into self-contained `postmortem.html` (base64-embedded PNGs) & `postmortem.md`
- [x] **Zero-XCUITest Simulator Touch Injection**: embedded Xcode 27 / iOS 26+ `DTUHID` Swift helper (auto-compiled & cached once) for instant `tap` / `swipe` / `scroll`
- [x] **Real-Device Lightweight Swift HTTP Runner**: zero-dependency (`Network.framework` + `XCPointerEventPath` + `AXClientSwizzler`) gesture & Accessibility daemon

---

## License

MIT — see [LICENSE](./LICENSE).
