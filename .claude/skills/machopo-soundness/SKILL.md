---
name: machopo-soundness
description: >-
  動到 `crates/bindings` 的 GC、`unsafe` 或 script 執行入口、`crates/ipc` 的 `unsafe`、
  訊息檢查或平台層、`crates/shell` 的 `renderer_sandbox`，或審核與修改 `elise`、`sunaba`
  安全邊界時必須使用。
---

# 安全邊界與 Soundness 檢查流程

動手修改前，先完整閱讀對應的唯一來源文件（不要憑記憶改動）：

- 動到 `bindings` 的 GC、`unsafe`、執行 script 的入口 → 讀 `crates/bindings/soundness.md`
- 動到 `ipc` 的 `unsafe`、訊息檢查或平台層 → 讀 `crates/ipc/soundness.md`
- 動到 `viz_platform` 的 `unsafe` → 讀 `crates/viz_platform/soundness.md`
- 動到 `media_ffmpeg` 或換它的 FFmpeg → 讀 `crates/media_ffmpeg/soundness.md`
- 動到 `media_platform` → 讀 `crates/media_platform/soundness.md`
- 動到 `gl_angle` 或換它的 ANGLE → 讀 `crates/gl_angle/soundness.md`
- 動到 `allocator` 或換它的 mimalloc → 讀 `crates/allocator/soundness.md`
- 動到 process sandbox（`sunaba`）或 renderer sandbox policy（`shell` 的 `renderer_sandbox`）→ 讀 `sunaba` repo 的 docs/soundness.md 和 docs/contributing.md
- 動到 DOM GC（`elise`）→ 讀 `elise` repo 的 docs/soundness.md、docs/api.md 和 docs/contributing.md

## 修改紀律

1. **`unsafe` 只在 `bindings`、`ipc`、`viz_platform`、`media_ffmpeg`、`media_platform`、`gl_angle` 和 `allocator`**（workspace 預設 `unsafe_code = "deny"`）。
2. 每一處 `unsafe` 都必須有 `// SAFETY:` 說明；若改動了安全論證或假設，同步更新對應 crate 的 `soundness.md`（`crates/bindings/soundness.md`、`crates/ipc/soundness.md`、`crates/viz_platform/soundness.md`、`crates/media_ffmpeg/soundness.md`、`crates/media_platform/soundness.md`、`crates/gl_angle/soundness.md` 或 `crates/allocator/soundness.md`）。
3. 處理不可信輸入的 crate 與模組（`browser`、`viz`、`viz_platform`、`net`、`audio`、`blob_storage`、`indexed_db`、`protocol`、`ipc` 與 `shell` 的四個輸入解析檔案：`automation_session.rs`、`devtools_pipe_handler.rs`、`automation_cookies.rs`、`devtools_http_handler.rs`）不可隨意 panic；能改寫成不 panic 就改寫，改不了的寫帶理由的 `#[expect]`（理由寫不變式為何成立、輸入為何破不了），照 `crates/base/README.md` 的規則。
4. 測試守不住、只能靠審查的項目，誠實補進 `docs/test-gaps.md` 的「只靠審查」。

## 驗證清單

- 必跑：`python3 scripts/sanity.py unsafe`、`python3 scripts/sanity.py numerics` 與 `python3 scripts/sanity.py boundary`。
- 動到 `ipc` 核心：照 `docs/testing.md` 的「測試的種類」中 `ipc` 項目，在本機跑相關的 `python3 scripts/test.py ipc fuzz` / `miri` / `models` / `verus` / `tla`（CI 不跑這五項）。
- 動到 Browser 處理 renderer 或 GPU process 的訊息：改動後在本機跑 `python3 scripts/test.py browser fuzz`（每天的 CI 也跑，但只在 `main` 上、每天 30 分鐘）。
- 動到 `media_ffmpeg` 或換它的 FFmpeg：在本機跑 `python3 scripts/test.py media_ffmpeg fuzz`（每天的 CI 也跑；只有 Linux 上的 FFmpeg 帶檢查）。
- 動到 `allocator`：在本機跑 `python3 scripts/test.py allocator miri`（CI 不跑）。
- 動到 GC：不在本機跑 `matrix` / `fuzz`，merge 後在 GitHub Actions 手動開始 `nightly.yml`（選 `gc`）並追蹤結果。
- 動到 `renderer_sandbox` policy：跑 machopo 的 `renderer_sandbox_*` 和 `ipc` 測試。
