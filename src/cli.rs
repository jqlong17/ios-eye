use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// ios-eye — Outcome-first, Glass-Truth iOS UI & Performance Testing CLI.
#[derive(Parser, Debug)]
#[command(
    name = "ios-eye",
    version,
    about = "Outcome-first, Glass-Truth iOS UI & Performance Testing CLI for AI agents",
    long_about = None
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Inspect local Xcode / simctl / devicectl / xctrace readiness
    Doctor,

    /// Manage and inspect iOS Simulators and physical devices
    Device {
        #[command(subcommand)]
        action: DeviceCommand,
    },

    /// Launch apps with optional first-frame readiness gate (wait-static + non-blank)
    App {
        #[command(subcommand)]
        action: AppCommand,
    },

    /// Visual ground-truth inspection (blank-screen detection & frame diff)
    Visual {
        #[command(subcommand)]
        action: VisualCommand,
    },

    /// Inspect visible on-screen UI elements & normalized coordinates via Vision OCR
    Ui {
        #[command(subcommand)]
        action: UiCommand,
    },

    /// Chat UI positioning, scroll-jump, and post-stream blanking tests
    Chat {
        #[command(subcommand)]
        action: ChatCommand,
    },

    /// Run a declarative YAML scenario (simulate user actions + terminal state assertions)
    Run(RunScenarioArgs),

    /// Multi-tier performance stress matrix (e.g. smoke 2 x typical 20 x stress 200)
    Matrix {
        #[command(subcommand)]
        action: MatrixCommand,
    },

    /// Native touch/swipe/scroll injection (Simulator DTUHID zero-XCUITest, or Real-Device HTTP Runner)
    Touch {
        #[command(subcommand)]
        action: TouchCommand,
    },

    /// Generate or query the lightweight Real-Device Swift HTTP Runner
    Driver {
        #[command(subcommand)]
        action: DriverCommand,
    },

    /// Hardware performance tracing via xctrace (Animation Hitches / Memory)
    Perf {
        #[command(subcommand)]
        action: PerfCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum DeviceCommand {
    /// List available iOS Simulators (booted first) and connected physical devices
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Boot an iOS Simulator by UDID or name
    Boot {
        /// Simulator UDID or exact device name (e.g. "iPhone 16 Pro")
        target: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum VisualCommand {
    /// Capture current screen (or analyze a PNG file) for blank-screen / clipping anomalies
    Check(VisualCheckArgs),

    /// Compare two PNG screenshots with OKLab perceptual Delta-E & optional highlight diff PNG
    Diff(VisualDiffArgs),

    /// Wait until consecutive simulator frames stabilize (anti-flakiness terminal settle gate)
    WaitStatic(VisualWaitStaticArgs),

    /// Semantic VLM visual assertion on a screenshot (Midscene-style Glass-Truth oracle)
    AiAssert(VisualAiAssertArgs),

    /// General VLM visual defect patrol (blank areas, clipped text, frozen spinners)
    AiNoDefects(VisualAiNoDefectsArgs),
}

#[derive(Subcommand, Debug)]
pub enum AppCommand {
    /// Launch an app on Simulator and optionally wait until its first frame settles & is non-blank
    Launch(AppLaunchArgs),

    /// Stream filtered OSLog lines for an app (e.g. perf telemetry or errors)
    Logs(AppLogsArgs),
}

#[derive(Args, Debug)]
pub struct AppLogsArgs {
    /// Target simulator UDID or "booted"
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,

    /// OSLog subsystem filter (e.g. com.ruska.pobbot)
    #[arg(long)]
    pub subsystem: Option<String>,

    /// Process name filter (e.g. Pobbot)
    #[arg(long)]
    pub process: Option<String>,

    /// Keyword filter (only print lines containing this substring)
    #[arg(long, alias = "log-filter")]
    pub filter: Option<String>,

    /// Capture duration in seconds (default 8)
    #[arg(long, default_value_t = 8)]
    pub duration: u64,

    /// Output matched lines as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand, Debug)]
pub enum UiCommand {
    /// Recognize visible text elements on screen and output normalized (nx, ny) coordinates
    Inspect {
        /// Analyze an existing PNG file instead of capturing from a device
        #[arg(long, alias = "image")]
        file: Option<PathBuf>,
        /// Target simulator UDID or "booted"
        #[arg(long, alias = "udid", default_value = "booted")]
        target: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug)]
pub struct AppLaunchArgs {
    /// App bundle identifier (e.g. com.ruska.pobbot.dev)
    pub bundle: String,

    /// Target simulator UDID or "booted"
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,

    /// Terminate the app before launching
    #[arg(long, alias = "relaunch")]
    pub terminate_first: bool,

    /// Environment variables passed to the app (KEY=VAL, repeatable)
    #[arg(long = "env")]
    pub envs: Vec<String>,

    /// Wait until the first screen is visually settled and non-blank before returning
    #[arg(long)]
    pub wait_ready: bool,

    /// Readiness timeout in milliseconds (used with --wait-ready)
    #[arg(long, default_value_t = 8000)]
    pub timeout_ms: u64,

    /// Top chrome inset ratio
    #[arg(long, default_value_t = 0.14)]
    pub top_inset: f32,

    /// Bottom chrome inset ratio
    #[arg(long, default_value_t = 0.14)]
    pub bottom_inset: f32,

    /// Optional path to save the ready screenshot PNG
    #[arg(long)]
    pub save: Option<PathBuf>,

    /// Output as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct VisualCheckArgs {
    /// Analyze an existing PNG file instead of capturing from a device
    #[arg(long, alias = "image")]
    pub file: Option<PathBuf>,

    /// Target simulator UDID or "booted" (ignored if --file is provided)
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,

    /// Optional path to save the captured (or inspected) screenshot PNG
    #[arg(long)]
    pub save: Option<PathBuf>,

    /// Top chrome inset ratio to ignore (status bar + nav bar), 0.0..0.4
    #[arg(long, default_value_t = 0.14)]
    pub top_inset: f32,

    /// Bottom chrome inset ratio to ignore (composer + home indicator), 0.0..0.4
    #[arg(long, default_value_t = 0.14)]
    pub bottom_inset: f32,

    /// Threshold (0.0..1.0) above which the bottom half of content is flagged as BLANK_AT_BOTTOM
    #[arg(long, default_value_t = 0.92)]
    pub blank_threshold: f32,

    /// Do not exit with non-zero status code when an anomaly is detected
    #[arg(long)]
    pub allow_anomaly: bool,

    /// Output as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct VisualDiffArgs {
    /// Earlier PNG frame
    pub before: PathBuf,
    /// Later PNG frame
    pub after: PathBuf,
    /// Top chrome inset ratio
    #[arg(long, default_value_t = 0.14)]
    pub top_inset: f32,
    /// Bottom chrome inset ratio
    #[arg(long, default_value_t = 0.14)]
    pub bottom_inset: f32,
    /// Perceptual precision (0.0..1.0; 0.98 => OKLab Delta-E <= 2.0, filters anti-aliasing)
    #[arg(long, default_value_t = 0.98)]
    pub perceptual_precision: f32,
    /// Optional output path for contrast-stretched highlight diff PNG
    #[arg(long)]
    pub diff_out: Option<PathBuf>,
    /// Output as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct VisualWaitStaticArgs {
    /// Target simulator UDID or "booted"
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,
    /// Maximum time to wait in milliseconds
    #[arg(long, default_value_t = 5000)]
    pub timeout_ms: u64,
    /// Polling interval in milliseconds
    #[arg(long, default_value_t = 300)]
    pub interval_ms: u64,
    /// Maximum allowed perceptual pixel diff ratio (0.0..1.0)
    #[arg(long, default_value_t = 0.005)]
    pub max_diff: f32,
    /// Perceptual precision (0.0..1.0; default 0.98)
    #[arg(long, default_value_t = 0.98)]
    pub perceptual_precision: f32,
    /// Number of consecutive static pairs required to consider settled
    #[arg(long, default_value_t = 2)]
    pub stable_frames: usize,
    /// Also require no blank-screen flags before settling
    #[arg(long, default_value_t = true)]
    pub require_non_blank: bool,
    /// Top chrome inset ratio
    #[arg(long, default_value_t = 0.14)]
    pub top_inset: f32,
    /// Bottom chrome inset ratio
    #[arg(long, default_value_t = 0.14)]
    pub bottom_inset: f32,
    /// Output as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(ValueEnum, Clone, Debug, PartialEq, Eq)]
pub enum OracleModeArg {
    /// Zero-key default: emit PNG + rubric for the host AI agent's native vision
    Host,
    /// Headless CI fallback: call external Vision API via env key
    Api,
}

#[derive(Args, Debug)]
pub struct VisualAiAssertArgs {
    /// Natural-language terminal UI assertion to evaluate against the pixels
    #[arg(long)]
    pub prompt: String,
    /// Evaluate an existing PNG file instead of capturing from a device
    #[arg(long, alias = "image")]
    pub file: Option<PathBuf>,
    /// Where to save captured screenshot when --file is not set (kept for host AI vision review)
    #[arg(long, default_value = "/tmp/ios-eye-ai-assert.png")]
    pub out: PathBuf,
    /// Target simulator UDID or "booted" (ignored if --file is provided)
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,
    /// Vision oracle mode: "host" (default, zero-key host AI vision) or "api" (headless CI)
    #[arg(long, value_enum, default_value_t = OracleModeArg::Host)]
    pub oracle: OracleModeArg,
    /// Override VLM model name (only used with --oracle api)
    #[arg(long)]
    pub model: Option<String>,
    /// Override OpenAI-compatible VLM endpoint (only used with --oracle api)
    #[arg(long)]
    pub endpoint: Option<String>,
    /// Output as JSON
    #[arg(long)]
    pub json: bool,
    /// Exit non-zero when the assertion fails (in --oracle api mode)
    #[arg(long)]
    pub fail_on_error: bool,
}

#[derive(Args, Debug)]
pub struct VisualAiNoDefectsArgs {
    /// Evaluate an existing PNG file instead of capturing from a device
    #[arg(long, alias = "image")]
    pub file: Option<PathBuf>,
    /// Where to save captured screenshot when --file is not set (kept for host AI vision review)
    #[arg(long, default_value = "/tmp/ios-eye-ai-defects.png")]
    pub out: PathBuf,
    /// Target simulator UDID or "booted" (ignored if --file is provided)
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,
    /// Vision oracle mode: "host" (default, zero-key host AI vision) or "api" (headless CI)
    #[arg(long, value_enum, default_value_t = OracleModeArg::Host)]
    pub oracle: OracleModeArg,
    /// Override VLM model name (only used with --oracle api)
    #[arg(long)]
    pub model: Option<String>,
    /// Override OpenAI-compatible VLM endpoint (only used with --oracle api)
    #[arg(long)]
    pub endpoint: Option<String>,
    /// Output as JSON
    #[arg(long)]
    pub json: bool,
    /// Exit non-zero when visual defects are detected (in --oracle api mode)
    #[arg(long)]
    pub fail_on_error: bool,
}

#[derive(Subcommand, Debug)]
pub enum ChatCommand {
    /// Continuously probe a live chat screen for blanking, post-stream jumps, and scroll instability
    ProbePosition(ChatProbeArgs),

    /// Stream filtered OSLog lines from a booted simulator (e.g. ChatPerf telemetry)
    WatchLog(ChatWatchLogArgs),
}

#[derive(ValueEnum, Clone, Debug, PartialEq, Eq)]
pub enum ReportFormat {
    Json,
    Html,
    Both,
}

#[derive(Args, Debug)]
pub struct ChatProbeArgs {
    /// Target simulator UDID or "booted"
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,

    /// Optional bundle ID to launch before probing
    #[arg(long)]
    pub bundle: Option<String>,

    /// Terminate the app before launching (only used with --bundle)
    #[arg(long)]
    pub terminate_first: bool,

    /// Environment variables passed to the launched app (KEY=VAL, repeatable; auto-prefixed with SIMCTL_CHILD_)
    #[arg(long = "env")]
    pub envs: Vec<String>,

    /// Warmup delay in milliseconds after launch before sampling starts (skips splash screen)
    #[arg(long, default_value_t = 0)]
    pub warmup_ms: u64,

    /// Optional OSLog subsystem to capture concurrently (e.g. com.ruska.pobbot)
    #[arg(long)]
    pub subsystem: Option<String>,

    /// Total probe duration in seconds
    #[arg(long, default_value_t = 15)]
    pub duration: u64,

    /// Sampling interval in milliseconds
    #[arg(long, default_value_t = 500)]
    pub interval_ms: u64,

    /// Top chrome inset ratio (status bar + nav bar)
    #[arg(long, default_value_t = 0.14)]
    pub top_inset: f32,

    /// Bottom chrome inset ratio (composer + home indicator)
    #[arg(long, default_value_t = 0.14)]
    pub bottom_inset: f32,

    /// Uniform background ratio threshold to flag BLANK_AT_BOTTOM
    #[arg(long, default_value_t = 0.92)]
    pub blank_threshold: f32,

    /// Pixel diff ratio threshold to flag sudden full-viewport jump
    #[arg(long, default_value_t = 0.65)]
    pub jump_threshold: f32,

    /// Output directory for frames and reports
    #[arg(long, default_value = "ios-eye-report")]
    pub out: PathBuf,

    /// Report format to generate
    #[arg(long, value_enum, default_value_t = ReportFormat::Both)]
    pub report: ReportFormat,

    /// Print JSON summary to stdout
    #[arg(long)]
    pub json: bool,

    /// Exit with non-zero status code (2) if any positioning anomaly is detected
    #[arg(long)]
    pub fail_on_anomaly: bool,
}

#[derive(Args, Debug)]
pub struct ChatWatchLogArgs {
    /// Target simulator UDID or "booted"
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,

    /// OSLog subsystem filter (e.g. com.ruska.pobbot)
    #[arg(long)]
    pub subsystem: String,

    /// Optional category filter (e.g. ChatPerf)
    #[arg(long)]
    pub category: Option<String>,

    /// Stop automatically after N seconds (0 = run until Ctrl-C)
    #[arg(long, default_value_t = 0)]
    pub duration: u64,
}

#[derive(Args, Debug)]
pub struct RunScenarioArgs {
    /// Path to YAML scenario file
    pub scenario: PathBuf,

    /// Output directory for step screenshots and scenario-report.json
    #[arg(long, default_value = "ios-eye-scenario-out")]
    pub out: PathBuf,

    /// Vision oracle mode for ai_assert / ai_no_defects: "host" (default, zero-key host AI) or "api"
    #[arg(long, value_enum, default_value_t = OracleModeArg::Host)]
    pub oracle: OracleModeArg,

    /// Optional Real-Device Swift HTTP Runner URL (e.g. http://127.0.0.1:22087); omit to use Simulator DTUHID
    #[arg(long)]
    pub runner_url: Option<String>,

    /// Optional keyword filter to include matching OSLog lines in scenario-report.json
    #[arg(long)]
    pub log_filter: Option<String>,

    /// Print JSON report to stdout
    #[arg(long)]
    pub json: bool,

    /// Exit with non-zero status if any step or terminal assertion fails
    #[arg(long)]
    pub fail_on_error: bool,
}

#[derive(Args, Debug, Clone)]
pub struct PostTouchArgs {
    /// Wait until consecutive frames stabilize after the gesture
    #[arg(long)]
    pub wait_static: bool,
    /// Max wait duration in milliseconds when --wait-static is set
    #[arg(long, default_value_t = 4000)]
    pub wait_timeout_ms: u64,
    /// Save post-action screenshot PNG to this path
    #[arg(long)]
    pub save: Option<PathBuf>,
    /// Run blank-screen / texture anomaly check on the post-action screen
    #[arg(long)]
    pub check: bool,
    /// Top chrome inset ratio (used with --wait-static / --check)
    #[arg(long, default_value_t = 0.14)]
    pub top_inset: f32,
    /// Bottom chrome inset ratio (used with --wait-static / --check)
    #[arg(long, default_value_t = 0.14)]
    pub bottom_inset: f32,
    /// Uniform background threshold for blank detection (used with --check)
    #[arg(long, default_value_t = 0.92)]
    pub blank_threshold: f32,
}

#[derive(Subcommand, Debug)]
pub enum TouchCommand {
    /// Inject a normalized tap (nx, ny in 0.0..1.0)
    Tap {
        /// Normalized X coordinate (0.0 left .. 1.0 right)
        nx: f64,
        /// Normalized Y coordinate (0.0 top .. 1.0 bottom)
        ny: f64,
        /// Target simulator UDID or "booted"
        #[arg(long, alias = "udid", default_value = "booted")]
        target: String,
        /// Hold duration in milliseconds
        #[arg(long, default_value_t = 40)]
        hold_ms: u64,
        /// Optional Real-Device HTTP Runner URL (e.g. http://127.0.0.1:22087)
        #[arg(long)]
        runner_url: Option<String>,
        #[command(flatten)]
        post: PostTouchArgs,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Locate visible text on screen via macOS Vision OCR (zh/en) and tap its center
    TapText {
        /// Text to find and tap (e.g. "笔记", "最新", "Send")
        text: String,
        /// Require exact match instead of falling back to substring match
        #[arg(long)]
        exact: bool,
        /// 0-based match index when multiple items match (top-to-bottom order)
        #[arg(long, default_value_t = 0)]
        index: usize,
        /// Target simulator UDID or "booted"
        #[arg(long, alias = "udid", default_value = "booted")]
        target: String,
        /// Hold duration in milliseconds
        #[arg(long, default_value_t = 40)]
        hold_ms: u64,
        /// Optional Real-Device HTTP Runner URL
        #[arg(long)]
        runner_url: Option<String>,
        #[command(flatten)]
        post: PostTouchArgs,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Inject a normalized swipe from (x1, y1) to (x2, y2) in 0.0..1.0
    Swipe {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        /// Target simulator UDID or "booted"
        #[arg(long, alias = "udid", default_value = "booted")]
        target: String,
        /// Swipe duration in milliseconds
        #[arg(long, default_value_t = 280)]
        duration_ms: u64,
        /// Interpolation steps (Simulator DTUHID)
        #[arg(long, default_value_t = 18)]
        steps: usize,
        /// Optional Real-Device HTTP Runner URL
        #[arg(long)]
        runner_url: Option<String>,
        #[command(flatten)]
        post: PostTouchArgs,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Directional scroll in USER READING DIRECTION (down = browse lower content / finger swipes bottom->top; up = browse higher/older content / finger swipes top->bottom)
    Scroll {
        /// Reading direction: down (more content below, finger bottom->top), up (earlier content above, finger top->bottom), left, right
        direction: String,
        /// Target simulator UDID or "booted"
        #[arg(long, alias = "udid", default_value = "booted")]
        target: String,
        /// Normalized drag distance (0.08..0.70)
        #[arg(long, default_value_t = 0.42)]
        distance: f64,
        /// Swipe duration in milliseconds
        #[arg(long, default_value_t = 280)]
        duration_ms: u64,
        /// Optional Real-Device HTTP Runner URL
        #[arg(long)]
        runner_url: Option<String>,
        #[command(flatten)]
        post: PostTouchArgs,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Type UTF-8 text (Chinese/English/Emoji) into the focused input field (Simulator: pbcopy + DTUHID Cmd+V)
    Type {
        /// Text to input (supports Chinese, English, Emoji)
        text: String,
        /// Press Return after typing to submit
        #[arg(long)]
        submit: bool,
        /// Target simulator UDID or "booted"
        #[arg(long, alias = "udid", default_value = "booted")]
        target: String,
        /// Optional Real-Device HTTP Runner URL
        #[arg(long)]
        runner_url: Option<String>,
        #[command(flatten)]
        post: PostTouchArgs,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Press a hardware/keyboard key (return | escape | backspace | tab | space | up | down | left | right)
    Key {
        /// Key name (return, escape, backspace, tab, space, up, down, left, right)
        key: String,
        /// Target simulator UDID or "booted"
        #[arg(long, alias = "udid", default_value = "booted")]
        target: String,
        /// Optional Real-Device HTTP Runner URL
        #[arg(long)]
        runner_url: Option<String>,
        #[command(flatten)]
        post: PostTouchArgs,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum DriverCommand {
    /// Export the zero-dependency Swift Real-Device HTTP Runner (XCPointerEventPath + AXClientSwizzler)
    Init {
        /// Destination Swift file path
        #[arg(long, default_value = "IOSEyeRunnerUITests.swift")]
        out: PathBuf,
    },
    /// Check health/screen size of a running Real-Device HTTP Runner
    Status {
        /// Runner base URL (default http://127.0.0.1:22087)
        #[arg(long, default_value = "http://127.0.0.1:22087")]
        runner_url: String,
    },
    /// Fetch foreground Accessibility hierarchy from a running Real-Device HTTP Runner
    Hierarchy {
        /// Runner base URL (default http://127.0.0.1:22087)
        #[arg(long, default_value = "http://127.0.0.1:22087")]
        runner_url: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum MatrixCommand {
    /// Execute a multi-tier performance stress matrix YAML (seed -> launch -> probe -> scaling report)
    Run {
        /// Path to matrix YAML file
        matrix: PathBuf,
        /// Output directory for matrix-report.json / .html / .md and per-tier frames
        #[arg(long, default_value = "ios-eye-matrix-out")]
        out: PathBuf,
        /// Optional Real-Device Swift HTTP Runner URL
        #[arg(long)]
        runner_url: Option<String>,
        /// Print JSON report to stdout
        #[arg(long)]
        json: bool,
        /// Exit non-zero if any tier fails budget or visual checks
        #[arg(long)]
        fail_on_error: bool,
    },
    /// Generate a 3-tier (2 / 20 / 200) stress matrix YAML template
    Init {
        /// Destination YAML path
        #[arg(long, default_value = "stress-matrix.yaml")]
        out: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub enum PerfCommand {
    /// Record an Instruments trace (Animation Hitches / Allocations) via xcrun xctrace
    Trace(PerfTraceArgs),
}

#[derive(Args, Debug)]
pub struct PerfTraceArgs {
    /// Target simulator UDID or "booted"
    #[arg(long, alias = "udid", default_value = "booted")]
    pub target: String,

    /// Bundle ID to attach/launch (e.g. com.ruska.pobbot.dev)
    #[arg(long)]
    pub bundle: String,

    /// Instruments template name ("auto" picks "Time Profiler" on Simulator, "Animation Hitches" on physical devices)
    #[arg(long, default_value = "auto")]
    pub template: String,

    /// Recording duration in seconds
    #[arg(long, default_value_t = 10)]
    pub duration: u64,

    /// Max allowed hitch time ratio in ms/s before failing gate
    #[arg(long, default_value_t = 5.0)]
    pub max_hitch_ms_per_sec: f64,

    /// Output directory for .trace and perf-report.json
    #[arg(long, default_value = "ios-eye-perf")]
    pub out: PathBuf,

    /// Output JSON to stdout
    #[arg(long)]
    pub json: bool,

    /// Exit with non-zero code (2) if hitch ratio exceeds threshold
    #[arg(long)]
    pub fail_on_hitch: bool,
}
