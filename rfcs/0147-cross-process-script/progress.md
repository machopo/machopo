# RFC 0147 的進度：跨 process 的 script 和生命週期（遠端 window、`postMessage`、`MessagePort`、`load` 接力）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-01。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. fork 綁 remote context（`061f216`、`6914da8`，release `machopo-v152.2.0-34`）；`bindings` 的 `remote_context` 測試 | 做完，等 release | 2026-12-01 |
| 1b. renderer：`dom::RemoteWindow`、`DomWindow`、遠端的 WindowProxy；`contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名、`closed` | 完成 | 2026-12-01 |
| 1c. Browser 的 proxy 補成整棵樹的鏡像（`previous_sibling`、`replaces`）；整合測試 | 完成 | 2026-12-01 |
| 2. `load` 的接力：`RemoteFrameLoading`、`DispatchLoadEventForFrameOwner`、父頁面的 `load` 等遠端的子 frame、`<iframe onload>`；拿掉 headless 的過渡等待 | 完成 | 2026-12-01 |
| 3. `postMessage` 和導覽：`RouteMessageEvent`、`PostMessageEvent`、來源 proxy 按需補；遠端的 `location`、具名的導覽 | 還沒開始 | |
| 4. 跨網站彈出視窗的 `opener`：Browser 記 opener、main frame 的 proxy、opener 的鏈、`close()`、`closed`、`focus()` | 還沒開始 | |
| 5. 跨 renderer 的 `MessagePort`：port router（開始前再確認一次） | 還沒開始 | |
| 6. 收尾：WPT、文件、限制 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 排程之前（2026-12-01，Linux，Fedora 45，x86_64）

- remote context 的身分互換用暫時的綁定實測過（`details.md` 的「remote context 的驗證」）；綁定和測試都還原了。
- 還沒驗證的：舊文件在 `pagehide` 送的訊息和來源 frame 已經拿掉時的行為（第 4 條的理由是從程式的結構推的）；router 每則訊息兩次 IPC 的延遲。

### 1a、1b（2026-12-01，Linux，Fedora 45，x86_64；V8 是本機從 fork 的 `6914da8` 編的，release 還沒出來）

- **新的測試**：`bindings` 的 `remote_context`（3 個：proxy 從有 context 到沒有、再到有、再到沒有都是同一個物件，沒有 context 時不管 security token 都走 handler；一開始就沒有 context 的；remote instance）。`dom` 的 `frames`（2 個：iframe 的遠端 window 和內容文件互斥、跟著容器走；遠端 window 的子 window 的順序、插入、搬移、拿掉）。`dom_js` 的 `remote_window`（10 個：遠端 parent 底下的 frame 的 `parent`、`top`；子 window 的順序和這個 frame 自己；具名的子 window 和改名；只給跨源的成員；導覽之後位置不變；frame 拿掉之後 `closed`；iframe 的文件換到別的 process、換回來、再換過去，`contentWindow` 都是同一個物件；iframe 移除；遠端的兄弟的順序、同一個 proxy 再說一次）。
- **mutation test**（`mutants-1b.toml`）：28 個，28 個抓到。
- **找到的事**：把既有的 global proxy 交給 `NewRemoteContext` 時 V8 不重設它（交給 `Context::New` 時會），它還接著舊的 window，`bindings::wrap` 的檢查擋下來：在 fork 的 glue 清掉（「已決定的事項」第 12 條）。
- **還不通的**（之後的段落）：遠端 window 的 `location` 丟 `SecurityError`，`postMessage`、`close()`、`focus()` 不做事，`opener` 是 `null`。遠端 parent 的子 window 現在是「後到的排最後」：前一個兄弟要 1c 的協定。
- **跑過的**：`cargo test -p dom -p dom_api -p dom_js -p dom_wasm -p bindings -p renderer -p browser -p shell` 2747 個通過；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項。整個 workspace 的測試在第 1 段結束時跑。

### 1c（2026-12-01，Linux，Fedora 45，x86_64；V8 同上）

- **新的測試**：`dom_js` 的 `remote_window` 多 2 個（local root 取代它的 proxy：位置、window 的身分、同源之後讀得到；local root 被拿掉之後不在遠端 parent 的子 window 裡）。`browser` 的 `site_per_process::every_renderer_of_a_tree_mirrors_all_of_it`（四個 renderer、巢狀的 frame：每個 frame 在每個 renderer 不是它的就是有 proxy；之後建的 frame；搬到兄弟的 process；local root 離開還有別的 frame 的 renderer；拿掉有子 frame 的 frame）。`shell` 的 `site_per_process` 多 4 個（in-process 和真的多 process 各 2 個）：三個 frame（兩個同網站）互相經過 `parent` 看到對方，順序、名字、同 process 的讀得到、別的 process 的只給跨源的成員，頁面拿著的 `contentWindow` 在文件換 process 之後是同一個；一個 frame 從自己的 process 搬到兄弟的、再被拿掉，兄弟拿著的 window 一路是同一個。
- **mutation test**（`mutants-1c.toml`）：16 個，15 個抓到。沒抓到的一個是等價的，從 spec 拿掉了：鏡像走樹時兄弟倒著建（拿掉 `.rev()`）。倒著建時每個 proxy 的前一個兄弟還沒有 proxy，所以排第一個；後建的排到它前面，結果的順序一樣（中間有 local 的或已經有 proxy 的兄弟時也一樣：它們找得到，就排在它們後面）。正著建是為了「前一個兄弟一定已經在」這個比較好講的不變式，不是為了結果。`mutants-1b.toml` 拿掉一個過期的（遠端兄弟的順序，改由這裡的兩個「前一個兄弟」的 mutant 守）。
- **找到的 bug**：子 frame 的節點的名字在 Browser 是空的，直到 renderer 回報改名：proxy 的名字是空的，`parent.名字` 找不到（改成建立時就是容器的 `name`）。local root 被拿掉時，它的 window 還留在遠端 parent 的子 window 裡（`parent.length` 不變）。
- **不穩定的測試**：`shell` 的第二個測試（frame 搬到兄弟的 process）多 process 時大約十幾次有一次搬不過去。**原因是測試自己的競爭，不是輸入的問題**（一開始以為是滑鼠點擊沒送到、和 `--site-per-process` 的輸入分派有關，那個判斷是錯的：改成不靠點擊之後在負載下一樣重現，診斷顯示頁面收到了訊號、設了 `iframe.src`，但 `two-b` 從來沒有被請求）。頁面在那個 frame 的第一份文件剛在別的 process commit、而頁面的 renderer 還沒收到 `SwapLocalToRemote` 的時候設 `src`：導覽是從已經被換掉的 local frame 發的，Browser 把它丟掉（`LocalLookup::Retired`）。Chromium 也一樣（`RenderFrameHostImpl::BeginNavigation`：只有 active 的文件能在它的 frame 發起導覽）。兄弟那邊從一開始就有那個 frame 的 proxy（鏡像），所以它的「看到遠端的 window」不代表那個 frame 已經 commit。測試改成頁面等到 `contentDocument` 是 null（它這邊也換成遠端的）才搬。
- **跑過的**（第 1 段結束）：`cargo test --workspace` 5521 個通過；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項。WPT（預設模式）：`html/browsers/windows`、`html/browsers/the-window-object` 沒有非預期的結果；`webmessaging`、`html/semantics/embedded-content/the-iframe-element`、`html/cross-origin-opener-policy` 只有一個非預期的通過（`the-iframe-element/sandbox-inherit-to-blank-document-unsandboxed.html` 的第四個子測試），在沒有這一段的修改的 branch 上也一樣通過：預期是之前就過期的，不是這一段造成的，沒有動它。
- **改了預期的既有測試**：`browser` 的 `frame_tree::tests::two_slot_speculative_promotion_and_cancellation` 原本釘著子 frame 複製出去的名字是空的，改成容器的 `name`。

### 第 2 段（2026-12-01，Linux，Fedora 45，x86_64；V8 是 `machopo-v152.2.0-34`）

- **新的測試**：`dom_js` 的 `remote_window` 多 2 個（頁面等它在別的 process 的 frame：換成遠端的那一刻算載入中，iframe 的 `load` 先、Browser 說不載入了之後才是 window 的；iframe 被拿掉就不等）。`browser` 的 `frame_tree` 的單元測試加上「只認 frame 現在的 renderer 說的 `DidFinishLoad`」。`shell` 的 `site_per_process` 多 2 個（in-process 和多 process）：頁面有一個慢的遠端 frame（裡面還有第三個 process 的 frame 和一個慢的 script）、一個載入失敗的 frame、一個自己 process 的 frame，每個 iframe 的 `load` 各一次、都在 window 的之前，中間那個 frame 也等它自己的。既有的 `oopif_headless_waits_for_delayed_subframe_load` 在拿掉 headless 的過渡等待之後照樣通過。
- **mutation test**（`mutants-2.toml`）：12 個，12 個抓到。
- **和草稿不同的**：Browser 只告訴父 frame 的 renderer、文件只看直接的子 frame（「已決定的事項」第 6 條和「`load` 的接力」那一節改寫了，附理由）。
- **不穩定的測試**：第 1 段那個 frame 搬家的測試在這一段的修改之後又失敗一次，才查到真正的原因（見上面 1c 的那一條，改過了）。修完之後 `oopif_` 的所有測試一起連跑 80 次都過。
- **跑過的**：`cargo test --workspace` 5525 個通過；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項；WPT（預設模式）`html/semantics/embedded-content/the-iframe-element`、`html/browsers/windows`、`html/browsers/the-window-object`：只有第 1 段記的那個過期的預期。
