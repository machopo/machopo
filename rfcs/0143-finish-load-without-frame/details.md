# RFC 0143 的細節

為什麼要做、要做什麼在 `README.md`；這裡放現在用到的地方的盤點、卡住的分析、規範的原文和 Chromium 的對照。

## 現在用到的地方

| 層 | 檔案 | 現在怎麼用 | 這份 RFC 之後 |
| --- | --- | --- | --- |
| renderer | `render_thread/documents.rs` 的 `update_document_rendering` | 載入完之後的那張 frame commit 時，把 `DidFinishLoad`（和 `ReftestWaitEnded`）掛成 swap promise，`load_told` 設成 true | `DidFinishLoad` 不掛，載入完時直接送、不帶 token；`ReftestWaitEnded` 照舊 |
| renderer | `render_thread/documents.rs` 的 `tell_hidden_load`，`render_thread.rs` 的 task 之後和 `set_page_visible(false)` | 隱藏時才載入完的當場送，不帶 token；已經掛上的（`load_told`）不送 | 拿掉，所有情況都走「載入完時直接送」 |
| renderer | `render_thread.rs` 的 `visual_state_promise` | `RequestVisualState` 的 swap promise，只在 `automation` 下答覆，`VisualStateReady` 不帶 token | 帶 token；不看 flag，誰要都答覆 |
| compositor | `swap_promise.rs`、`proxy_impl.rs` | 隱藏時只 break 輸入的 ack，其他 promise 等再顯示 | 不變 |
| protocol | `renderer.rs` 的 `DidFinishLoad`、`ReftestWaitEnded`、`VisualStateReady` | 前兩個帶 `frame_token: Option<u64>` | `DidFinishLoad` 不帶 token，`ReftestWaitEnded` 照舊帶，`VisualStateReady` 帶 |
| protocol | `automation.rs` 的 `Machopo.waitForLoad` | 「載入完、顯示它的 frame 畫出來」才答覆 | 載入完就答覆 |
| browser | `web_contents.rs` | 只記 `failed_subresources` 的警告 | 不變 |
| shell | `automation_session.rs` | `DidFinishLoad` 推進 `loaded`，答覆等著的 `Machopo.waitForLoad`；截圖（`Page.captureScreenshot`、`Machopo.captureWindow`）先要 visual state | `waitForLoad` 只等 `DidFinishLoad`；截圖不變 |
| shell | `headless.rs` | 用 `DidFinishLoad`（或 `ReftestWaitEnded`）的 token 認出要讀回的那張 frame；不帶 token 的是錯誤 | 載入完之後要一個 visual state，它的 token 是載入完的那一張；有 `reftest-wait` 時讀回 `ReftestWaitEnded` 那一張 |
| shell | `automation.rs`（情境的執行器） | 呼叫 `Machopo.waitForLoad`，截圖用 `Machopo.captureWindow` | 截圖本來就要新畫面，不變 |
| driver | `session.rs` 的 `wait_for_load` | `normal` 在 `load` 之後再呼叫 `Machopo.waitForLoad`（期限是 pageLoad 的逾時） | 只等 `load` 的 lifecycle event |
| scripts | `bench/raster/raster.py` | 呼叫 `Machopo.waitForLoad` 之後量 | 不變：答覆之後先等 2 秒才開始量，第一張 frame 早就畫了（`load` 之後約 15 到 20 ms） |
| 測試 | browser 的 `devtools_session`、`window_open`、`loaders`、`multi_local_root`、`navigation`、`process_swap`、`site_per_process`，shell 的 `browser_view`、`documents`、`script`、`window_open`、`network`、`windowless` | 約 40 處斷言比對 `DidFinishLoad`（有的比 token）；browser 的 `DrivenViz::until_loaded` 以為收到它時已經畫好 | 照新的語意改；`until_loaded` 收到之後再要一個 visual state |

## 卡住的分析

2026-11-30，WPT 的 `html/infrastructure/urls/base-url/initial-about-blank-baseURI.window.js` 和 `document-base-url-window-open-about-blank.https.window.js` 跑整個目錄（和 `html/interaction/focus/`、`html/canvas/element/manual/` 一起，預設的平行度）時，大約四到六輪有一輪 wptrunner 回報「TestRunner hit external timeout」：

- 監看這兩個測試、跑超過 12 秒（平常不到 1 秒）就抓 machopodriver 和它底下所有 process 的 stack：machopodriver 停在 `Session::navigate` → `Session::wait_for_load` → `Machopo::call_ok_until(Machopo.waitForLoad)`；browser 的 main thread、renderer 的 main thread 都在閒著等訊息。
- 也就是 Navigate To 已經收到 `load`，在等 `DidFinishLoad`。測試頁在載入時開了彈出視窗（前景分頁），測試分頁被藏起來：載入完之後那張帶著 `DidFinishLoad` 的 frame 已經交給 compositor、還沒畫，compositor 隱藏時只 break 輸入的 ack，這個 promise 等分頁再顯示；`tell_hidden_load` 看到 `load_told` 已經是 true 不送。兩個測試結束時都留著沒關的彈出視窗，測試分頁不再顯示，Navigate To 等到 pageLoad 的逾時（wptrunner 沒設，WebDriver 預設 300 秒）。
- 把 WPT 的逾時放大 30 倍時（`MACHOPO_WPT_TIMEOUT_MULTIPLIER=30`）連續 14 輪不重現：時序改了。

## 規範

- HTML（event loop 的 update the rendering）：「A navigable's rendering opportunities are determined based on hardware constraints such as display refresh rates and other factors such as page performance or whether its active document's visibility state is "visible".」看不見的文件不畫、不跑 animation frame callbacks 是規範允許的；載入完成（`load`、completely loaded）沒有畫面的條件。
- WebDriver（Navigate To 和 page load strategy）：`normal` 對應 document readiness state `"complete"`，`eager` 對應 `"interactive"`；Navigate To「Wait for session's current browsing context's document readiness state to reach readiness target」。沒有畫面的條件。
- WebDriver（Take Screenshot、Take Element Screenshot）：「When the user agent is next to run the animation frame callbacks: … draw a bounding box from the framebuffer」：新畫面在截圖當下保證。

## Chromium

- `content/renderer/render_frame_impl.cc` 的 `RenderFrameImpl::DidFinishLoad`：在 `load` 事件之後由 Blink 的 `FrameLoader` 呼叫，經 mojo 的 `DidFinishLoad` 告訴 browser；不經過 compositor 的 swap promise。
- chromedriver 的 Navigate：等導覽結束、`document.readyState`，不等畫面。
- DevTools 的 `Page.captureScreenshot`：截的當下才從 surface 讀，需要時先要一張新的畫面。
- content_shell 的 web test：測試結束後才合成、讀回像素，不是在載入完時綁定某一張 frame。

## 自動化的輸入

Navigate To 不等畫面之後（「已決定的事項」第 3 條），自動化在新文件載入完、還沒畫出來時送的輸入，碰上 machopo 丟掉「瞄準別份文件」的輸入：compositor 轉給 main thread 的輸入標著它畫面上的文件（第一次 commit 之前是舊的那一份），main thread 的文件已經是新的。2026-11-30 第 1 階段做到一半時，shell 的測試有二十幾個因此失敗（automation pipe 的點擊和按鍵、machopodriver 的 actions、情境的 Tab、`browser_view` 和 `window_open` 的 harness 的點擊）。

Chrome 的做法（2026-11-30 讀的原始碼）：

- `third_party/blink/renderer/platform/widget/input/widget_input_handler_manager.cc`：延後 main frame 更新（`kDeferMainFrameUpdates`）或延後 commit（`kDeferCommits`，paint holding 到第一次有內容的繪製）時，移動以外的輸入 `SuppressEvent`，答覆 `kNotConsumed`；「Tests and other code can allow pre-commit input through the "allow-pre-commit-input" command line flag」。
- `chrome/test/chromedriver/chrome_launcher.cc` 的 `kCommonSwitches` 有 `"allow-pre-commit-input"`：chromedriver 啟動的 Chrome 一律不丟。
- `chrome/test/chromedriver/chrome/navigation_tracker.cc`：Navigate 等 `Page.loadEventFired`（或 `Page.frameStoppedLoading`）和 `document.readyState`，不等畫面。

所以 machopo 照做：`RendererFlags::automation` 時不丟（machopodriver、情境、WPT 都在自動化模式下）。滾輪原本由 compositor 處理，捲的是它畫面上的那一份，新文件畫出來之前是舊的（Chrome 帶這個 switch 時一樣：輸入照樣進 compositor 的舊內容）；整套 WPT 因此有 5 個滾輪的測試失敗，第 2 步改成交給 main thread（`README.md` 的「已決定的事項」第 6 條）。

## 選項的比較

| | 只補洞（隱藏時當場兌現） | 這份 RFC（不綁畫面） | 另加「載入完後第一張畫好的 frame」 |
| --- | --- | --- | --- |
| 規模 | S | 約 M | 約 M |
| 修掉這次的卡住 | 是 | 是 | 是 |
| 其他「看不見」的情況 | 每種各自補 | 沒有這類洞 | 要像素的人照樣要處理 |
| 和規範、Chromium 一致 | 部分 | 是 | 否 |
| 截圖語意 | 不變 | 截圖當下的畫面（WebDriver 的語意） | 不變 |
