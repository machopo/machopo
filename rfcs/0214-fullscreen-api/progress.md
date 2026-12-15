# RFC 0214 的進度：Fullscreen API（含 OOPIF 跨行程協調、全螢幕退出提示氣泡與 WebDriver `Fullscreen Window`）

開始日期：2026-12-14
完成日期：2026-12-15
平台：Windows 11 x86_64（`rustc` 依 `rust-toolchain.toml` 釘選）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`PermissionsPolicyFeature::Fullscreen`、`<iframe allowfullscreen>`、CSS `:fullscreen`／`:modal`／UA stylesheet、`dom` Top Layer 狀態機與單文件 Fullscreen JS API | 完成 | 2026-12-14 |
| 第 2 階段：`protocol` 定長有界全螢幕 IPC、Browser `FrameTree` 權威 OOPIF 協調與 `renderer` `BeginMainFrame` 全螢幕時序 | 完成 | 2026-12-15 |
| 第 3 階段：`shell` DOM 全螢幕視窗切換、Chrome 隱藏、`Escape` 攔截與 3 秒 `ExclusiveAccessBubble` 提示氣泡 | 完成 | 2026-12-15 |
| 第 4 階段：CDP `windowState`、WebDriver `Fullscreen Window`、`about:demo`／`fullscreen` 情境、WPT `fullscreen/` 納管與收尾 | 完成 | 2026-12-15 |

## 驗收

| 領域 | 實作內容 | 怎麼驗證 |
| --- | --- | --- |
| Permissions Policy 與 CSS／Layout／Paint | `PermissionsPolicyFeature::Fullscreen`（共 17 項）、`<iframe allowfullscreen>` 容器政策與優先序、`:fullscreen` 與 `:modal` 連動（不置 `inert`）、`*|*:not(:root):fullscreen` UA stylesheet、out-of-flow replaced `height: 100%`（全螢幕 `<iframe>` 填滿視窗）、`iframe::backdrop` paint／hit-test／remote-frame geometry 隔離（`pseudo.is_none()` 與 `!hit.hit_backdrop`） | `cargo test -p site -p style -p style_resolver -p layout -p paint` |
| DOM 與單文件 Fullscreen JS API | `TopLayerData::{is_fullscreen, is_direct_fullscreen, is_ancestor_fullscreen}`、`DocumentData` 堆疊／捲動快照（含 OS 退出延遲 resize 補捲）／事件與延遲 Promise 佇列、WHATWG Fullscreen API（`[LegacyLenientSetter]`、`[Unscopable]`、無 legacy 前綴別名、`dom_wasm` WIT 零擴張、Shadow DOM retargeting、`popover="auto"` 自動隱藏、移除頂端與非頂端元素步驟、跨 realm detached iframe `TypeError` reject） | `cargo test -p dom -p dom_api -p dom_wasm -p dom_js --test it fullscreen::` |
| 跨行程 IPC、Browser 協調與 Renderer 時序 | `protocol` 全固定長度 `MaxWireLen` 全螢幕訊息（零新增 `legacy_unbounded`，同步更新 `crates/protocol/MESSAGES.md`）、`BadMessageReason::InvalidFullscreenRequest`（`SenderChecked`）、Browser `FullscreenCoordinator` 單調 `generation` 權威 OOPIF 協調、子 frame `FrameView::pre` 過期快取清除、`BeginMainFrame` `run_fullscreen_steps`（HTML §8.1.7.3 step 12，於派發事件前結算延遲 Promise） | `cargo test -p protocol -p browser -p renderer -p shell --test it fullscreen::`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/test.py boundary` |
| Shell 視窗全螢幕、Chrome 隱藏、`Escape` 與氣泡 | Horizontal／Sidebar Chrome 隱藏（`radius = 0`）、3 秒固定深色半透明 `ExclusiveAccessBubble`（獨立圖層疊於 `Layer::Surface` 之上、滑鼠穿透、窄窗夾緊、自動化抑制）、Browser 強制 `Escape` 攔截（忽略重複按鍵）、獨立 `browser_fullscreen`／`tab_fullscreen` 雙旗標與 `FullscreenLatch` 兩階段 `winit` 無邊框全螢幕同步 | `cargo test -p shell --lib`、`cargo test -p shell --test it fullscreen::`、`python3 scripts/test.py scenarios --window fullscreen sidebar-collapse resize` |
| CDP `windowState`、WebDriver `Fullscreen Window` 與情境／WPT | `protocol::automation::WindowState`（`"normal"`／`"fullscreen"`，拒收 `"minimized"`／`"maximized"` 與 `"fullscreen"` 併用幾何）、`AutomationSession`／`windowless`／`window` 還原 `saved_normal_bounds` 與原子退出、`machopodriver` `Fullscreen Window` 與 `SetWindowRect`（含 `{}`）退出全螢幕、`about:demo` `#fullscreen-demo`、`tests/scenarios/fullscreen.txt`、WPT `fullscreen/` 全目錄與 `wdspec` `/webdriver/tests/classic/fullscreen_window` 納管 | `cargo test -p protocol --test it automation::`、`cargo test -p driver`、`cargo test -p shell --test it windowless::cdp_window_state_fullscreen_and_normal_bounds_roundtrip`、`cargo test -p shell --test it automation_pipe::window_state_fullscreen_and_normal_via_cdp`、`cargo test -p shell --test it webdriver::fullscreen_window_and_set_window_rect_exit_fullscreen`、`python3 scripts/test.py scenarios fullscreen`、`python3 scripts/test.py wpt fullscreen/`、`python3 scripts/test.py wdspec /webdriver/tests/classic/set_window_rect /webdriver/tests/classic/fullscreen_window` |

## 做過的檢查

- **Mutation test（四階段累計 80/80 全數抓到；四份暫存 TOML 已於收尾移除）**：
  - 第 1 階段（2026-12-14）：21/21 抓到（期間補齊 `<iframe allowfullscreen>` 不重複宣告與優先序測試、平行 style 測試觸發多執行緒門檻斷言，以及已開啟 popover 呼叫 `requestFullscreen()` 不消耗 user activation 與呼叫後同步 `showPopover()` 的非同步覆檢）。
  - 第 2 階段（2026-12-15）：19/19 抓到（期間補齊 `FullscreenCoordinator::frames_gone` 同時拆除 `[mid, leaf]` 子樹測試、跨站 `SwapLocalToRemote` retired token 測試與 `shell::fullscreen` `fullscreen_events.len()` 因果斷言）。
  - 第 3 階段（2026-12-15）：18/18 抓到（期間補齊退出全螢幕後驗證 `sidebar_floating` 未誤鎖留於螢幕邊緣的游標／點擊斷言）。
  - 第 4 階段（2026-12-15）：22/22 抓到（期間抓出並修掉 2 處實作缺口與 3 處測試缺口：`protocol/tests/it/automation.rs` 補齊 CDP 實際小寫字串與拒收 `"minimized"`／`"maximized"` 斷言；`paint/src/hit_test.rs` 的 `hit_test_remote_frame` 補上 `if hit.hit_backdrop { return None; }` 防止點擊 `::backdrop` 誤導流至 `pointer-events: none` 遠端 frame；移除 `renderer/src/render_thread/documents.rs` 與 `render_thread.rs::update_begin_main_frame` 重複的 `has_fullscreen_events` 檢查並以 Phase 1b 無 DOM 變更閒置 `fullscreenerror` 守住 `update_begin_main_frame`；另將防禦性等價守衛記於 `docs/test-gaps.md`）。
- **開發與 WPT 實測中抓出並修正的 bug**：
  1. `html.css` 全螢幕規則改為 `*|*:not(:root):fullscreen` 與 `*|*::backdrop` 讓 `<svg>`／`<math>` 命中，並讓 `style_resolver` 跳過 `:root` top-layer `position: absolute` 覆寫。
  2. `crates/layout/src/lib.rs` 的 `replaced_taffy_style` 對 out-of-flow replaced 元素未保留百分比高度，導致全螢幕 `<iframe>` 退回 150 px 高度；已於 out-of-flow 路徑保留百分比／`stretch` 高度（`layout` 73 unit + 566 integration 全過）。
  3. `crates/paint` 全螢幕 `<iframe>` 的 `::backdrop` 與主元素共用 `NodeId`，在 `PrePaint`／`Painter`／`hit_test`／`intersection` 補上 `fragment.pseudo.is_none()` 與 `!hit.hit_backdrop` 隔離。
  4. WHATWG removing steps（`remove-last.html`／`remove-last-sibling.html`）：移除頂端全螢幕元素且尚有底層元素時非同步完整退出並以 `document` 為目標發單一 `fullscreenchange`，移除非頂端元素時靜默移除。
  5. WHATWG iframe fullscreen flag（`document-exit-fullscreen-nested-in-direct-fullscreen-iframe.html`）：以 `is_direct_fullscreen`／`is_ancestor_fullscreen` 區分角色，子文件退出時保留直接全螢幕的 `<iframe>`。
  6. 跨 realm detached iframe（`element-request-fullscreen-and-remove-iframe.html`）：於 `frame_ops::frames_gone` 銷毀 realm 前先透過 `resolver.get_creation_context` 在原 iframe realm reject `TypeError`。
  7. `BeginMainFrame` 時序（`element-request-fullscreen-cross-origin.sub.html`）：將延遲 Promise 結算與 `perform_microtask_checkpoint()` 移入 `run_fullscreen_steps` 緊接於 `fullscreenchange` 派發之前。
  8. 子 frame 過期 `FrameView::pre` 快取（`document-exit-fullscreen-nested-in-iframe.html`）：於父 `update_style_and_layout_inner` 清除子 frame `needs_pre_paint` 時同步清 `child.pre = None`（搭配 `Arc::ptr_eq` 過期防禦），修正子文件 `elementsFromPoint()` 命中舊 fragment 問題。
- **WPT 與 WebDriver（wdspec）**：
  - `python3 scripts/test.py wpt --no-build --processes 4 fullscreen/`（併跑 6 支更新過的既有 WPT）：**9822 checks（9715 subtests, 107 tests），Expected: 9816，Skipped: 6，Unexpected: 0**；`fullscreen/` 全目錄 101 支中 **82 支全綠無 metadata**、6 支停用（Keyboard Lock／`<frameset>`／`<object>`／`window.open` popup sizing 逾時）、13 支記預期失敗基線。
  - 既有納管套件獲益：`html/semantics/popovers/` 3 份 `.ini`（`popover-top-layer-combinations`／`interactions`／`nesting`）全綠移除；`html/dom/reflection-embedded.html.ini`、`screen-orientation/orientation-reading.html.ini` 與 `screen-orientation/unlock.html.ini` 共減少 41 條失敗。
  - `python3 scripts/test.py wdspec --no-build /webdriver/tests/classic/set_window_rect /webdriver/tests/classic/fullscreen_window`：**128 checks（121 subtests, 7 tests），Expected: 128，Unexpected: 0**；`set_window_rect/set.py.ini` 原先 3 條 `ERROR` 轉為 `PASS` 並移除。
- **情境與真視窗驗證（Windows 11, RX 7900 XTX, Dx12）**：
  - `python3 scripts/test.py scenarios fullscreen`：2/2 通過（單行程／多行程）。
  - `python3 scripts/test.py scenarios --window fullscreen`：1/1 通過，並檢視 `target/automation-results/` 真視窗截圖確認進出全螢幕與退出還原無異常；另於第 3 階段完成 `scenarios --window sidebar-collapse resize`（4/4 通過並目檢截圖）。
- **Process 邊界壓力、格式、靜態分析、Sanity 與全 Workspace 測試**：
  - `python3 scripts/test.py boundary`（65/65 expected）、`--explore 20`（20/20 expected）與 `scripts/sanity_boundary_test.py`（18/18 OK）全數通過。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`git diff --check`、`python3 scripts/protocol_overview.py --check` 與 `python3 scripts/sanity.py` 七項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
  - 最終全 workspace 測試（`cargo test --workspace`）：`shell` 之前所有 crate 與補跑之 `shell --lib`（122 passed）／`--doc`、`site`、`sql`、`style`、`style_resolver`、`text`、`trace_event`、`ui`、`viz`（174 passed）、`viz_platform`（22 passed）、`webcrypto`（12 passed）皆全數通過；`shell --test it` 在 1040 個多行程測試高併發下 1037/1040 通過（本 RFC 全部測試通過），其餘 3 項與本 RFC 無關：2 項 `automation_pipe`（`a_client_not_reading_doesnt_hold_machopo_up`、`discovery_tells_of_the_tabs`）以 `--test-threads=1` 單獨驗證 2/2 通過（5.61s），1 項 `blob_registry::blob_stream_and_text_stream_multi_process` 為該既有測試於 `/truncate` barrier 僅讀 512 B 即 drop `TcpStream` 觸發 Windows Winsock TCP RST 的既有問題。
  - Rebase 至 `47a373cb`／`506a95fc` 後將 `fullscreen_bubble` 併入 `BrowserView::next_deadline()`／`tick()` 並補齊 `crates/shell/tests/it/fullscreen.rs` 3 處 `devtools_message` `Result` 斷言，複驗 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`protocol_overview.py --check`、`sanity.py` 八項（含 `tla`）、`sanity_boundary_test.py`（20/20）、`browser`／`renderer`／`driver`／`protocol`／`dom_js`／`paint`／`shell --lib`（125 passed）／`shell --test it` 全螢幕整合（7/7）與 `scenarios fullscreen`（2/2）皆通過。
  - 因擴充 `TopLayerData`／`DocumentData` GC 欄位，待 merge 回 `main` 後於 GitHub Actions 手動觸發 `nightly.yml` 驗證 GC `matrix`／`fuzz`。
