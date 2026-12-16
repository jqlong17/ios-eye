# xcprobe

**AI-native iOS UI positioning, visual anomaly, and performance testing CLI** written in pure Rust.

`xcprobe` is built for iOS engineers and AI coding agents to catch real-world UI regressions that unit tests and metric counters miss—such as **post-stream blank viewports**, **LazyVStack scroll-to-top jumps**, and **UI hitches**—with zero JVM/Node dependencies and structured JSON + self-contained HTML reports.

## Command Groups

```text
xcprobe
├── doctor               Check Xcode, simctl, devicectl, xctrace, and booted simulators
├── device               Manage iOS simulators and devices
│   ├── list             List available simulators (JSON or table)
│   └── boot             Boot a simulator by name or UDID
├── visual               Pure-Rust visual ground-truth analysis
│   ├── check            Detect BLANK_AT_BOTTOM / BLANK_FULL_CONTENT on live screen or PNG
│   └── diff             Compare two frames for BLANK_TO_CONTENT_SNAP or SUDDEN_FULL_JUMP
├── chat                 Chat & streaming UI positioning test suite
│   ├── probe-position   Sample live frames + OSLog, detect blanking/jumps, output HTML + JSON
│   └── watch-log        Stream filtered OSLog telemetry (e.g. ChatPerf)
└── perf                 [v0.2 Roadmap] xcrun xctrace Animation Hitches & Memory trace parser
```

## Quick Start

```bash
# 1. Build
cargo build --release

# 2. Check environment
xcprobe doctor

# 3. Probe a live chat screen for 15s (captures screenshots + OSLog + HTML/JSON report)
xcprobe chat probe-position \
  --target booted \
  --subsystem com.example.mychatapp \
  --duration 15 \
  --interval-ms 500 \
  --out ./xcprobe-report

# 4. Check a single PNG screenshot for bottom blanking (AI-friendly JSON)
xcprobe visual check --file ./screenshot.png --json
```

## Roadmap

- **v0.1 (Current)**: Grouped CLI framework, `doctor`, `device`, `visual check/diff`, `chat probe-position` (blanking & jump detection + HTML/JSON report + OSLog capture).
- **v0.2**: `perf trace` (`xcrun xctrace` Animation Hitches + Allocations XML parser) & physical device support via `xcrun devicectl`.
- **v0.3**: Embedded lightweight Swift XCUITest driver for YAML-driven tap/type/scroll scenarios.
