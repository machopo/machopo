# RFC 0143：`DidFinishLoad` 不綁畫面

- 開始日期：2026-11-30
- 狀態：🚧 已排程：2026-11-30
- 進度和驗收：`progress.md`
- 細節：`details.md`

## 摘要

renderer 在文件載入完（`load` 跑完、子資源都載入完或失敗）時就送 `DidFinishLoad`，不再掛在載入完之後的下一張 frame 上、不帶 frame token。要「畫面已經是載入完的樣子」的人（截圖、headless 的讀回）在要的當下自己要一張 frame（現成的 visual state 請求，答覆補上 frame token）。machopodriver 的 Navigate To 照 WebDriver 規範只等 document 的 readiness state，不再等畫面。照 Chromium：它的 `DidFinishLoad` 在 `load` 之後送、和 compositor 的 frame 無關，截圖時才要新的畫面。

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

給改 renderer、shell 的人：

- `DidFinishLoad`、`ReftestWaitEnded` 不帶 frame token，在 renderer 判斷載入完（或 `reftest-wait` 拿掉）的那個 task 之後送，不經過 compositor。
- 要像素的地方（headless 的 `render`、自動化的截圖）要一個 visual state，用 `VisualStateReady` 帶回的 frame token 認出要讀的那一張。

## 詳細設計

每一個用到 `DidFinishLoad` 和它的 frame token 的地方、各自怎麼改，在 `details.md` 的「現在用到的地方」。

### renderer

- `documents.rs`：載入完（`LoadProgress::Loaded`）時送 `DidFinishLoad`，不再在 `update_document_rendering` 裡掛 swap promise。送的時機見「已決定的事項」第 1 條。`load_told` 留著（每份文件只送一次），`tell_hidden_load` 拿掉（不再有隱藏的特例）。
- `reftest-wait`：`ReftestWaitEnded` 也一樣，在 class 拿掉之後送，不帶 token。
- visual state：`VisualStateReady` 帶 frame token（swap promise 本來就拿得到）；headless 的 renderer 沒開 `RendererFlags::automation`，visual state 在 `web_tests` 下也答覆（「已決定的事項」第 2 條）。

### compositor

- 不變：隱藏時只 break 輸入的 ack；visual state 照舊等分頁再顯示（看不見的分頁沒有畫面可截，自動化截圖前本來就把分頁切到前面）。

### shell

- `automation_session.rs`：`Machopo.waitForLoad` 只等 `DidFinishLoad`（「已決定的事項」第 3 條）。`Page.captureScreenshot`、`Machopo.captureWindow` 不變（本來就先要 visual state）。
- `headless.rs`：`render` 這一系列在 `DidFinishLoad`（有 `reftest-wait` 時是 `ReftestWaitEnded`）之後要一個 visual state，讀回 `VisualStateReady` 的 token 那一張 frame；收到不帶 token 的 `DidFinishLoad` 不再是錯誤。

### driver

- `session.rs` 的 `wait_for_load`：`normal` 只等 `load` 的 lifecycle event，不再呼叫 `Machopo.waitForLoad`（「已決定的事項」第 3 條）。

### 測試

- renderer、browser 的整合測試：
  - 看得見的分頁：`DidFinishLoad` 在 `load` 之後送，不必等 BeginFrame；
  - 隱藏的分頁：載入完當場送；
  - 載入完之後才被藏起來的：照樣送（這次的夾縫）；
  - `VisualStateReady` 帶回的 token 是畫好的那一張。
- shell 的 headless 測試：`render`、`render_after_input`、`reftest-wait` 讀回的照樣是載入完的樣子（現有的測試照舊要過）。
- automation pipe 和 machopodriver：Navigate To 在分頁被彈出視窗擋住時照樣回來；截圖照樣是載入完的畫面。
- WPT：`html/infrastructure/urls/base-url/` 那兩個拿掉 known intermittent，用重現的方法（`details.md`）跑到之前會卡住的輪數以上都不卡；`python3 scripts/test.py reftest`、WPT 的 reftest、`scenarios` 全部跑過，重複跑確認截圖沒有變得不穩。
- 動到 automation pipe 的 CDP 方法（`Machopo.waitForLoad`）：照規定跑量測工具的測試（`speedometer_test`、`blink_perf_test`、`raster_test`、`census_test`）。
- mutation test：送 `DidFinishLoad` 的時機、visual state 的 token、`waitForLoad` 的答覆條件。

### 分階段

1. renderer 和 protocol：`DidFinishLoad`、`ReftestWaitEnded` 不綁 frame，`VisualStateReady` 帶 token，headless 改用 visual state 讀回；renderer、browser、shell 的測試。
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
2. **visual state 在 `RendererFlags::web_tests` 下也答覆**（2A）：`visual_state_promise` 的條件放寬成 `automation || web_tests`，shell 的 headless 載入完之後要它。不選讓 headless 的 renderer 一起開 `automation`（2B）：`automation` 還開了 WebDriver 和自動化專用的路（例如 popup blocker 照 Chrome 的 wpt 設定），headless 的測試的語意可能跟著變；請求來自 browser，檢查只是限定誰會送，測試模式自己能要畫面，和 Chromium 的 content_shell 的 web test 模式自己取像素、和自動化那條路分開一樣。
3. **照 WebDriver：Navigate To 只等 `load` 的 lifecycle event，`Machopo.waitForLoad` 只等 `DidFinishLoad`**（3A）：machopodriver 的 `wait_for_load` 不再呼叫 `Machopo.waitForLoad`；截圖（`Page.captureScreenshot`、`Machopo.captureWindow`）照舊自己要新畫面；載入後的點擊和輸入照 renderer 當下的 layout，不看畫好的 frame。不選讓 `Machopo.waitForLoad` 在分頁看得見時再要一個 visual state、畫好才答覆（3B）：多一條「看不見」的分支，以後新的看不見的情況（OOPIF 的子 frame 在畫面外）還要照顧，而要像素的人本來就各自要新畫面。和 chromedriver 一樣（等導覽結束和 `document.readyState`，不等畫面）。實作時確認 `scripts/bench/raster/raster.py` 在 `Machopo.waitForLoad` 之後有沒有假設畫面已經畫好，有的話改成自己要一張 frame。

## 待決定

無。

## 之後的可能

- OOPIF 的子 frame 各自的 `DidFinishLoad`（跨 process 的子 frame 有自己的 local root）照同樣的方式不綁畫面；這份做完之後，子 frame 的載入完成也不會因為它在畫面外被節流而卡住。
