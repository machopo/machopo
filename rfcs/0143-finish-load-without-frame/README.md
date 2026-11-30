# RFC 0143：`DidFinishLoad` 不綁畫面

- 開始日期：2026-11-30
- 狀態：🚧 已排程：2026-11-30
- 進度和驗收：`progress.md`
- 細節：`details.md`

## 摘要

renderer 在文件載入完（`load` 跑完、子資源都載入完或失敗）時就送 `DidFinishLoad`，不再掛在載入完之後的下一張 frame 上、不帶 frame token。要「畫面已經是載入完的樣子」的人（截圖、headless 的讀回、等畫面的測試）在要的當下自己要一張 frame（現成的 visual state 請求，誰要都答覆，答覆補上 frame token）。machopodriver 的 Navigate To 照 WebDriver 規範只等 document 的 readiness state，不再等畫面。照 Chromium：它的 `DidFinishLoad` 在 `load` 之後送、和 compositor 的 frame 無關，截圖時才要新的畫面。

## 動機

現在 `DidFinishLoad` 是一個 swap promise：載入完之後的那張 frame commit 給 compositor 時掛上去，那張 frame 畫出來才送，帶它的 token。這讓一則訊息同時說「載入完了」和「這張 frame 是載入完的畫面」，自動化等它回來就能截到載入完的樣子。

代價是看不見的分頁不畫 frame，綁在 frame 上的通知跟著卡住，於是有了補洞：隱藏時才載入完的由 `tell_hidden_load` 當場送；輸入的 ack 在隱藏時當場答覆。還有一個沒補到的夾縫：載入完、那張 frame 已經交給 compositor、還沒畫就被藏起來（頁面載入時開了前景的彈出視窗，machopo 的彈出視窗是分頁）。compositor 隱藏時只 break 輸入的 ack，`DidFinishLoad` 等分頁再顯示，`tell_hidden_load` 又因為已經掛上而不送。彈出視窗一直不關時，machopodriver 的 Navigate To 在 `Machopo.waitForLoad` 上等到 pageLoad 的逾時（預設 300 秒），wptrunner 25 秒就判定 browser 沒回應。WPT 的 `html/infrastructure/urls/base-url/` 有兩個測試因此偶爾逾時（抓到時的 stack 和重現的方法在 `details.md`）。

規範也不要求這個綁定：HTML 的載入完成是文件生命週期的一步，和畫面無關，看不見的文件沒有 rendering opportunity 是規範允許的；WebDriver 的 Navigate To 只等 document 的 readiness state（`normal` 是 `"complete"`），「畫面要是新的」放在 Take Screenshot 的當下（「When the user agent is next to run the animation frame callbacks」）。

目標：

- 載入完成不依賴畫面：看不見的分頁、在 frame 畫出來之前被藏起來的分頁，`DidFinishLoad` 照樣當場送，這類「看不見就卡住」的洞從根本上沒有。
- 截圖和讀回的像素照樣是載入完（和 `reftest-wait` 結束）之後的樣子：由要像素的那一方在要的時候要一張新的 frame。
- machopodriver 的 Navigate To 照 WebDriver 規範：只等 readiness state。
- 拿掉補洞的路徑（`tell_hidden_load`、隱藏時特例的 `DidFinishLoad`），WPT 那兩個 known intermittent 拿掉。

要解決的 `docs/limitations.md` 的限制：

- 「隱藏的分頁不畫、不跑 `requestAnimationFrame`」那一條裡 `DidFinishLoad` 跟著 frame 送、要等分頁再顯示（和 machopodriver 的 Navigate To 因此一直等）的部分；不畫、不跑 rAF 照舊。

不在範圍內：

- 背景分頁要不要畫、要不要跑 rAF（照舊不畫、不跑，和 Chrome 一樣）；Chrome 對背景分頁計時器的節流。
- 彈出視窗開成獨立的視窗（machopo 的彈出視窗一律是分頁）。
- 真視窗模式的截圖（`--window`）以外的 UI 行為。

## 設計概要

給用自動化的人（machopodriver、情境、WPT）：

- Navigate To（和 `Page.navigate`）在 `load` 之後就回來，不等畫面，背景的分頁也一樣。之後的 Take Screenshot、`Page.captureScreenshot`、`Machopo.captureWindow` 照舊在截圖當下要一張新的 frame，截到的是載入完的樣子。
- `Machopo.waitForLoad` 在載入完就答覆（看得見、看不見都一樣）；它的 `normal` 策略的「載入完、而且畫好」由截圖自己保證。
- 頁面載入時開了前景的彈出視窗，Navigate To 不再卡住。
- Navigate To 回來時頁面可能還沒畫出來：自動化送的點擊、按鍵照樣進到這份文件（`RendererFlags::automation` 時不丟「第一張 frame 之前」的輸入，像 chromedriver 啟動 Chrome 時帶的 `--allow-pre-commit-input`）；滾輪捲的是畫面上的（compositor 的），新文件畫出來之前是舊的那一份，所以要捲新頁面的先等它畫好（截一次圖）。真人用的視窗照舊丟掉。

給改 renderer、shell 的人：

- `DidFinishLoad` 不帶 frame token，在 renderer 判斷載入完的那個 task 之後送，不經過 compositor。`ReftestWaitEnded`（只有 headless 的測試 harness 用）照舊跟著顯示 class 已拿掉的那張 frame 送（「已決定的事項」第 4 條）。
- 要像素的地方（headless 的 `render`、自動化的截圖、browser 的測試等畫面的 `DrivenViz::until_loaded`）要一個 visual state，用 `VisualStateReady` 帶回的 frame token 認出要讀的那一張。

## 詳細設計

每一個用到 `DidFinishLoad` 和它的 frame token 的地方、各自怎麼改，在 `details.md` 的「現在用到的地方」。

### renderer

- `documents.rs`：載入完（`LoadProgress::Loaded`）時送 `DidFinishLoad`，不再在 `update_document_rendering` 裡掛 swap promise。送的時機見「已決定的事項」第 1 條。`load_told` 留著（每份文件只送一次），`tell_hidden_load` 拿掉（不再有隱藏的特例）。
- `reftest-wait`：`ReftestWaitEnded` 照舊跟著顯示 class 已拿掉的那張 frame 送、帶它的 token（「已決定的事項」第 4 條）。
- visual state：`VisualStateReady` 帶 frame token（swap promise 本來就拿得到），不看 flag，誰要都答覆（「已決定的事項」第 2 條）。
- 輸入：compositor 給轉到 main thread 的輸入標上畫面上的文件，main thread 丟掉瞄準別份文件的（真人點的是還在畫面上的舊頁面）；`RendererFlags::automation` 時不丟，交給現在的文件（「已決定的事項」第 5 條）。

### compositor

- 不變：隱藏時只 break 輸入的 ack；visual state 照舊等分頁再顯示（看不見的分頁沒有畫面可截，自動化截圖前本來就把分頁切到前面）。

### shell

- `automation_session.rs`：`Machopo.waitForLoad` 只等 `DidFinishLoad`（「已決定的事項」第 3 條）。`Page.captureScreenshot`、`Machopo.captureWindow` 不變（本來就先要 visual state）。
- `headless.rs`：`render` 這一系列在 `DidFinishLoad` 之後要一個 visual state，它的 token 是載入完的那一張（`frames_drawn_after_load` 從它之後算起）；沒有 `reftest-wait` 時讀回它，有的話讀回 `ReftestWaitEnded` 那一張。

### driver

- `session.rs` 的 `wait_for_load`：`normal` 只等 `load` 的 lifecycle event，不再呼叫 `Machopo.waitForLoad`（「已決定的事項」第 3 條）。

### 測試

- renderer、browser 的整合測試：
  - 一張 frame 都畫不出來的分頁（Viz 不送 BeginFrame，和在 frame 畫出來之前被藏起來的一樣）照樣收到 `DidFinishLoad`；
  - 隱藏的分頁：載入完當場送（現有的測試）；
  - 沒有任何 flag 的 renderer 也答覆 visual state，帶回的 token 是交給 Viz 的那一張；
  - browser 的測試等「載入完、畫好」改成載入完再要一個 visual state（`DrivenViz::until_loaded`）；
  - 自動化的分頁：Viz 扣住 frame、新文件載入完但沒畫時，點擊照樣到它（跟著連結走）；真人的照舊丟掉（現有的測試）。
- shell 的測試：真人的輸入（`browser_view`、`window_open` 的 harness）在載入完之後等顯示的分頁畫好再點；automation pipe 的測試捲動和看 trace 之前先截一次圖；machopodriver 的 Navigate To 在 `load` 之後卡住、畫不出來的頁面上照樣回來（改寫原本測「等那張 frame 到逾時」的測試）。
- shell 的 headless 測試：`render`、`render_after_input`、`reftest-wait` 讀回的照樣是載入完的樣子（現有的測試照舊要過）。
- automation pipe 和 machopodriver：Navigate To 在分頁被彈出視窗擋住時照樣回來；截圖照樣是載入完的畫面。
- WPT：`html/infrastructure/urls/base-url/` 那兩個拿掉 known intermittent，用重現的方法（`details.md`）跑到之前會卡住的輪數以上都不卡；`python3 scripts/test.py reftest`、WPT 的 reftest、`scenarios` 全部跑過，重複跑確認截圖沒有變得不穩。
- 動到 automation pipe 的 CDP 方法（`Machopo.waitForLoad`）：照規定跑量測工具的測試（`speedometer_test`、`blink_perf_test`、`raster_test`、`census_test`）。
- mutation test：送 `DidFinishLoad` 的時機、visual state 的 token、`waitForLoad` 的答覆條件。

### 分階段

1. renderer 和 protocol：`DidFinishLoad` 不綁 frame，`VisualStateReady` 帶 token、誰要都答覆，自動化不丟第一張 frame 之前的輸入；headless 和測試的 harness 改用 visual state 等畫面；renderer、browser、shell 的測試。
2. 自動化：`Machopo.waitForLoad`、machopodriver 的 Navigate To、`raster.py`；WPT 的兩個 known intermittent 拿掉；reftest、WPT、情境、量測工具全部跑過；文件（`crates/shell/README.md` 的 `Machopo.waitForLoad`、`docs/limitations.md`）。

## 缺點

- 截圖的時機從「載入完那一張」變成「截圖時要的那一張」：之間如果頁面又改了（載入完之後 script 的變化），截到的是新的樣子。這是 WebDriver 和 Chrome 的語意，但 machopo 現有的 reftest 和情境要重新確認沒有依賴舊語意而變得不穩。
- headless 每次讀回多一個 visual state 的來回（一張 frame 的時間）。
- 牽動 renderer、protocol、shell、driver 和測試約 12 個檔案的斷言，規模約 M。

## 理由和其他做法

- **只補洞**（隱藏時 `DidFinishLoad` 的 promise 當場兌現，和輸入的 ack 一樣）：小，能修掉這次的卡住，但留著「通知綁畫面」的設計，之後新的「看不見」情況（OOPIF 的子 frame 在畫面外、被節流）還會再出洞。不選。
- **維持綁 frame、另加「載入完之後第一張畫好的 frame」的訊息**：和 visual state 重複，而且要像素的人照樣要處理看不見的情況。不選。
- 不做：WPT 那兩個測試一直是 known intermittent，頁面載入時開前景彈出視窗的自動化流程偶爾等到逾時。

完整的比較在 `details.md`。

## 先例

- Chromium：`RenderFrameImpl::DidFinishLoad` 在 `load` 事件之後送給 browser，和 compositor 的 frame 無關；chromedriver 的 Navigate 等載入完和 `document.readyState`，不等畫面；截圖（DevTools 的 `Page.captureScreenshot`）在截的時候才要新的畫面。
- WebDriver：Navigate To 等 readiness state，Take Screenshot 在下一次跑 animation frame callbacks 時截。

## 已決定的事項

2026-11-30 確認：

1. **`DidFinishLoad` 在 renderer 每個 task 之後檢查載入完時送**（1A）：現在 `tell_hidden_load` 的位置，拿掉「隱藏時才做」的條件。不選在 `dom_api` 的 `document_loader` 推到 `Loaded` 時回呼 renderer（1B）：要多一個 `FrameClient` 的方法，還要顧它和 task 之後才送的其他通知的先後；1A 在同一個 task 結束時送，`load` 的 handler 都跑完了，對 browser 來說和 Chromium（Blink 在 `load` 分派完之後、同一個 task 裡呼叫 `RenderFrameImpl::DidFinishLoad`）一樣，子資源在網路的回呼裡載入完的情況也接得到。
2. **visual state 不看 flag，誰要都答覆**：`visual_state_promise` 不再檢查 `RendererFlags`。請求只會從 browser 來（自動化的截圖、headless、測試），答覆只說哪一張 frame 畫好了，沒有副作用；和 Chromium 的 `VisualStateRequest` 一樣沒有 flag。不選讓 headless 的 renderer 一起開 `automation`：`automation` 還開了 WebDriver 和自動化專用的路（例如 popup blocker 照 Chrome 的 wpt 設定），headless 的測試的語意可能跟著變。
   - 2026-11-30 原本決定的是「`web_tests` 下也答覆」（`automation || web_tests`），同一天實作第 1 階段時改成不看 flag：browser 的整合測試等「載入完、畫好」（`DrivenViz::until_loaded`，十幾個測試共用）以前靠 `DidFinishLoad` 帶的 frame，現在要一個 visual state，而它們的分頁 `automation`、`web_tests` 都沒開；為此開 `web_tests` 會在被測的頁面裝 `testRunner`，改用「收到 `DidFinishLoad` 之後才送的 BeginFrame 畫的那一張」判斷，在一直跑 `requestAnimationFrame` 的頁面上不可靠。
3. **照 WebDriver：Navigate To 只等 `load` 的 lifecycle event，`Machopo.waitForLoad` 只等 `DidFinishLoad`**（3A）：machopodriver 的 `wait_for_load` 不再呼叫 `Machopo.waitForLoad`；截圖（`Page.captureScreenshot`、`Machopo.captureWindow`）照舊自己要新畫面；載入後的點擊和輸入照 renderer 當下的 layout，不看畫好的 frame。不選讓 `Machopo.waitForLoad` 在分頁看得見時再要一個 visual state、畫好才答覆（3B）：多一條「看不見」的分支，以後新的看不見的情況（OOPIF 的子 frame 在畫面外）還要照顧，而要像素的人本來就各自要新畫面。和 chromedriver 一樣（等導覽結束和 `document.readyState`，不等畫面）。實作時確認 `scripts/bench/raster/raster.py` 在 `Machopo.waitForLoad` 之後有沒有假設畫面已經畫好，有的話改成自己要一張 frame。
4. **`ReftestWaitEnded` 照舊跟著顯示 class 已拿掉的那張 frame 送**（2026-11-30，實作第 1 階段時定的，原本寫的是和 `DidFinishLoad` 一樣拆開）：它只有 shell 的 headless 測試 harness 用（WPT 的 reftest 由 wptrunner 用 script 等 `reftest-wait`，再透過 WebDriver 截圖），headless 只有一個一直看得見的分頁，不會碰到「看不見就卡住」。拆開的話，harness 收到它之後要再要一個 visual state，那時拿掉 class 的那張 frame 可能已經 commit，visual state 就多畫一張頁面沒畫的 frame，數「載入後畫了幾張」的測試（`frames_drawn_after_load`）跟著訊息和 BeginFrame 的先後變得不穩。
5. **`RendererFlags::automation` 時，不丟瞄準還沒畫出來的文件的輸入**（2026-11-30，實作第 1 階段時定的）：照 Chrome。Blink 的 `WidgetInputHandlerManager` 在延後新文件的 main frame 更新或 commit（paint holding，到第一次有內容的繪製）時丟掉移動以外的輸入（「We don't want users interacting with stuff they can't see」），machopo 丟掉瞄準畫面上舊文件的輸入是同一件事；chromedriver 啟動 Chrome 時一律帶 `--allow-pre-commit-input`（`chrome_launcher.cc` 的 `kCommonSwitches`），自動化的輸入不丟。第 3 條（Navigate To 不等畫面）之後，自動化在載入完、還沒畫出來時送的點擊和按鍵原本會被丟掉，shell 的測試有二十幾個因此失敗。不選讓 `Machopo.waitForLoad` 在分頁看得見時再等一張 frame（第 3 條的 3B）：Navigate To 比 WebDriver 和 chromedriver 多等，留著「看不見」的特例；也不選讓自動化在送輸入之前才等第一張 frame（shell 排隊、等 visual state）：機制多一套，假設「載入完就畫好」的截圖、trace 的測試照樣要改。滾輪由 compositor 捲畫面上的那一份（新文件畫出來之前是舊的），和 Chrome 帶這個 switch 時一樣。

## 待決定

無。

## 之後的可能

- OOPIF 的子 frame 各自的 `DidFinishLoad`（跨 process 的子 frame 有自己的 local root）照同樣的方式不綁畫面；這份做完之後，子 frame 的載入完成也不會因為它在畫面外被節流而卡住。
