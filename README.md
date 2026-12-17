<p align="center">
  <img src="./assets/banner.jpg" alt="ios-eye — Glass-Truth iOS Testing CLI for AI Agents" width="100%" />
</p>

<p align="center">
  <strong>简体中文</strong> | <a href="./README.en.md">English</a>
</p>

# ios-eye

**面向 AI Agent 与 iOS 工程师的「终态玻璃真相优先」UI 视觉与性能测试 CLI（纯 Rust 编写）。**

> **绝不允许在用户肉眼还能看到 Bug 时，测试工具却报绿 `PASS`。**

---

## 为什么做 `ios-eye`？

传统 UI 自动化测试往往在测「代码内部状态」（ViewModel 字段、布尔标志、Accessibility 查询），经常出现**测试全绿通过，但真机一打开依然有问题**：
- 长对话流式输出刚结束，底部视口突然**闪白 / 空白**；
- 首次向上滑动时，列表异常**跳到最后一条消息气泡顶部**；
- 文字截断、气泡重叠、或加载中 spinner 卡死；
- 高频流式渲染时出现肉眼可见的**掉帧卡顿**。

`ios-eye` 坚持 **终态优先 / 玻璃真相（Outcome-First / Glass-Truth）** 架构：
1. **严格以屏幕最终像素与用户真实体感裁决 PASS / FAIL**，绝不靠代码正向推断掩盖缺陷。
2. **零 Key 宿主 AI 原生视觉（`--oracle host`，默认模式）**：在反重力（Antigravity）、Claude Code、Cursor 等自带视觉能力的宿主 Agent 中调用时，**无需额外配置任何 `OPENAI_API_KEY` 或 `GEMINI_API_KEY`**。`ios-eye` 先执行确定性的像素/锚点门控，随后输出 `[NEEDS_HOST_REVIEW]` 与 `host-review.json`，直接由宿主 AI 用自身原生视觉看图裁决。
3. **失败自动黑匣子反推**：一旦终态失败，将关键帧截图、对比度拉伸高亮 Diff PNG 与同步采集的 OSLog 锚点遥测、`xctrace` 性能轨迹打包归档，顺藤摸瓜定位根因。

---

## 核心能力

- **纯 Rust OKLab 人眼感知 Diff + 高亮 Diff PNG**（`ios-eye visual diff`）
  - 内置 OKLab Delta-E 感知色差（`--perceptual-precision 0.98` ≈ Delta-E ≤ 2.0，人眼最小可察觉色差），天然过滤抗锯齿/子像素渲染微差，同时对白屏、错位、缺字零漏报。
  - 完全一致的帧走原始字节零开销短路（`exact=true`）。
  - 支持输出对比度拉伸的洋红高亮 Diff 图（`--diff-out diff.png`）。
- **抗抖动画面静止门控**（`ios-eye visual wait-static` / YAML `wait_until_static`）
  - 连续采样直到 `stable_frames`（默认 2）次感知帧差 `<= max_diff` 且无空白异常，彻底告别脆弱的死等 `sleep()`。
- **长对话定位与白屏专项探测**（`ios-eye chat probe-position` / `watch-log`）
  - 持续采样实时聊天界面，自动识别 `BLANK_FULL_CONTENT`、`BLANK_AT_BOTTOM`、`BLANK_TO_CONTENT_SNAP`、`SUDDEN_FULL_JUMP`、`SNAPPED_TO_LAST_BUBBLE_TOP`。
  - 输出 JSON + 可视化胶片条 HTML 报告。
- **声明式 YAML 终态场景编排**（`ios-eye run <scenario.yaml>`）
  - 一个 `assert_terminal` 步骤即可同时组合：像素空白检查 + OSLog `ioseye.anchor` 坐标断言 + `ai_assert` / `ai_no_defects` 视觉语义断言；若帧差超限自动落盘高亮 Diff PNG。
- **宿主 AI 视觉协议 + 无人值守 CI 兜底**（`--oracle host` | `--oracle api`）
  - 仓库内置 [`SKILL.md`](./SKILL.md)，约定宿主 AI 看到 `NEEDS_HOST_REVIEW` 时立刻读取 `host-review.json` 中的 PNG 裁决，未看图前绝不假报 `PASS`。
  - 无宿主 Agent 的 GitHub Actions CI 环境可显式传 `--oracle api` 接入外部视觉接口。
- **硬件级性能追踪**（`ios-eye perf trace`）
  - 封装 `xcrun xctrace`，按平台自动选择模板（模拟器自动用 `Time Profiler`，真机自动用 `Animation Hitches`）。

---

## 环境要求

- macOS + Xcode Command Line Tools（`xcrun simctl`、`xcrun devicectl`、`xcrun xctrace`）
- Rust 工具链（`cargo` 1.85+ / Edition 2024）

## 安装

```bash
git clone https://github.com/jqlong17/ios-eye.git
cd ios-eye
cargo build --release
ln -sf "$(pwd)/target/release/ios-eye" ~/.cargo/bin/ios-eye
```

检查本地环境：

```bash
ios-eye doctor
ios-eye device list
```

---

## 快速上手

### 1. 等待模拟器画面停稳并检查空白异常

```bash
ios-eye visual wait-static --timeout-ms 5000
ios-eye visual check
```

### 2. OKLab 感知对比并生成高亮 Diff PNG

```bash
ios-eye visual diff before.png after.png \
  --perceptual-precision 0.98 \
  --diff-out diff.png
```

### 3. 零 Key 宿主 AI 视觉语义断言

```bash
ios-eye visual ai-assert \
  --prompt "聊天界面底部最后一条消息气泡完整可见，无大面积空白或文字截断"
```

默认 `--oracle host` 模式下，`ios-eye` 会保留终态截图并输出 `[NEEDS_HOST_REVIEW]`，由宿主 AI 直接看图裁决——**零 API Key**。

如需在无人值守 CI 中运行，可切换 `--oracle api`：

```bash
GEMINI_API_KEY=... ios-eye visual ai-no-defects --oracle api --fail-on-error
```

### 4. 声明式 YAML 场景（`ios-eye run`）

```yaml
name: "长对话冷启动与终态贴底校验"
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
    label: "冷启动进长会话终态：底部贴底、非空白、视觉无缺陷"
    not_blank_bottom: true
    not_blank_full: true
    max_dist_from_bottom_pt: 40.0
    no_snap_to_bubble_top: true
    ai_assert: "底部最后一条消息气泡完整可见，上方无大面积意外空白，底部输入框正常显示"

  - action: wait
    ms: 600

  - action: assert_terminal
    label: "静置 600ms 后无二次跳变"
    max_diff_from_prev: 0.01
    ai_no_defects: true
```

执行：

```bash
ios-eye run examples/pobbot-chat-vlm.yaml --out /tmp/ios-eye-out --fail-on-error
```

### 5. 聊天界面持续定位探测（胶片条 HTML 报告）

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

## 命令分组一览

| 命令组 | 子命令 | 说明 |
| --- | --- | --- |
| `doctor` | `ios-eye doctor` | 检查 `xcrun`、`simctl`、`devicectl`、`xctrace` 就绪状态 |
| `device` | `list`、`boot` | 发现并启动 iOS 模拟器 / 查看已连真机 |
| `app` | `launch`、`logs` | 拉起 App 并等待首帧就绪（`--relaunch --wait-ready`）；按关键词流式采集 OSLog |
| `visual` | `check`、`diff`、`wait-static`、`ai-assert`、`ai-no-defects` | 颜色无关空白/空卡片检测（异常默认非 0 退出码，支持 `--save`/`--image`）、OKLab 感知 Diff、画面静止门控、宿主 AI 视觉裁决 |
| `ui` | `inspect` | 通过 macOS 原生 Vision OCR 识别屏幕全部可见文本与归一化 `(nx, ny)` 坐标 |
| `chat` | `probe-position`、`watch-log` | 持续抓取聊天白屏/跳顶异常并生成报告、流式查看 OSLog |
| `run` | `ios-eye run <file.yaml>` | 执行声明式「操作 + 终态断言」YAML 场景（支持 `--log-filter` 与 `APP_CRASHED` 存活监控） |
| `matrix` | `run`、`init` | 多量级性能压测矩阵（如 `smoke 2 × typical 20 × stress 200`），自动造数、测退化倍数并出单文件对比报告 |
| `touch` | `tap`、`tap-text`、`type`、`key`、`swipe`、`scroll` | 模拟器零 XCUITest（DTUHID）或真机 HTTP Runner 交互；支持中英文文本输入（`pbcopy`+`Cmd+V`）、按键、Vision OCR 点击、`--wait-static`/`--save`/`--check` 与阅读方向滚动 |
| `driver` | `init`、`status`、`hierarchy` | 导出/查询零依赖真机 Swift HTTP Runner（`XCPointerEventPath` + `AXClientSwizzler`） |
| `perf` | `trace` | 通过 `xctrace` 录制并校验硬件性能指标 |

---

## 演进路线（Roadmap）

- [x] 分组清晰的纯 Rust CLI 框架（`doctor`、`device`、`visual`、`chat`、`run`、`driver`、`perf`）
- [x] 纯 Rust OKLab 感知 Delta-E 对比与对比度拉伸高亮 Diff PNG
- [x] 抗抖动 `wait-static` 终态静止门控
- [x] 零 Key 宿主 AI 视觉协议（`NEEDS_HOST_REVIEW` + `host-review.json` + `SKILL.md`）及 CI `--oracle api` 兜底
- [x] **黑匣子反推引擎**：自动聚合 `.ips` 崩溃日志、同期 OSLog 与高亮 Diff PNG，输出单文件内嵌图 HTML（`postmortem.html`）与 Markdown（`postmortem.md`）复盘报告
- [x] **模拟器零 XCUITest 原生触控注入**：内置 Xcode 27 / iOS 26+ `DTUHID` 轻量 Swift Helper，首次自动编译缓存，免 XCUITest 直接注入 `tap` / `swipe` / `scroll`
- [x] **真机极轻 Swift HTTP Runner**：零第三方依赖（`Network.framework` + `XCPointerEventPath` + `AXClientSwizzler`）的毫秒级真机手势与 Accessibility 守护进程

---

## License

MIT — 详见 [LICENSE](./LICENSE)。
