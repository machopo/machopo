# RFC 0199 進度：補齊高價值 Window API（`reportError`、`screen`、`visualViewport` 與 `window.stop`）

- 狀態：🚧 已排程：2026-12-11
- 設計文件：`rfcs/0199-window-apis/README.md`
- 開發環境：Windows 11（x86_64）

## 階段狀態

| 階段 | 內容 | 狀態 | Commit |
| --- | --- | --- | --- |
| 第 1 階段 | `self.reportError(error)`、`window.screen`（含 `ScreenOrientation` 與 `ScreenInfo` 管線）與舊相容屬性（`clientInformation`、`status`、`BarProp`） | ✅ 已完成：2026-12-11（待審核與 commit） | — |
| 第 2 階段 | `window.visualViewport`（含 `window` → `visualViewport` `resize` 與 `document` → `visualViewport` `scroll` 步驟）、子樹範圍 `window.stop()`、整合測試、WPT 與文件收尾 | ⏳ 待開始 | — |

## 第 1 階段驗收

| 測了什麼 | 怎麼驗證 |
| --- | --- |
| `ScreenInfo::sanitized()` 非有限座標、負寬高、零色深與 `normalize_screen_color_depth()`（含 `32 -> 24`）及 `is_portrait()` 邊界 | `cargo test -p protocol screen_info`（1 passed） |
| 宣告表與 `dom_wasm` WIT 豁免清單（`Screen`、`ScreenOrientation`、`BarProp` 僅暴露於 JS，WIT 零變動） | `cargo test -p dom_api --test it table`（14 passed）、`cargo test -p dom_wasm --test it wit`（9 passed） |
| `window.screen` 資料優先序（`ScreenInfo` > `window_screen_rect` > viewport）、不觸發 layout flush、detached 回傳值、`[SameObject]`／`[Replaceable]`、唯讀屬性、`screen.orientation` `change` 事件派發、`lock()` 驗證與拒絕、`unlock()` 與 detached iframe `InvalidStateError`、舊相容屬性（`clientInformation`、`status`、六個 `BarProp`），以及 `self.reportError(error)`（型別／參數／receiver 檢查、不觸發物件 getter、re-entrancy、跨 realm receiver 與 `ErrorEvent` realm、detached window） | `cargo test -p dom_js --test it screen::`（4 passed） |
| DedicatedWorker 未取消 `reportError()` 轉送 owner 與 `preventDefault()` 抑制；SharedWorker `reportError()` 不外溢 | `cargo test -p dom_js --test it worker::report_error`（1 passed） |
| `Frame` 的 `effective_screen_portrait()` 優先序與 `advance_screen_portrait()` 狀態轉移（初始設定與 `None` 不誤發） | `cargo test -p renderer --lib screen_orientation`（1 passed） |
| 上游 WPT：新納管 `html/webappapis/scripting/reporterror.any.js`、`reporterror-cross-realm-method.html`、`reporterror-in-detached-window-crash.html`、`screen-orientation/idlharness.window.js`、`lock-bad-argument.html`、`non-fully-active.html`、`orientation-reading.html`、`unlock.html`（共 8 支）；刪除 10 份全數轉綠之既有 `.ini`，並自 `tests/wpt/metadata/css/cssom-view/idlharness.html.ini` 移除 22 項已通過失敗；同時回歸 `html/browsers/the-window-object/` | `python scripts/test.py wpt html/webappapis/scripting/reporterror.any.js html/webappapis/scripting/reporterror-cross-realm-method.html html/webappapis/scripting/reporterror-in-detached-window-crash.html css/cssom-view/cssom-view-window-screen-interface.html css/cssom-view/screen-detached-frame.html css/cssom-view/Screen-pixelDepth-Screen-colorDepth001.html css/cssom-view/screenLeftTop.html css/cssom-view/window-screen-height-immutable.html css/cssom-view/window-screen-height.html css/cssom-view/window-screen-width-immutable.html css/cssom-view/window-screen-width.html css/cssom-view/idlharness.html screen-orientation/ html/webappapis/dynamic-markup-insertion/opening-the-input-stream/no-new-global.window.js html/webappapis/system-state-and-capabilities/the-navigator-object/clientinformation.window.js html/webappapis/system-state-and-capabilities/the-navigator-object/per-global.window.js html/browsers/the-window-object/`（691 checks：641 subtests、50 tests，Expected 691、Unexpected 0） |

## 第 1 階段做過的檢查

- **實作期間發現並修正的問題**：
  - `window.reportError.call(otherWindow, err)` 初版雖派發於 `otherWindow`，但仍在呼叫端 V8 context 建立 wrapper，導致 `event instanceof otherWindow.ErrorEvent` 為 `false`（由 `dom_js` `screen::report_error_semantics_cross_realm_reentrancy_and_detached` 抓到）；改為先於呼叫端 context 擷取 `v8::Exception::create_message()` 與來源位置，再進入 `global.get_creation_context(scope)` 呼叫 `report()`。
  - `reportError()` 依 `html/webappapis/scripting/reporterror.any.js` 不得觸發傳入物件的 `name`、`message`、`fileName`、`lineNumber` 或 `toString` getter，改直接讀取 `message.get(scope)`。
  - `winit` 的 video mode `bit_depth()` 在 8-bit RGBA 顯示器常回報 `32`，依 `css/cssom-view/Screen-pixelDepth-Screen-colorDepth001.html` 與 Chromium 慣例，於 `protocol::renderer::normalize_screen_color_depth()` 將 `0`、`32` 及超出 `u8` 範圍的值正規化為 `24`。
  - `screen-orientation/non-fully-active.html` 要求非 fully active 文件呼叫 `lock()` 時 reject `InvalidStateError`、呼叫 `unlock()` 時同步拋出 `InvalidStateError`，均已於 `crates/dom_api/src/screen.rs` 以 `history::is_fully_active()` 補齊。
- **Mutation test（2026-12-11，`rfcs/0199-window-apis/mutate-stage1.toml`，19/19 caught，10m21s）**：
  - `crates/protocol/src/renderer.rs`（`protocol --lib -- screen_info`）：`protocol_screen_info_allows_non_finite_coord`（6 s）、`protocol_screen_info_allows_negative_extent`（4 s）、`protocol_screen_info_keeps_zero_color_depth`（4 s）、`protocol_screen_info_portrait_includes_square`（4 s）、`protocol_normalize_color_depth_keeps_32`（4 s）— 全數 caught。
  - `crates/renderer/src/frame_view.rs`（`renderer --lib -- screen_orientation`）：`renderer_effective_portrait_skips_screen_info`（25 s）、`renderer_effective_portrait_skips_window_rect`（9 s）、`renderer_advance_portrait_fires_on_initial`（10 s）、`renderer_advance_portrait_clears_on_none`（10 s）— 全數 caught。
  - `crates/dom_js/src/window.rs`、`crates/dom_js/src/listeners.rs`（`dom_js --test it -- screen::report_error`）：`dom_js_report_error_skips_missing_arg_check`（91 s）、`dom_js_report_error_skips_receiver_check`（76 s）、`dom_js_report_explicit_error_invokes_tostring`（83 s）、`dom_js_report_explicit_error_uses_caller_context`（74 s）— 全數 caught。
  - `crates/dom_api/src/screen.rs`（`dom_js --test it -- screen::*`）：`dom_api_screen_skips_screen_info`（85 s）、`dom_api_screen_skips_window_screen_rect`（26 s）、`dom_api_orientation_lock_skips_enum_check`（28 s）、`dom_api_orientation_lock_skips_fully_active_check`（23 s）、`dom_api_orientation_unlock_skips_fully_active_check`（24 s）、`dom_api_bar_prop_always_visible`（24 s）— 全數 caught。
  - 結束後已確認 `target/mutate/originals` 不存在。`mutate-stage1.toml` 將於第 2 階段收尾一併移除。
- **靜態與全區檢查（2026-12-11，Windows 11）**：
  - `python scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`）：6/6 通過。
  - `cargo fmt --check`：通過（0 diff，所有新增／修改檔案皆為 LF）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 clippy warnings，1m09s）。
  - `python scripts/sanity.py docs`：通過（627 docs）。
  - `cargo test --workspace --no-fail-fast`：68 suites，7152 passed / 1 failed / 3 ignored（11m10s）；唯一失敗為 Windows 平行負載下的既有取樣時序抖動 `automation_pipe::the_profiler_samples_the_pages_script`（`[20501, 5397]`），單獨執行 `cargo test -p shell --test it automation_pipe::the_profiler_samples_the_pages_script -- --exact` 通過（1 passed，3.60s）。
  - 視窗層備註：第 1 階段有觸及 `crates/shell/src/window.rs`（新增 `sync_screen_info()` 讀取 `current_monitor()` 並以 `(MonitorHandle, scale.to_bits())` 去重）；尚未於本機彈出真視窗執行 `python scripts/test.py scenarios --window`，留待確認是否於此段或第 2 階段收尾合併前執行。
- **備註**：`docs/limitations.md`、`docs/test-gaps.md`（含真多螢幕 `current_monitor()` 色深僅依視窗層實測／審查）與各 crate README 將於第 2 階段完成、準備 merge 回 `main` 時一併更新收尾。
