# RFC 0158：wasm 文件的子 frame

- 開始日期：2026-12-04
- 狀態：🚧 已排程：2026-12-04
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖軌道 D 的 **`E1`**，接在 [RFC 0153](../0153-shared-frame-tree/README.md)（`E2`，engine 共用的 frame 樹）之後。`E1` 開始前要定的那一題（engine 每個 renderer 一個）已經由 [RFC 0136](../0136-multi-local-root-foundation/README.md) 的「已決定的事項」第 5 條定了，這份照著它。

## 摘要

wasm 文件的 `<iframe>` 現在沒有子文件：`dom_wasm` 不建子 frame 的 window，iframe 指的文件不載入，不管是 wasm 的、JS 的還是別的網站的。這份讓它有：

1. **先收緊 engine 的 hook**：`dom_api` 的 frame 操作向 engine 問的那 14 個 hook（`ScriptHost` 上的）現在都有預設值，`dom_wasm` 靠預設值「不做事」。改成 engine 一定要回答，漏接會編不過。這是後面兩步的前置，行為不變。
2. **wasm 文件的 iframe 有 frame 和初始文件**：`dom_wasm` 回答「建一個 window」，共用的 `create_child` 就會建 frame、告訴 Browser、送出導覽。iframe 指的文件在別的 process 時（JS 的文件、別的網站的文件），走已經共用的「local 換成遠端」那條路。
3. **同一個 process 裡的 wasm 子文件**：iframe 指的是同網站的 wasm 文件時，它在同一個 renderer 載入、跑自己的 script（每個 script 一個 Store，照舊），畫在 parent 裡，收得到輸入。

guest 的介面（WIT）不加東西：guest 還是拿不到別的 frame 的 window 和文件。

（2026-12-04 確認；各段開始前才定的在「待決定」。）

## 動機

- **wasm 文件的 iframe 沒有子文件**（這份開始時 `docs/limitations.md` 記的限制）：wasm 文件嵌不了任何東西。JS 文件嵌 wasm 文件已經可以（wasm 文件在自己的 renderer 當 local root），反過來不行。
- **共用的 frame 操作只有一個 engine 真的在用**：RFC 0153 把建子 frame、frame 走了的收尾、三種互換都搬到 `dom_api`，但 `dom_wasm` 不建 window，這些操作在 wasm 上大多提早返回。hook 怎麼切、哪些該必填，只有 V8 一個實作可以參考；RFC 0153 的「之後的可能」留了三項要等第二個實作才能判斷的（hook 的預設值、建 realm 的三個 hook 要不要合併、`create_window` 沒有共用）。
- **靜靜不做事的預設值**：`ScriptEngine` 的 frame 方法在 RFC 0153 已經拿掉預設值（它的「已決定的事項」第 30 條），理由是 `dom_wasm` 靠預設值漏接了 17 個方法沒人發現。`ScriptHost` 的 hook 是同一個問題，還沒處理。

目標：

- wasm 文件的 `<iframe>` 有 frame、有初始的 `about:blank`，它的導覽送得出去。
- iframe 指的文件在別的 process 時畫得出來、收得到輸入（和 JS 文件嵌跨網站的 iframe 一樣的路）。
- iframe 指的文件是同網站的 wasm 文件時，在同一個 renderer 載入、執行、畫出來、收得到輸入。
- frame 相關的 hook 沒有「漏接就靜靜不做事」的路。

**不在範圍內**：

- guest 碰別的 frame（`contentDocument`、`contentWindow`、`parent`、`top`、`frameElement`）：WIT 不加（「已決定的事項」第 3 條）。
- wasm 文件開新 window（連結的 `target=_blank`、`FrameEngine::OPENS_WINDOWS`）。
- 別的 process 送給 wasm 文件的 `postMessage`（guest 沒有 `message` 事件）。
- 每個 frame 一個 engine（同一個 renderer 裡 JS 和 wasm 的 frame）：RFC 0153 已經寫明不做。
- wasm 文件的 DevTools（沒有 inspector）。

要解決的 `docs/limitations.md` 裡的限制：「wasm 文件現在的限制」的「wasm 文件的 iframe 沒有子文件」那一條的前半（它指的文件不載入）。那一條後半（同源的 JS 文件和 wasm 文件拿不到彼此的 `contentDocument`、訊息被丟掉、開不了新 window）留著。

## 設計概要

做完之後，對寫網頁的人：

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

五個 iframe 都畫得出來、點得到。`widget.html` 的 script 拿到的是它自己的 document（`start(document)`），碰不到 parent 的；parent 的 script 也碰不到它的。

對之後改這部分程式的人：加一個 frame 操作要 engine 做的事時，在 `ScriptHost` 加一個沒有預設值的 hook，兩個 engine 都得寫（不做事的寫一個空的 body 和一句為什麼）。

## 詳細設計

現況的調查（哪些已經共用、wasm 的 engine 哪裡只認 local root、Browser 怎麼選 process）在 `details.md` 的「現況」。這裡是打算怎麼改；每一段的細節在那一段開始前定。

### hook 的規則

`ScriptHost` 上和 frame 有關的 hook 現在 14 個，都有預設值：`terminate_workers`、`realms_gone`、`local_root_gone`、`unload_frame_document`、`child_view_removed`、`window_leaving`、`make_remote_window_proxy`、`script_stack`、`script_on_stack`、`new_root_realms`、`create_window_realm`、`set_realm_origin`、`realm_made`、`child_view_created`。

全部拿掉預設值，和 `ScriptEngine` 的 frame 方法同一個規則（「已決定的事項」第 4 條）。實作 `ScriptHost` 的有四個（`dom_js` 的 `Host`、`dom_wasm` 的 `Host`、`dom_api` 的 `FrontHost`、`dom_api` 測試的 `TestHost`），`ScriptFront` 上對應的那幾個照樣處理。其中（「已決定的事項」第 6、7 條）：

- `child_view_created`、`child_view_removed` 不當 hook，內容寫進共用的操作，經過 host 的 `read` 照 local root 的編號借 layout。剩 12 個。
- frame 建和走的時候問的 7 個在 `FrameHost: ScriptHost`，只有 engine 自己的 host 實作；開 window 用的 5 個留在 `ScriptHost`，`FrontHost` 照轉給 front。
- `create_window_realm` 原本回 `Option`（`None` 是「這個 engine 不建」）；第 2 段兩個 engine 都建之後拿掉了（「已決定的事項」第 8 條）。
- 第 3 段在 `FrameHost` 加了第 8 個：`realm_left`（frame 要換文件了，舊文件在 engine 這邊的東西離開；「已決定的事項」第 10 條）。`create_window_realm` 的 `proxy_of` 從「遠端的 window」放寬成 `WindowRoot`（這個 browsing context 之前的 window，本地的或遠端的），`RealmOrigin` 多一個 `Tuple`（URL 的 origin）。

### wasm 的子 frame 和初始文件

- `dom_wasm` 的 `Host` 和 `WasmFront` 回答 `create_window_realm`：一份新的 HTML 文件和它的 window，engine 自己的資料是空的（wasm 的 window 沒有 realm；Store 是每個 script 一個，不是每個 frame 一個）。
- 共用的 `create_child` 之後就走到底：建 `dom` 的 frame、記進 `Frames`、告訴 Browser、`child_view_created`。iframe 的導覽交給 local root 的 frame client（`FrameClient::navigate_child`），由它送給 Browser。
- Browser 這一側，有網址的子文件不用改（`details.md` 的「Browser 怎麼選 process」）：它照文件的 site 和 engine 選 renderer，wasm 的 renderer 不收 JS 的文件，JS 的和別的網站的文件自然去別的 process，回來叫 wasm 的 renderer 把那個 frame 換成遠端的（`swap_local_to_remote`，RFC 0153 已經接上，現在第一次真的走到）。
- **`srcdoc`、`about:blank` 和其他沒有 site 的文件**（「已決定的事項」第 2 條）：`browser` 的 `prepare_subframe_commit` 對這幾種文件用它們留下來的那個 renderer 的 engine（`inherited_script_engine`），不用 `ScriptEngineKind::of_document` 判斷的。renderer 那一側，wasm 的 renderer 裡的子文件帶 `with_wasm_scripts` 是第 3 段的事。
- **local root 換文件時，原本文件底下的 frame 跟著走**：wasm 的 `create_window` 原本不用管（沒有子 frame）；現在照 `dom_js` 的做法，讀出原本的子 frame、`dom` 換文件時拿到被拿掉的 frame、交給共用的 `frames_gone`。
- `swap_remote_to_local`（文件回到 parent 的 process）：RFC 0153 記了一個順序的問題（先拆 proxy 才向 engine 要 window，engine 不建時 proxy 已經沒了）。兩個 engine 都建之後這個問題不存在。

### 同一個 process 裡的 wasm 子文件

- **換文件是共用的操作 `dom_api::install_new_document`**（「已決定的事項」第 10 條），local root 的和子 frame 的同一份：舊文件底下的 frame 走掉（子 frame 的先走，`discard_descendants`；local root 的在 frame 改指新文件之後照「iframe 拿掉」走，`frames_gone`）、問 engine `realm_left`、新的 realm 接舊文件（或被取代的 proxy）的 window proxy、origin 照 URL（`about:` 的照 parent）、`dom` 的 frame 改指新文件並從 loading 開始、告訴 Browser 文件建了（子 frame）、告訴 inspector、舊文件的 worker 停掉、記錄換成新的、local root 在樹裡就位。`WasmEngine::create_window` 是對它的一個呼叫；`dom_js` 的 `create_window_reusing` 先看能不能沿用初始 `about:blank` 的 window，不能才呼叫它。
- **Store 記它是哪個 frame 的文件的 script**（`Script::frame`，原本記 local root）：frame 換文件（`realm_left`）、frame 走了（`realms_gone`）時丟掉它的；local root 銷毀或換成遠端時丟它底下每個 frame 的。
- **iframe 的步驟在 guest 的那一輪結束之後才跑**：建子 frame、拿掉子 frame 的步驟在 `dom_api::update_elements` 裡，wasm 的 engine 只在 parser 和 microtask checkpoint 跑它（engine 自己的 `Host` 底下、DOM 不在 guest 手上的時候）；guest 的成員呼叫回來時不跑（`ScriptFront::update_elements` 在 wasm 是空的）。guest 的每一輪（`turn`）在借出結束之後跑一次 microtask checkpoint，所以 engine 的那次呼叫回來時 frame 已經建了、走了。frame 走了要丟 Store 時沒有 Store 正被借著，子文件的 `unload` 也由頁面的分派呼叫。JS 文件是成員回來時就跑；guest 看不到 frame（「已決定的事項」第 3 條），這個先後看不出來。第 3 段的測試確認了（guest 插入的 iframe、同一輪又拿掉的、listener 在分派裡拿掉有等待中 script 的 iframe）。
- **wasm 的 engine 裡收一個 frame 的方法**：`details.md` 的「現況」數的 21 處大多用 `Frames::document(frame)`，本來就認任何有記錄的 frame；真的只認 local root 的是 `create_window` 開頭的檢查、`tell_lifecycle`（寫死「是最上層」）、Store 的歸屬，和三個只看 local root 那一份文件的（`run_dom_task`、`local_root_run_focus_fixup`、`local_root_animations_want_frames`）。前兩個由共用的操作和 `Frames::tell_lifecycle`（從 `dom_js` 搬到 `dom_api`，兩個 engine 都用）取代，後三個改成走 local root 底下每個 frame 的文件。
- **renderer**：`commit_child` 的文件載入原本沒有帶「wasm 的 script 要執行」（`with_wasm_scripts`，只有最上層的 commit 有）；wasm 的 renderer 裡補上（那個 renderer 裡的文件都是 wasm 的文件，「已決定的事項」第 2 條）。其他（子 frame 的 view、畫、hit test、輸入）是 engine 無關的路，JS 文件已經在用；wasm 上沒走過，靠測試確認。
- **初始 `about:blank` 的 window 不沿用**：HTML 規定同源的導覽沿用初始文件的 window，`dom_js` 有做。wasm 的 guest 拿不到子 frame 的 window，看不出差別，所以 wasm 一律建新的。

### 已知的行為差異（做完之後還在的）

- guest 插入或拿掉 iframe 之後，子 frame 到那一輪結束才建、才走（上面「iframe 的步驟」）；JS 文件是呼叫回來時。
- wasm 文件的 `srcdoc`、`data:` 的 iframe 是 wasm 的文件：它裡面的 JS 不跑，`<script type="application/wasm">` 會跑；JS 文件的 `srcdoc`、`data:` 的 iframe 寫了 `<meta name="script" content="wasm">` 也還是 JS 的文件（「已決定的事項」第 2 條）。

### 測試

- `dom_api` 的 `frame_ops`：hook 沒有預設值之後，測試的 engine 明寫每一個；現有的測試守「hook 被叫的先後」。
- `dom_api` 的 `frame_ops`：`install_new_document` 問 engine 的先後（子 frame 的、local root 的）、`about:` 和 `javascript:` 的 origin、走掉的 frame。
- `dom_wasm` 的 `frames`（frame client 和 layout 記下被告知的事）：iframe 有 frame 和初始文件；子 frame 換成遠端、換回來；local root 換文件時子 frame 跟著走；focus 進出別的 process 的子 frame。子文件載入、跑 script（測試的 guest `page.c` 照文件的 `data-case` 做事，子文件用現有的 case）；frame 換文件、走了、local root 換文件或銷毀時丟掉它的 Store、別的 frame 的不動。
- `browser`、`shell`：wasm 文件嵌同網站的 wasm 文件、同網站的 JS 文件、別的網站的文件，各看它載入了、在對的 process。
- 情境：wasm 文件裡的 wasm iframe 點得到、打得了字（視窗裡看得到的行為）。
- mutation test 照每一段的新行為列清單。
- guest 自己插入、拿掉 iframe：`page.c` 加 case、重編（「已決定的事項」第 5 條）。

### 分階段

1. **hook 的規則**：拿掉預設值，兩個 engine 明寫。行為不變。
2. **wasm 的子 frame 和初始文件**：`create_window_realm`；空的 iframe 畫得出來；別的 process 的子文件走遠端 frame；Browser 對沒有 site 的子文件和 `about:blank` 的 engine 的規則（「已決定的事項」第 2 條）。
3. **同一個 process 裡的 wasm 子文件**：`create_window`、Store 照 frame、engine 的方法認子 frame、renderer 的 `commit_child`。先把換文件的骨架搬成共用的操作（「已決定的事項」第 10 條），V8 行為不變，再接 wasm。
4. **收尾**：`docs/limitations.md`、`docs/test-gaps.md`、情境、整份審核。

每一段開始前只列那一段要決定的事。

## 缺點

- **wasm 文件嵌一份同網站的 JS 文件要多一個 renderer process**：engine 和 site 一起鎖。Chromium 沒有這一維，同網站的 iframe 一定在同一個 process。這是 RFC 0136 定的，這份不改，但這份做完之後第一次有人真的會踩到。
- **hook 全部必填之後，每加一個 hook 要改四個地方**（兩個 engine、`FrontHost`、測試的 host），不做事的也要寫。
- **wasm 的子文件沒有人用過**：輸入、focus 進出、捲動往 parent 傳這幾條 engine 無關的路在 wasm 的 engine 上第一次走，預期會撞到 `dom_wasm` 裡假設「只有 local root」的地方（21 處是數得到的，數不到的要靠測試）。

## 理由和其他做法

- **不做**：wasm 文件維持只當葉節點。代價是共用的 frame 操作一直只有一個 engine 驗證，hook 的切法是猜的。
- **hook 的規則和子 frame 分成兩份 RFC**：不選。哪些 hook 該必填，要第二個 engine 真的實作才知道；分開做的話先定的介面馬上要為 wasm 再動一次。
- **只做遠端的子文件，不做同 process 的 wasm 子文件**：可以當第一個可以停的點（分階段的第 2 段做完就是這個狀態），但 wasm 嵌 wasm 是最自然的用法，而且不做的話同網站的 wasm 子文件會卡在「Browser 選了同一個 renderer、renderer 載入不了」。
- **每個 frame 一個 Store**（一個 frame 的所有 script 共用）：不選。現在是每個 script 一個 Store，改這個是另一題（script 之間的隔離），和子 frame 無關。

## 先例

- **Chromium**：`<iframe>` 插入時同步建 `LocalFrame` 和初始的空文件（`HTMLFrameOwnerElement::LoadOrRedirectSubframe`、`LocalFrameClient::CreateFrame`），導覽之後 Browser 決定 `SiteInstance`，要換 process 時原本的 frame 換成 `RemoteFrame`。machopo 的 `create_child`、`swap_local_to_remote` 照這個，wasm 這份只是讓第二個 engine 走同一條路。
- **Chromium 的 `LocalFrameClient`** 是純虛擬的介面，測試用 `EmptyLocalFrameClient` 明寫每個空的實作。hook 的規則照這個：介面沒有預設值，要空的就明寫。
- **`about:srcdoc`**：Chromium 一律留在 parent 的 `SiteInstance`。machopo 照做：`srcdoc` 跟 parent 的 engine（「已決定的事項」第 2 條）。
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
3. **guest 的介面（WIT）這份不加跨 frame 的成員**：guest 拿不到別的 frame 的文件和 window。不選只加 `contentDocument`（同源檢查在 `dom_api`、是現成的，但要新的 guest case 才測得到，這台開發機編不了 guest；留到「之後的可能」）。不選全加（`contentWindow`、`parent`、`top`、`frameElement`）：拿到別的源的 window 之後哪些成員能碰，JS 那邊靠 V8 擋，wasm 要在 host 函式裡自己做，還要讓 guest 拿得到別的 process 的 window，是另一份設計。同一個 renderer 裡可以有同網站、不同源的 frame，所以這不是可以先加再補檢查的事。
4. **frame 的 hook 全部必填**：`ScriptHost` 上的 14 個和 `ScriptFront` 上對應的 5 個（`script_stack`、`new_root_realms`、`create_window_realm`、`set_realm_origin`、`realm_made`）拿掉預設值，不做事的 engine 明寫空的 body 和一句為什麼。和 `ScriptEngine` 的 frame 方法同一個規則（RFC 0153 的「已決定的事項」第 30 條），也是 Chromium 的 `LocalFrameClient`（純虛擬，測試用 `EmptyLocalFrameClient`）的做法。不選只改「每個 engine 都該回答」的那幾個：哪些是 V8 專屬正是之前猜錯的那種判斷（`realms_gone` 在 wasm 沒有子 frame 時看起來是 V8 專屬的）。不選維持：wasm 補 hook 時漏一個沒有任何訊號。`FrontHost` 沒有轉給 front 的那幾個和兩個 `child_view` 的 hook 在第 6、7 條。
5. **在開發機裝 wasi-sdk、需要時加 guest 的 case 重編**（guest 自己插入 iframe 那條路要新的 case）。2026-12-04 在這台 Linux（x86_64）裝了 wasi-sdk 34.0，沒改原始碼重編三個 guest，和 repo 裡 macOS 編的逐 byte 相同，所以 repo 的 `.wasm` 只在原始碼改了時才變。不選只用現有的 case（那條路只靠審查）。不選由人在 macOS 上編（卡在人的時間）。
6. **frame 建和走的時候問 engine 的 7 個 hook 在另一個 trait `FrameHost: ScriptHost`**（第 1 段；先試、編得過才用，2026-12-04 試了、成立）：`terminate_workers`、`realms_gone`、`local_root_gone`、`unload_frame_document`、`window_leaving`、`make_remote_window_proxy`、`script_on_stack`。engine 自己的 host 實作，成員函式的 `FrontHost` 不實作；frame 的操作（`open_window`、`navigate_child` 以外）和 `update_elements` 要求它，所以「成員函式的 host 走不到這些步驟」由編譯器保證。開 window 用的 5 個和 `with_frames` 留在 `ScriptHost`，`FrontHost` 照轉。限制只擴散到 `frame_ops.rs` 的 11 個函式和 `frame.rs` 的 `update_elements` 那一串 4 個，沒有碰到 `FrontHost` 走的路。和 RFC 0153 的「已決定的事項」第 23 條的關係：那一條試過 `FrameHost` 又撤掉，當時要搬的是拿表的存取和所有 frame 的 hook（導覽、focus），它們從 `focus.rs`、`input.rs` 走得到，每個 host 都得實作；那些 hook 後來刪了，剩下的這幾個只在 `frame_ops.rs` 裡被呼叫。不選全部經過 front 轉：四個 front 各多寫 7 個，wasm 的那份永遠不會跑。不選 `FrontHost` 明寫空的 body：正確性靠註解，之後有成員函式自己拆 frame 時沒有訊號（原本的退路，沒用上）。
7. **`child_view_created`、`child_view_removed` 不當 hook，是 `dom_api` 共用的程式**（第 1 段）：兩個 engine 的實作會一樣，而共用的操作本來就經過 host 的 `read`、`mutate` 拿得到 layout（`ApiCx` 帶著 engine 的 `Layouts`，捲動、hit test 都這樣用），engine 不用加東西。呼叫的位置不變。layout 照 local root 的編號借（`ApiCx::lend_root_layout`，`Layouts` 照編號、只有一個 layout 的 host 就是那一個），和原本的 hook 找的是同一個：確認時說的「改成找顯示那份文件的 layout、要用測試確認找不找得到」是當時想的做法，實作時發現照編號借一樣寫得出來，那個風險就沒有了。Chromium 的 `LocalFrameView` 也是 core 自己建和拆的。不選留著當 hook：wasm 要照 V8 抄一份。RFC 0153 的第 27 條把它列成 hook 是為了搬的時候先後不變，沒有討論它該不該是 hook。
8. **`create_window_realm` 一定回一個 window**（第 2 段；「hook 的規則」留的那一項）：回傳型別拿掉 `Option`。`swap_remote_to_local` 原本「先拆 proxy、才問 engine，engine 不建時 proxy 已經沒了」的順序問題從型別上消失，`open_window` 的 `expect` 也不用了。wasm 的 front 也照實建（它不會被問到：wasm 文件不開 window）；兩個測試用的 front（不開 window 的）寫 `unreachable!`。
9. **「照樹的順序走一個 local root 的 frame」是 `dom_api` 的 `Frames` 的方法**（第 2 段）：`walk_documents_in`、`in_tree_order`（rendering update 進行中用它開始時走到的那份）。原本在 `dom_js` 的 engine 裡，wasm 要一樣的東西；搬過去兩個 engine 都用。
10. **換文件的骨架抽成 `dom_api` 共用的操作，先試**（2026-12-04 確認；第 3 段開始前）：`dom_js` 的 `create_window_reusing` 裡不沿用初始 window 的那一半（舊文件的子 frame 走、舊 realm 走、新 realm、frame 改指新文件、告訴 Browser、記錄、local root 就位）搬成一個共用的操作，兩個 engine 都用。V8 先接上，`dom_js` 和 `shell` 的測試原樣通過才算成立。成立的條件：新的 hook 不超過 2 個，而且沒有「只有 V8 有意義、wasm 只能寫空 body」的一串 hook；不成立就退回「wasm 自己寫子 frame 的 `create_window`，只把兩邊相同的那段 DOM 操作抽成小函式」。
   - **試了、成立**（2026-12-04）：共用的操作是 `dom_api::install_new_document`。新的 hook 一個，`FrameHost::realm_left`，兩個 engine 都有內容（V8：window 的具名屬性不再找得到它、security token 重設、拆下 global proxy、告訴 inspector；wasm：丟掉那份文件的 script 的 Store）。另外放寬兩個既有的型別：`create_window_realm` 的 `proxy_of` 收 `WindowRoot`（V8 的 DOM window 的 wrapper 就是 global proxy，所以「接誰的 proxy」用 window 表示；拆下之後 `context.global()` 拿不到，要從 window 的 wrapper 拿），`RealmOrigin` 加 `Tuple`。`dom_js` 的 `create_window_reusing` 後半約 250 行變成一個呼叫，`set_security_token` 和 `V8Engine` 的 `settings` 欄位不再需要；`dom_api`、`dom_js`、`renderer`、`browser`、`shell` 的測試沒改就通過。順帶搬的：`tell_lifecycle` 到 `Frames`（wasm 原本寫死「是最上層」）。
   - 為什麼：不抽的話換文件的先後有兩份，之後加一個步驟時漏掉一邊沒有訊號，和第 4 條要修的是同一種問題。建 realm、設 origin、告訴 inspector 的三個 hook（`create_window_realm`、`set_realm_origin`、`realm_made`）已經在，`create_child`、`swap_remote_to_local`、`open_window` 照同一個形狀用著；換文件是第四個同形狀的地方。Chromium 的 `FrameLoader::CommitDocumentLoader` 也在 core，V8 的部分經過 `WindowProxyManager`。
   - 已知的代價：hook 是照 V8 的形狀切的（wasm 那邊大多是空的 body），只有一個真的實作時可能切錯；沿用初始 `about:blank` 的 window 那條路留在 `dom_js`，所以 V8 的導覽是兩條路在兩個 crate；動的是 JS 每次載入文件都走的路，V8 那幾步有先後依賴（先拆舊的 global proxy 才建新 realm、security token 在 script 跑之前、inspector 的通知順序），靠現有的測試和對搬過去的程式跑的 mutation 守；V8 那邊從一個從頭寫到尾的函式變成共用的函式回頭呼叫幾次。
   - 不選不抽（上面的退路）：理由在「為什麼」。不選完全不抽（連相同的那段 DOM 操作也各寫一份）：省不了多少，重複更多。

## 待決定

都定了（「已決定的事項」）。

## 之後的可能

- guest 碰子 frame 的 API：先 `contentDocument`（檢查是現成的，等能編 guest 的時候）；`contentWindow`、`parent`、`top` 連同 host 函式的同源檢查另一份。
- wasm 文件開新 window。
- guest 的 `message` 事件，別的 process 的 `postMessage` 送得進來。
