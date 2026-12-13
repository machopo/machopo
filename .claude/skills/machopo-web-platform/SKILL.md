---
name: machopo-web-platform
description: >-
  新增 DOM API、CSS property 或 pseudo-class、繪圖功能（PaintOp / filter / shader / blend mode）、
  改動 hit test 或 parse fast path，或新增 renderer main thread event loop 工作與跨 process 邊界變更時使用。
---

# 新增 Web 平台與渲染功能檢查清單

改動下列領域時，漏改對應位置多半不是 crash，而是**畫面不更新、事件不發生或晚發生**，測試常常看不出來。動手前先讀對應章節：

- **新增 DOM API** → 讀 `crates/dom_api/README.md` 的「怎麼新增一個 API」。
- **新增繪圖功能（新的 `PaintOp`、filter、shader、blend mode）或改 `raster` playback** → 讀 `docs/render-gaps.md`（Vello 缺什麼、目前補在哪）。
- **新增 CSS property、pseudo-class、影響 style 的 DOM 狀態、box 畫的新輸入，或改 hit test、parse fast path** → 讀 `docs/architecture.md` 的「快取和增量：加新東西時要跟著改的地方」。
- **新增 renderer main thread 的新工作（新 timer、task、task 之後的步驟、DevTools 或 Browser 要當場知道的事），或改 `RenderThread::run`、`after_task`、scheduler** → 讀 `docs/architecture.md` 的「Event loop：加新的工作時要跟著改的地方」。
- **改動 renderer 與 Browser / Viz 之間的東西（`protocol`、啟動參數、renderer 全域狀態）** → 讀 `docs/architecture.md` 的「Process 的邊界」與 `crates/protocol/README.md`：
  - 新增或修改 `protocol` 訊息須帶 `#[derive(MaxWireLen)]`，變長欄位改用有界容器或 `BoundedWire`（禁止新增裸 `String`/`Vec`/未加界 `BigBuffer` 或 `#[wire_len(legacy_unbounded)]`）；非預設 variant 補 `/// @boundary` 標註並執行 `python3 scripts/protocol_overview.py` 更新 `crates/protocol/MESSAGES.md`。
  - 五個邊界 crate（`browser`、`renderer`、`compositor`、`viz`、`protocol`）禁止用 `let _ =` 丟棄送訊結果（`clippy::let_underscore_must_use`）；`BROWSER_SIDE` 不新增無界 channel；新增 `BadMessageReason` 時於 `crates/browser/src/bad_message.rs` 補齊 `sender_guard()`。

## 改完後核對

1. 確認 debug build 的快取與增量交叉檢查（`docs/testing.md` 的「快取和增量的交叉檢查」）全部通過。
2. 跑靜態檢查：`python3 scripts/sanity.py deps`、`python3 scripts/sanity.py spans`、`python3 scripts/sanity.py boundary`、`python3 scripts/protocol_overview.py --check`。
3. 確認 `V8` 專屬程式仍只留在 `bindings` 和 `dom_js`（`gc_bench` 例外），`dom_api` 與 `renderer` 維持與 engine 無關。
4. 依改動領域補上 WPT 或 reftest，並跑相關測試與 mutation test（見 `machopo-testing`）。
