---
name: ios-eye
description: Outcome-first iOS UI positioning, visual anomaly, and performance testing CLI. Uses deterministic pixel/anchor checks first and hands off semantic visual assertions to the host AI's built-in vision (zero API keys required).
---

# ios-eye — Host-AI Native Usage Protocol

When running `ios-eye` from a multimodal host agent (Antigravity, Claude Code, Cursor, etc.):

1. **Zero-Key Default (`--oracle host`)**:
   - Do **NOT** ask the user for `GEMINI_API_KEY` or `OPENAI_API_KEY`.
   - Run `ios-eye run <scenario.yaml> --out <dir> --fail-on-error` (or `ios-eye visual ai-assert --prompt "..."`).
2. **Respect `NEEDS_HOST_REVIEW`**:
   - If `ios-eye` outputs `[NEEDS_HOST_REVIEW]` and writes `host-review.json`, **NEVER** declare the test `PASS` yet.
   - Immediately call your native image-reading tool (`read_file`) on every `screenshot_path` (and `diff_image_path` if present) listed in `host-review.json`.
   - Evaluate each `prompt` strictly against the actual pixels:
     - If a loading spinner, skeleton, unexpected blank region, clipped text, or wrong scroll anchor is visible, declare **FAIL** and cite the exact visual defect.
     - Only declare **PASS** when both deterministic checks AND your visual inspection of the pixels succeed.
3. **Headless CI Fallback**:
   - Only pass `--oracle api` in unattended CI environments without a host agent.
