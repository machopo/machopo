# RFC 0158：wasm 文件的子 frame

- 開始日期：2026-12-04
- 狀態：✅ 已完成：2026-12-05
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖軌道 D 的 **`E1`**，接在 [RFC 0153](../0153-shared-frame-tree/README.md)（`E2`，engine 共用的 frame 樹）之後。`E1` 開始前要定的那一題（engine 每個 renderer 一個）已經由 [RFC 0136](../0136-multi-local-root-foundation/README.md) 的「已決定的事項」第 5 條定了，這份照著它。

## 摘要

wasm 文件的 `<iframe>` 原本沒有子文件：`dom_wasm` 不建子 frame 的 window，iframe 指的文件不載入，不管是 wasm 的、JS 的還是別的網站的。這份讓它有：

1. **engine 的 hook 沒有預設值**：`dom_api` 的 frame 操作向 engine 問的 hook 原本都有「不做事」的預設值，`dom_wasm` 靠它。改成 engine 一定要回答，漏接會編不過；frame 建和走的時候才問的那幾個在另一個 trait（`FrameHost`），只有 engine 自己的 host 實作。
2. **wasm 文件的 iframe 有 frame 和初始文件**：`dom_wasm` 回答「建一個 window」，共用的 `create_child` 建 frame、告訴 Browser、送出導覽。iframe 指的文件在別的 process 時（JS 的文件、別的網站的文件），走已經共用的「local 換成遠端」那條路。
3. **同一個 renderer 裡的 wasm 子文件**：iframe 指的是同網站的 wasm 文件、`srcdoc`、`data:` 的文件時，它在同一個 renderer 載入、跑自己的 script（每個 script 一個 Store，照舊），畫在 parent 裡，收得到輸入。
4. **frame 換文件是一個共用的操作**（`dom_api::install_new_document`），兩個 engine 都用：原本 V8 自己寫一份、wasm 自己寫一份只認 local root 的。

guest 的介面（WIT）不加東西：guest 還是拿不到別的 frame 的 window 和文件。

RFC 0153 的「之後的可能」留了三項要等第二個 engine 實作才能判斷的，這份都回答了：hook 的預設值（拿掉，「已決定的事項」第 4 條）、`create_window` 沒有共用（共用了，第 10 條）、建 realm 的三個 hook 要不要合併（併了其中兩個，第 11 條）。

## 動機

- **wasm 文件的 iframe 沒有子文件**（這份開始時 `docs/limitations.md` 記的限制）：wasm 文件嵌不了任何東西。JS 文件嵌 wasm 文件已經可以（wasm 文件在自己的 renderer 當 local root），反過來不行。
- **共用的 frame 操作只有一個 engine 真的在用**：RFC 0153 把建子 frame、frame 走了的收尾、三種互換都搬到 `dom_api`，但 `dom_wasm` 不建 window，這些操作在 wasm 上大多提早返回。hook 怎麼切、哪些該必填，只有 V8 一個實作可以參考。
- **靜靜不做事的預設值**：`ScriptEngine` 的 frame 方法在 RFC 0153 已經拿掉預設值（它的「已決定的事項」第 30 條），理由是 `dom_wasm` 靠預設值漏接了 17 個方法沒人發現。`ScriptHost` 的 hook 是同一個問題。

目標（都達成；驗收在 `progress.md`）：

- wasm 文件的 `<iframe>` 有 frame、有初始的 `about:blank`，它的導覽送得出去。
- iframe 指的文件在別的 process 時畫得出來（和 JS 文件嵌跨網站的 iframe 一樣的路）。
- iframe 指的文件是同網站的 wasm 文件時，在同一個 renderer 載入、執行、畫出來、收得到輸入。
- frame 相關的 hook 沒有「漏接就靜靜不做事」的路。

**不在範圍內**：

- guest 碰別的 frame（`contentDocument`、`contentWindow`、`parent`、`top`、`frameElement`）：WIT 不加（「已決定的事項」第 3 條）。
- wasm 文件開新 window（連結的 `target=_blank`、`FrameEngine::OPENS_WINDOWS`）。
- 別的 process 送給 wasm 文件的 `postMessage`（guest 沒有 `message` 事件）。
- 每個 frame 一個 engine（同一個 renderer 裡 JS 和 wasm 的 frame）：RFC 0153 已經寫明不做。
- wasm 文件的 DevTools（沒有 inspector）。

解決的 `docs/limitations.md` 裡的限制：「wasm 文件現在的限制」的「wasm 文件的 iframe 沒有子文件」那一條的前半（它指的文件不載入）。那一條後半（同源的 JS 文件和 wasm 文件拿不到彼此的 `contentDocument`、訊息被丟掉、開不了新 window）留著。

## 設計概要

對寫網頁的人：

```html
<!-- 一份 wasm 文件 -->
<meta name="script" content="wasm">
<script type="application/wasm" src="app.wasm"></script>
<iframe src="widget.html"></iframe>      <!-- 同網站的 wasm 文件：同一個 renderer，跑它自己的 script -->
<iframe src="legacy.html"></iframe>      <!-- 同網站的 JS 文件：另一個 renderer（engine 和 site 一起鎖） -->
<iframe src="https://other.example/"></iframe>  <!-- 別的網站：另一個 renderer -->
<iframe></iframe>                        <!-- 空的：初始的 about:blank -->
<iframe srcdoc="<p>hi</p>"></iframe>    <!-- srcdoc：跟 parent 一樣是 wasm 的文件，同一個 renderer（data: 的也是） -->
```

五個 iframe 都有 frame、都畫得出來。`widget.html` 的 script 拿到的是它自己的 document（`start(document)`），碰不到 parent 的；parent 的 script 也碰不到它的。

對之後改這部分程式的人：加一個 frame 操作要 engine 做的事時，加一個沒有預設值的 hook，兩個 engine 都得寫（不做事的寫一個空的 body 和一句為什麼）。只在 frame 建和走的時候問的加在 `FrameHost`；成員呼叫（`window.open`、設 `iframe.src`）走得到的加在 `ScriptHost`，`ScriptFront` 也要有。

## 詳細設計

開始前的調查（哪些已經共用、wasm 的 engine 哪裡只認 local root、Browser 怎麼選 process）在 `details.md` 的「現況」，是當時的樣子。這裡是最後的設計。

### hook 的規則

`ScriptHost` 上和 frame 有關的 hook 原本 14 個，都有預設值。現在都沒有預設值，和 `ScriptEngine` 的 frame 方法同一個規則（「已決定的事項」第 4 條），分在兩個 trait：

- **`FrameHost: ScriptHost`，8 個**，frame 建和走的時候問的：`terminate_workers`、`realms_gone`、`local_root_gone`、`unload_frame_document`、`window_leaving`、`realm_left`、`make_remote_window_proxy`、`script_on_stack`。只有 engine 自己的 host 實作（`dom_js` 的 `Host`、`dom_wasm` 的 `Host`、`dom_api` 測試的 `TestHost`）；成員函式的 `FrontHost` 不實作，所以「成員的呼叫走不到這些步驟」由編譯器保證（第 6 條）。共用的操作裡除了 `open_window` 和 `navigate_child` 都要求它。
- **`ScriptHost`，開 window 用的 4 個和拿表的 `with_frames`**：`script_stack`、`new_root_realms`、`create_window_realm`、`realm_made`。`window.open` 從成員呼叫進來，所以 `FrontHost` 也有，轉給 `ScriptFront` 上對應的 4 個。
- 原本的另外幾個：`child_view_created`、`child_view_removed` 不是 hook 了，內容在共用的操作裡，經過 host 的 `read` 照 local root 的編號借 layout（第 7 條）；`set_realm_origin` 併進 `create_window_realm`，origin 是它的參數（第 11 條）。

`create_window_realm(cross_origin_isolated, proxy_of, origin)` 一定回一個 window 和它的空文件（第 8 條）。`proxy_of` 是這個 browsing context 之前的 window（`WindowRoot`：這裡的文件的，或遠端的），新 realm 接它的 window proxy；`origin` 是 `RealmOrigin`（新的 opaque、URL 的 tuple origin、不和別人共用、和某個 frame 的 realm 相同），由共用的操作先算好。

### wasm 的子 frame 和初始文件

- `dom_wasm` 的 `Host` 和 `WasmFront` 回答 `create_window_realm`：一份新的 HTML 文件和它的 window，engine 自己的資料是空的（wasm 的 window 沒有 realm；Store 是每個 script 一個）。
- 共用的 `create_child` 之後就走到底：建 `dom` 的 frame、記進 `Frames`、告訴 Browser、建子 frame 的 view。iframe 的導覽交給 local root 的 frame client（`FrameClient::navigate_child`），由它送給 Browser。
- Browser 這一側，有網址的子文件沒有改（`details.md` 的「Browser 怎麼選 process」）：它照文件的 site 和 engine 選 renderer，wasm 的 renderer 不收 JS 的文件，JS 的和別的網站的文件去別的 process，回來叫 wasm 的 renderer 把那個 frame 換成遠端的（`swap_local_to_remote`，RFC 0153 接上的，這份第一次真的走到）。
- **`srcdoc`、`about:blank` 和其他沒有 site 的文件**（第 2 條）：`browser` 的 `prepare_subframe_commit` 對這幾種文件用它們留下來的那個 renderer 的 engine（`inherited_script_engine`），不用 `ScriptEngineKind::of_document` 判斷的。
- `swap_remote_to_local`（文件回到 parent 的 process）：RFC 0153 記了一個順序的問題（先拆 proxy 才向 engine 要 window，engine 不建時 proxy 已經沒了）。兩個 engine 都建，這個問題不存在。
- wasm 的 engine 裡 frame 樹的問答（local root 是誰、page、照樹的順序和照建立的順序的清單、Tab 和鍵盤捲動進出別的 process 的子 frame、focus 的 frame）都轉給 `Frames` 和 `dom_api` 的函式；「照樹的順序走一個 local root 的 frame」從 `dom_js` 搬到 `Frames`（第 9 條）。

### 同一個 renderer 裡的 wasm 子文件

- **換文件是共用的操作 `dom_api::install_new_document`**（第 10 條），local root 的和子 frame 的同一份：舊文件底下的 frame 走掉（子 frame 的先走，`discard_descendants`；local root 的在 frame 改指新文件之後照「iframe 拿掉」走，`frames_gone`）、問 engine `realm_left`、新的 realm 接舊文件（或被取代的 proxy）的 window proxy、origin 照 URL（`about:` 的照 parent）、`dom` 的 frame 改指新文件並從 loading 開始、告訴 Browser 文件建了（子 frame）、告訴 inspector、舊文件的 worker 停掉、記錄換成新的、local root 在樹裡就位。`WasmEngine::create_window` 是對它的一個呼叫；`dom_js` 的 `create_window_reusing` 先看能不能沿用初始 `about:blank` 的 window，不能才呼叫它。
- **`realm_left`**：frame 要換文件了，舊文件在 engine 這邊的東西離開。V8：window 的具名屬性不再找得到它、security token 換回預設的、拆下 global proxy（之後這個 realm 不再跑自己的 microtask）、告訴 inspector。wasm：丟掉那份文件的 script 的 Store。
- **Store 記它是哪個 frame 的文件的 script**（`Script::frame`，原本記 local root）：frame 換文件（`realm_left`）、frame 走了或換成遠端（`realms_gone`）時丟掉它的；local root 銷毀或換成遠端時丟它底下每個 frame 的。
- **iframe 的步驟在 guest 的那一輪結束之後才跑**：建子 frame、拿掉子 frame 的步驟在 `dom_api::update_elements` 裡，wasm 的 engine 只在 parser 和 microtask checkpoint 跑它（engine 自己的 `Host` 底下、DOM 不在 guest 手上的時候）；guest 的成員呼叫回來時不跑（`ScriptFront::update_elements` 在 wasm 是空的）。guest 的每一輪（`turn`）在借出結束之後跑一次 microtask checkpoint，所以 engine 的那次呼叫回來時 frame 已經建了、走了。frame 走了要丟 Store 時沒有 Store 正被借著。JS 文件是成員回來時就跑；guest 看不到 frame（第 3 條），這個先後看不出來。
- **wasm 的 engine 裡收一個 frame 的方法**：大多用 `Frames::document(frame)`，本來就認任何有記錄的 frame（`details.md` 的「現況」數的 21 處是看 helper 的名字 `root_document` 數的，數多了）。真的只認 local root 的是：`create_window` 開頭的檢查和 Store 的歸屬（上面兩條取代）；`tell_lifecycle`（寫死「是最上層」；現在是 `Frames::tell_lifecycle`，從 `dom_js` 搬到 `dom_api`，兩個 engine 都用）；三個只看 local root 那一份文件的（`run_dom_task`、`local_root_run_focus_fixup`、`local_root_animations_want_frames`，改成走 local root 底下每個 frame 的文件）；`unload_document`（只 unload 那一份；改成和 V8 一樣：初始的 `about:blank` 不發事件、往下走子 frame 的文件、unload 的計數涵蓋事件之後的 checkpoint。這一個是整份審核時才發現的，`progress.md`）。
- **renderer**：wasm 的 renderer 裡 `commit_child` 的文件載入帶「wasm 的 script 要執行」（`with_wasm_scripts`；那個 renderer 裡的文件都是 wasm 的文件，第 2 條）。其他（子 frame 的 view、畫、hit test、輸入）是 engine 無關的路，JS 文件已經在用。
- **初始 `about:blank` 的 window 不沿用**：HTML 規定同源的導覽沿用初始文件的 window，`dom_js` 有做。wasm 的 guest 拿不到子 frame 的 window，看不出差別，所以 wasm 一律建新的。

### 和原本不同的行為

JS 文件這一側，這份的目標是不變。變了的：

- **JS 文件的 `srcdoc`、`data:` 的 iframe 寫了 `<meta name="script" content="wasm">` 也還是 JS 的文件**（第 2 條；原本會讓它去 wasm 的 renderer）。
- **子 frame 換文件時 inspector 聽到的先後**：舊 realm 走了（`Runtime.executionContextDestroyed`）現在在 frame client 被告知新文件（`Page.frameNavigated`）之前，原本在之後。和 local root 換文件的先後一致了（那邊本來就是先清掉）。script 看不出差別，看得到的只有接著 DevTools 的用戶端（`Page.frameNavigated` 是 renderer 的 Page agent 在被告知新文件時送的）；`dom_api` 的測試現在守著這個先後。2026-12-05 確認不還原：還原要把 `realm_left` 拆成兩個 hook，其中通知 inspector 的那個在 wasm 是空的。Chrome 實際的先後沒有查證。
- **新 realm 的 security token 設得更早**：在建 context 的下一行，原本是共用的操作回頭再呼叫一次。中間沒有跑 script 的地方。
- **frame 離開的 realm 不再跑自己的 microtask**：本來就是（V8 拆下 global proxy 的結果），原本沒有測試、`docs/test-gaps.md` 記成 JS 看不出差別；現在有測試。

### wasm 文件做完之後還在的差異

- guest 插入或拿掉 iframe 之後，子 frame 到那一輪結束才建、才走；JS 文件是成員呼叫回來時。
- wasm 文件的 `srcdoc`、`data:` 的 iframe 是 wasm 的文件：它裡面的 JS 不跑，`<script type="application/wasm">` 會跑（第 2 條）。
- 子 frame 的文件不沿用初始 `about:blank` 的 window。

### 測試

- `dom_api` 的 `frame_ops`（不帶 engine 的測試 host，hook 被叫的先後記成清單來比）：建和拆子 frame 的 view；`install_new_document` 問 engine 的先後（子 frame 的、local root 的）、`about:` 和 `javascript:` 的 origin、local root 的輸入狀態、走掉的 frame 和 proxy。
- `dom_js`：行為不變靠原有的測試；新的一個是「frame 離開的 realm 不再跑 microtask」。
- `dom_wasm` 的 `frames`（frame client 和 layout 記下被告知的事）：iframe 有 frame 和初始文件；子 frame 換成遠端、換回來；local root 換文件時子 frame 跟著走；focus 進出別的 process 的子 frame；子文件載入、跑 script（guest 是 `page.c`，照文件的 `data-case` 做事）；frame 換文件、走了、換成遠端、local root 換文件或銷毀時丟掉它的 Store、別的 frame 的不動；guest 自己插入、拿掉 iframe；unload 往下走子文件。
- `browser`：沒有 site 的子文件和 `about:blank` 的 engine、選哪個 renderer（那裡 wasm 的 engine 是 V8 頂替的）。
- `shell`（真的 wasm engine，從頭到尾）：wasm 文件嵌同網站的 JS 文件、同網站的 wasm 文件、`srcdoc`，各看它載入了、畫出來。別的網站的子文件沒有（那些測試用 `file:` 的頁面，沒有第二個網站）。
- 情境 `wasm-frames`：wasm 文件裡的 wasm iframe 點得到、打得了字。
- mutation test 每一段一份清單（這個資料夾的 `mutations-stage1.toml` 到 `mutations-stage4.toml`）。

### 分階段

1. **hook 的規則**：拿掉預設值，兩個 engine 明寫；`FrameHost`；子 frame 的 view 是共用的程式。行為不變。
2. **wasm 的子 frame 和初始文件**：`create_window_realm`；別的 process 的子文件走遠端 frame；Browser 對沒有 site 的子文件和 `about:blank` 的 engine 的規則。
3. **同一個 renderer 裡的 wasm 子文件**：換文件的骨架搬成共用的操作，V8 先接上、行為不變，再接 wasm；Store 照 frame；renderer 的 `commit_child`。
4. **收尾**：origin 併進 `create_window_realm`；情境；整份審核（找到 wasm 的 `unload_document`）；文件。

每一段開始前只列那一段要決定的事。第 2 段做完時有一個中間狀態（該留在同一個 renderer 的子文件 Browser 交給了它、它載入不了，頁面的 `load` 等不到），第 3 段解掉；兩段沒有分開 merge。

## 缺點

- **wasm 文件嵌一份同網站的 JS 文件要多一個 renderer process**：engine 和 site 一起鎖。Chromium 沒有這一維，同網站的 iframe 一定在同一個 process。這是 RFC 0136 定的，這份不改，但這份做完之後第一次有人真的會踩到。
- **hook 沒有預設值，每加一個要改好幾個地方**，不做事的也要寫：`FrameHost` 的是三個（兩個 engine、測試的 host）；`ScriptHost` 的還要加 `FrontHost` 和每個 front。
- **wasm 的子文件沒有人用過**：engine 無關的路（輸入、focus 進出、捲動往 parent 傳）在 wasm 的 engine 上第一次走。這份撞到的「只認 local root」的地方有六處（上面「wasm 的 engine 裡收一個 frame 的方法」），其中 `unload_document` 是審核才找到的，不是測試找到的；還有沒撞到的可能。
- **V8 的導覽是兩條路在兩個 crate**：沿用初始 `about:blank` 的 window 那條留在 `dom_js`，其他的在 `dom_api`。
- **`ScriptEngine::unload_document` 的骨架兩個 engine 各一份**（初始文件不發、往下走、計數）：這份只把 wasm 的補成和 V8 一樣，沒有共用（「之後的可能」）。

## 理由和其他做法

- **不做**：wasm 文件維持只當葉節點。代價是共用的 frame 操作一直只有一個 engine 驗證，hook 的切法是猜的。
- **hook 的規則和子 frame 分成兩份 RFC**：不選。哪些 hook 該必填，要第二個 engine 真的實作才知道；分開做的話先定的介面馬上要為 wasm 再動一次。
- **只做遠端的子文件，不做同 renderer 的 wasm 子文件**：不選。wasm 嵌 wasm 是最自然的用法，而且不做的話同網站的 wasm 子文件會卡在「Browser 選了同一個 renderer、renderer 載入不了」。
- **每個 frame 一個 Store**（一個 frame 的所有 script 共用）：不選。現在是每個 script 一個 Store，改這個是另一題（script 之間的隔離），和子 frame 無關。

## 先例

- **Chromium**：`<iframe>` 插入時同步建 `LocalFrame` 和初始的空文件（`HTMLFrameOwnerElement::LoadOrRedirectSubframe`、`LocalFrameClient::CreateFrame`），導覽之後 Browser 決定 `SiteInstance`，要換 process 時原本的 frame 換成 `RemoteFrame`。machopo 的 `create_child`、`swap_local_to_remote` 照這個，這份讓第二個 engine 走同一條路。
- **Chromium 的 `LocalFrameClient`** 是純虛擬的介面，測試用 `EmptyLocalFrameClient` 明寫每個空的實作。hook 的規則照這個：介面沒有預設值，要空的就明寫。
- **換文件在 core**：Blink 的 `DocumentLoader::CommitNavigation` 到 `InstallNewDocument` 不在 bindings，V8 的部分經過 `WindowProxyManager`、`LocalWindowProxy`（建 context 後自己設 security token，通知 inspector 是另一步）。`install_new_document` 和它的 hook 照這個分。
- **`about:srcdoc`**：Chromium 一律留在 parent 的 `SiteInstance`。machopo 照做：`srcdoc` 跟 parent 的 engine（第 2 條）。
- **wasm 在別的瀏覽器**：wasm 經過 JS 碰 DOM，沒有「wasm 文件」，沒有對照。

## 已決定的事項

2026-12-04 確認：

1. **範圍：三種子文件都做**（空的 iframe、別的 process 的文件、同一個 renderer 裡的 wasm 文件），照「分階段」的順序，第 2 段做完是可以停下來看的點。不選只做到第 2 段：同網站的 wasm 子文件會是「Browser 選了同一個 renderer、renderer 載入不了」。不選只做同 renderer 的：它也要先有 frame 和初始文件，分不開。
2. **沒有自己的 site 的子文件不看自己的內容，跟它留下來的那個 renderer 的 engine；`about:blank` 跟發起導覽的那個 renderer 的**（Chromium 的 `srcdoc` 一律留在 parent 的 `SiteInstance`）。一個判斷的函式（`browser` 的 `inherited_script_engine`），在選 process 之前算出 engine；選 process 的三條路不用動。
   - `srcdoc`：parent 的。
   - `data:` 的文件、opaque 的 `blob:` 的文件：和 `srcdoc` 一樣沒有 site（`SiteInfo::of_subframe`），Browser 讓它們留在 parent 的 renderer，或它自己導覽過去時留在原本的 renderer；engine 就是留下來的那個 renderer 的。
   - `about:blank`：發起導覽的那個 renderer 的，沒有發起者（Browser 自己的導覽）才跟 parent。
   - 其他有 site 的文件照舊看自己的開頭。所以 wasm 文件的 iframe 指向圖片、純文字這類不是 HTML 的網址時，它們是 JS 的文件、去 JS 的 renderer（最上層也是這個規則，這份不改）；`data:` 的圖片則留在 parent。
   - 代價：wasm 文件的 `srcdoc`、`data:` 的 iframe 裡的 JS 不跑；JS 文件的 `srcdoc`、`data:` 的 iframe 裡的 `<meta name="script" content="wasm">` 沒有作用（原本會讓它去 wasm 的 renderer，行為變了）。
   - 不選照原本的規則（都看文件自己的開頭）：沒有 site 的文件，engine 和它該留的 renderer 不同時不能留下，而找現成 renderer 的路對沒有 site 的永遠找不到，所以每個這樣的文件各開一個沒有鎖 site 的 renderer、裡面是 parent 的 origin，和 site isolation 的前提衝突（`details.md` 的「Browser 怎麼選 process」；讀程式的結論，沒有跑過）。
   - **確認時的寫法和實作時改的兩處**（第 2 段）：確認的是「`srcdoc` 和 `about:blank` 跟 parent 的 engine」。(a) `data:` 和 opaque 的 `blob:` 當時沒有列：它們和 `srcdoc` 是 Browser 裡同一條路（沒有 site），不選原本規則的理由一樣成立，只改 `srcdoc` 的話那個問題在它們身上還在。(b) `about:blank` 從「跟 parent」改成「跟發起者」：它的 origin 本來就繼承發起者的，Browser 照那個 origin 選 site；engine 跟同一個來源，site 和 engine 才指向同一個 renderer。跟 parent 的話，別的 renderer 裡的子文件把自己導覽到 `about:blank` 時，site 是它自己的、engine 是 parent 的，會為它另開一個 renderer（`browser` 的測試 `a_subframe_with_no_site_runs_as_the_renderer_it_stays_in` 的「JS 的子文件自己去 `about:blank`」那一步）。
3. **guest 的介面（WIT）這份不加跨 frame 的成員**：guest 拿不到別的 frame 的文件和 window。不選只加 `contentDocument`（同源檢查在 `dom_api`、是現成的，但要新的 guest case 才測得到，確認時這台開發機還編不了 guest；第 5 條之後編得了，範圍沒有因此改，留到「之後的可能」）。不選全加（`contentWindow`、`parent`、`top`、`frameElement`）：拿到別的源的 window 之後哪些成員能碰，JS 那邊靠 V8 擋，wasm 要在 host 函式裡自己做，還要讓 guest 拿得到別的 process 的 window，是另一份設計。同一個 renderer 裡可以有同網站、不同源的 frame，所以這不是可以先加再補檢查的事。
4. **frame 的 hook 全部必填**：當時 `ScriptHost` 上的 14 個和 `ScriptFront` 上對應的 5 個（`script_stack`、`new_root_realms`、`create_window_realm`、`set_realm_origin`、`realm_made`）拿掉預設值（最後剩幾個、在哪個 trait 見「詳細設計」的「hook 的規則」），不做事的 engine 明寫空的 body 和一句為什麼。和 `ScriptEngine` 的 frame 方法同一個規則（RFC 0153 的「已決定的事項」第 30 條），也是 Chromium 的 `LocalFrameClient`（純虛擬，測試用 `EmptyLocalFrameClient`）的做法。不選只改「每個 engine 都該回答」的那幾個：哪些是 V8 專屬正是之前猜錯的那種判斷（`realms_gone` 在 wasm 沒有子 frame 時看起來是 V8 專屬的）。不選維持：wasm 補 hook 時漏一個沒有任何訊號。`FrontHost` 沒有轉給 front 的那幾個和兩個 `child_view` 的 hook 在第 6、7 條。
5. **在開發機裝 wasi-sdk、需要時加 guest 的 case 重編**（guest 自己插入 iframe 那條路要新的 case）。2026-12-04 在這台 Linux（x86_64）裝了 wasi-sdk 34.0，沒改原始碼重編三個 guest，和 repo 裡 macOS 編的逐 byte 相同，所以 repo 的 `.wasm` 只在原始碼改了時才變。不選只用現有的 case（那條路只靠審查）。不選由人在 macOS 上編（卡在人的時間）。
6. **frame 建和走的時候問 engine 的 hook 在另一個 trait `FrameHost: ScriptHost`**（當時 7 個，第 10 條加一個）（第 1 段；先試、編得過才用，2026-12-04 試了、成立）：`terminate_workers`、`realms_gone`、`local_root_gone`、`unload_frame_document`、`window_leaving`、`make_remote_window_proxy`、`script_on_stack`。engine 自己的 host 實作，成員函式的 `FrontHost` 不實作；frame 的操作（`open_window`、`navigate_child` 以外）和 `update_elements` 要求它，所以「成員函式的 host 走不到這些步驟」由編譯器保證。開 window 用的（當時 5 個，第 11 條併掉一個）和 `with_frames` 留在 `ScriptHost`，`FrontHost` 照轉。限制只擴散到 `frame_ops.rs` 的 11 個函式和 `frame.rs` 的 `update_elements` 那一串 4 個，沒有碰到 `FrontHost` 走的路。和 RFC 0153 的「已決定的事項」第 23 條的關係：那一條試過 `FrameHost` 又撤掉，當時要搬的是拿表的存取和所有 frame 的 hook（導覽、focus），它們從 `focus.rs`、`input.rs` 走得到，每個 host 都得實作；那些 hook 後來刪了，剩下的這幾個只在 `frame_ops.rs` 裡被呼叫。不選全部經過 front 轉：四個 front 各多寫 7 個，wasm 的那份永遠不會跑。不選 `FrontHost` 明寫空的 body：正確性靠註解，之後有成員函式自己拆 frame 時沒有訊號（原本的退路，沒用上）。
7. **`child_view_created`、`child_view_removed` 不當 hook，是 `dom_api` 共用的程式**（第 1 段）：兩個 engine 的實作會一樣，而共用的操作本來就經過 host 的 `read`、`mutate` 拿得到 layout（`ApiCx` 帶著 engine 的 `Layouts`，捲動、hit test 都這樣用），engine 不用加東西。呼叫的位置不變。layout 照 local root 的編號借（`ApiCx::lend_root_layout`，`Layouts` 照編號、只有一個 layout 的 host 就是那一個），和原本的 hook 找的是同一個：確認時說的「改成找顯示那份文件的 layout、要用測試確認找不找得到」是當時想的做法，實作時發現照編號借一樣寫得出來，那個風險就沒有了。Chromium 的 `LocalFrameView` 也是 core 自己建和拆的。不選留著當 hook：wasm 要照 V8 抄一份。RFC 0153 的第 27 條把它列成 hook 是為了搬的時候先後不變，沒有討論它該不該是 hook。
8. **`create_window_realm` 一定回一個 window**（第 2 段；「hook 的規則」留的那一項）：回傳型別拿掉 `Option`。`swap_remote_to_local` 原本「先拆 proxy、才問 engine，engine 不建時 proxy 已經沒了」的順序問題從型別上消失，`open_window` 的 `expect` 也不用了。wasm 的 front 也照實建（它不會被問到：wasm 文件不開 window）；兩個測試用的 front（不開 window 的）寫 `unreachable!`。
9. **「照樹的順序走一個 local root 的 frame」是 `dom_api` 的 `Frames` 的方法**（第 2 段）：`walk_documents_in`、`in_tree_order`（rendering update 進行中用它開始時走到的那份）。原本在 `dom_js` 的 engine 裡，wasm 要一樣的東西；搬過去兩個 engine 都用。
10. **換文件的骨架抽成 `dom_api` 共用的操作，先試**（2026-12-04 確認；第 3 段開始前）：`dom_js` 的 `create_window_reusing` 裡不沿用初始 window 的那一半（舊文件的子 frame 走、舊 realm 走、新 realm、frame 改指新文件、告訴 Browser、記錄、local root 就位）搬成一個共用的操作，兩個 engine 都用。V8 先接上，`dom_js` 和 `shell` 的測試原樣通過才算成立。成立的條件：新的 hook 不超過 2 個，而且沒有「只有 V8 有意義、wasm 只能寫空 body」的一串 hook；不成立就退回「wasm 自己寫子 frame 的 `create_window`，只把兩邊相同的那段 DOM 操作抽成小函式」。
   - **試了、成立**（2026-12-04）：共用的操作是 `dom_api::install_new_document`。新的 hook 一個，`FrameHost::realm_left`，兩個 engine 都有內容（V8：window 的具名屬性不再找得到它、security token 重設、拆下 global proxy、告訴 inspector；wasm：丟掉那份文件的 script 的 Store）。另外放寬兩個既有的型別：`create_window_realm` 的 `proxy_of` 收 `WindowRoot`（V8 的 DOM window 的 wrapper 就是 global proxy，所以「接誰的 proxy」用 window 表示；拆下之後 `context.global()` 拿不到，要從 window 的 wrapper 拿），`RealmOrigin` 加 `Tuple`。`dom_js` 的 `create_window_reusing` 後半約 250 行變成一個呼叫，`set_security_token` 和 `V8Engine` 的 `settings` 欄位不再需要；`dom_api`、`dom_js`、`renderer`、`browser`、`shell` 的測試沒改就通過。順帶搬的：`tell_lifecycle` 到 `Frames`（wasm 原本寫死「是最上層」）。
   - 為什麼：不抽的話換文件的先後有兩份，之後加一個步驟時漏掉一邊沒有訊號，和第 4 條要修的是同一種問題。建 realm、設 origin、告訴 inspector 的三個 hook（`create_window_realm`、`set_realm_origin`、`realm_made`）已經在，`create_child`、`swap_remote_to_local`、`open_window` 照同一個形狀用著；換文件是第四個同形狀的地方。Chromium 的 `FrameLoader::CommitDocumentLoader` 也在 core，V8 的部分經過 `WindowProxyManager`。
   - 已知的代價：hook 是照 V8 的形狀切的（wasm 那邊大多是空的 body），只有一個真的實作時可能切錯；沿用初始 `about:blank` 的 window 那條路留在 `dom_js`，所以 V8 的導覽是兩條路在兩個 crate；動的是 JS 每次載入文件都走的路，V8 那幾步有先後依賴（先拆舊的 global proxy 才建新 realm、security token 在 script 跑之前、inspector 的通知順序），靠現有的測試和對搬過去的程式跑的 mutation 守；V8 那邊從一個從頭寫到尾的函式變成共用的函式回頭呼叫幾次。
   - 不選不抽（上面的退路）：理由在「為什麼」。不選完全不抽（連相同的那段 DOM 操作也各寫一份）：省不了多少，重複更多。
11. **realm 的 origin 是 `create_window_realm` 的參數，`set_realm_origin` 拿掉；`realm_made` 不併**（2026-12-04 確認；第 4 段，先試）：RFC 0153 的「已決定的事項」第 27 到 29 條留的「建 realm、設 token、告訴 inspector 三個 hook 合成一個」，等 wasm 實作這幾個之後回來看。看的結果：wasm 寫起來不難（一個有內容、兩個空的 body），照那幾條定的判準不需要合併；但四個共用的操作裡「設 origin」都緊跟在「建 realm」後面，中間只有讀 DOM 算 origin，變成參數不改任何先後，wasm 少一個空的 body，也沒有「建了但還沒有 origin」的 realm。
   - 不選三個全併：`create_child` 和 `install_new_document` 裡「告訴 Browser」夾在建 realm 和告訴 inspector 之間，這個先後有測試守著（Browser 先知道 frame，inspector 才聽到它的 realm）；併進去就要改先後，0153 第 29 條不試的理由還成立。Blink 的 `LocalWindowProxy::Initialize` 也是建 context 後自己設 security token，通知 inspector 是另一步。
   - 不選不動：留著一個每次都緊跟在建 realm 後面的 hook，兩個步驟之間的狀態沒有人需要。
   - 成立的條件：`dom_api`、`dom_js`、`dom_wasm`、`renderer`、`browser`、`shell` 的測試原樣通過（`dom_api` 測試的 host 照舊把 origin 記成自己的一行，所以記 hook 先後的斷言不用改），對著這幾行的 mutation 重跑抓得到；不成立就退回。
   - **試了、成立**（2026-12-04）：六個 crate 的測試沒改就通過；三處把「讀 sandbox 和 `document.domain`」提到建 realm 之前，都不依賴新建的文件。V8 那邊 token 在 `create_realm` 裡、context 建好的下一行設，比原本更早（原本是共用的操作回頭再呼叫一次）。mutation 4 條都抓到（`progress.md`）。

## 待決定

沒有。

## 之後的可能

- guest 碰子 frame 的 API：先 `contentDocument`（同源檢查是現成的，開發機也編得了 guest 了）；`contentWindow`、`parent`、`top` 連同 host 函式的同源檢查另一份。
- wasm 文件開新 window。
- guest 的 `message` 事件，別的 process 的 `postMessage` 送得進來。
- **`ScriptEngine::unload_document` 的骨架共用**：兩個 engine 各一份（初始文件不發事件、往下走子 frame、unload 的計數），`dom_api` 另有一份給 iframe 拿掉時用的（`unload_frame`，不做 checkpoint、不回時間）。三份併成一份要先定 checkpoint 怎麼從共用的操作裡做（V8 的 checkpoint 在 engine 上、不在 host 上）。這份的 bug 就是這種「兩邊各一份、漏了一邊」。
- **wasm 的 engine 其他照 V8 抄一份骨架的方法**：這份逐個看過收 frame 的方法，沒有系統地比過兩個 engine 的 `ScriptEngine` 實作哪些步驟一邊有一邊沒有。
- 還沒補的測試在 `docs/test-gaps.md`：wasm 文件的子文件的動畫要不要 frame、JS 頁面裡 wasm 文件的 iframe 的輸入、別的網站的文件在 wasm 文件的 iframe 裡從頭到尾。
