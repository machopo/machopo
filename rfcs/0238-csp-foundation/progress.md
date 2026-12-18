# RFC 0238 的進度：CSP 的底座

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. parser 和比對搬到 `site`、補完整；`frame-ancestors` 改用它 | 完成 | 2026-12-18 |
| 2. policy 帶著走（policy 容器、commit 和 worker、繼承、renderer 存起來） | 完成 | 2026-12-19 |
| 3. `<meta>`、Report-Only、`img-src`、違規的三個出口；收 WPT | 完成 | 2026-12-19 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 段：parser 和比對（2026-12-18，Linux x86_64，Fedora 45）

- **做了什麼**：`net` 私有的 `csp` 模組刪掉，parser、型別和比對在 `crates/site/src/csp.rs`（照 Chromium 的 network service 的 `content_security_policy.cc`、`csp_source.cc`、`csp_source_list.cc`、`csp_context.cc`）；`net` 的 `frame_ancestors.rs` 改用它。renderer 還沒有用到，頁面看得到的行為只有下面「`frame-ancestors` 變了的」那幾條。
- **新的測試**：`site` 的 `csp::tests` 27 個：policy 和 directive 的切分、不認得的和重複的、值裡不是可印 ASCII 的、report-only 和 `<meta>` 不收的、fallback 的鏈、誰管一個 directive、`'none'`、`'self'`、`*`、關鍵字、nonce、hash、每一條解析的訊息、寫回文字；Chromium 的 `csp_source_unittest.cc` 的 `AllowScheme`、`AllowHost`、`AllowPort`、`UpgradeRequests`、`BasicMatching`、`AllowPath`、`RedirectMatching`、`CustomScheme` 照搬。原本 `net::csp` 的測試搬過來。`frame_ancestors.rs` 的 9 個測試不改就過，另外加了「帶 path 的來源不合任何祖先」。
- **`frame-ancestors` 變了的**（都是邊緣，WPT 的兩個目錄結果不變）：
  - 一個回應有 enforce 和 report-only 兩種 header 時，訊息的順序是先 enforce 的（原本照 header 出現的順序）。
  - `'self'` 是回應的 URL 的 scheme、host、port（原本是 `url.origin()`）；導覽的回應是 `http`／`https` 的，兩者一樣。
  - `*` 也收 `ws`／`wss` 和 policy 自己的 scheme（原本只收 `http`／`https`）；祖先的 origin 不會是 `ws`／`wss`，自己的 scheme 是 `http`／`https`，所以結果一樣。
  - 來源的 path 裡不是 UTF-8 的 percent escape，一個 byte 解成一個字元（原本換成 U+FFFD）；只影響訊息裡寫出來的來源。
- **和盤點不一樣的**：RFC 0237 的盤點把 IPv6 的 host 列成缺的，規範的文法和 Chromium 的 `ParseHost` 都沒有，更正了；RFC 的草稿說「第 1 段照 Blink 的 `csp_source.cc` 逐條對」，讀了之後 Chromium 的兩份比對在邊緣不一樣，選 network service 那一份（RFC 的「parser 和比對」）。
- **mutation test**（`mutants-1.toml`，74 條）：71 條第一次就抓到。沒抓到的 3 條補了測試之後抓到：
  - 只有 `'self'` 的清單寫回文字變成 `'none'`：寫回文字的測試沒有只有 `'self'` 的。
  - `wss` 沒有預設的 port：沒有帶 host 的 `wss` 的來源不寫 port 的案例（Chromium 的 `csp_source_unittest.cc` 裡允許的 `wss` 來源都只有 scheme）。
  - 祖先當成轉過址的去比（不看 path）：沒有帶 path 的來源的案例。
  - 沒有等價的，也沒有編不過的。跑完檔案都還原了（`target/mutate/originals/` 是空的）。
- **做的時候改掉的**：`port_matching` 原本照 Chromium 寫「兩邊有一邊沒寫 port 而且 scheme 有預設的 port」才比預設的 port；兩邊都寫了時走到這裡一定不相等，那個條件是多的，拿掉了（`port_matching` 的表的測試不變）。
- **跑過的**：
  - `cargo test -p site`：56 加 17 個過；`cargo test -p net`：232 加 245 個過；`cargo test -p browser --test it navigation::`：185 個過；`cargo test -p shell --test it frame_ancestors`：1 個過。
  - `python3 scripts/test.py wpt x-frame-options/ content-security-policy/frame-ancestors/`：40 個測試，沒有非預期的結果。
  - `sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs` 都過。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 過；`cargo test --workspace --no-fail-fast`：71 個 binary，8300 個過、0 個失敗、2 個 ignored。
- **不穩定的測試**（和這一段無關）：第一次跑 `cargo test --workspace` 時 `shell` 的 `clear_site_data::clear_site_data_wildcard_clears_all_storage_and_live_renderer_caches_multi_process` 失敗一次（第二次打開同一個 profile 的資料夾時 `profile opens: InUse`，占用的是測試自己的 process）；不中斷地重跑整個 workspace 時過。是 `docs/test-gaps.md` 已經記著的那一項（重開 profile 的資料夾時鎖還沒放掉），這一段沒有動 profile 和 storage；在那一項補了這次的日期。

### 第 2 段：policy 帶著走（2026-12-18 到 12-19，Linux x86_64，Fedora 45）

- **做了什麼**：
  - `site::csp`：兩個上限（`MAX_POLICY_TEXT_BYTES`、`MAX_POLICIES`）和 `fit`（enforce 的超過是錯誤，report-only 的超過丟掉並留一則訊息）、`deny_all`、`of_headers`、`Policy::without_errors`、`SelfSource::new`（從 scheme、host、port 重建，超過 64／255 bytes 的當成沒有）。
  - `net` 的 `PolicyContainer` 多一個 `content_security_policies: Arc<[Policy]>`，不再是 `Copy`；`frame_ancestors::check` 改吃呼叫的人解析好的 policy。
  - Browser：`WebContents::commit_response` 解析一次、套上限，給 `frame-ancestors` 的檢查和文件的 policy 容器用；超過上限的回應 commit 錯誤頁（`ERR_BLOCKED_BY_RESPONSE`）。繼承不用另外寫：整個容器本來就照 local scheme 的規則走。worker 的 policy 在腳本的回應的 head 到的時候算（`resolve_worker_content_security_policies`），dedicated worker 的記在它的 loader 上，shared worker 的進它的容器和啟動訊息。
  - `protocol::content_security_policy`：線上的型別，`CommitNavigation` 和 `SharedWorkerInit` 各多一個欄位。
  - renderer：文件的資料多一個清單（`dom` 的 `document_content_security_policies`），commit 時設；子 frame、換成本地的 frame、`window.open` 的初始 `about:blank` 和 `javascript:` URL 的文件拿做出它的文件的同一份。worker 的 global 也有一份，`WorkerStart` 帶 owner 的過去。
  - 頁面看得到的行為只多兩件：超過上限的回應變成錯誤頁，和 report-only 超過上限時 console 的一則訊息。
- **和 RFC 原本寫的不一樣的**（都改進正文的「policy 帶著走」）：
  - dedicated worker 的 policy 不是訊息帶的，是 renderer 照腳本的回應自己算（它沒有啟動訊息，`Referrer-Policy` 現在就是這樣做）。副作用是 `blob:` URL 的腳本兩邊不一樣（Browser 用做出 URL 的文件的，renderer 用 owner 的），記在 `docs/limitations.md`。
  - 線上的型別多一個 `and_deny_all` 的旗標，轉換不回 `Result`。
  - Browser 留著的 policy 不帶解析時的訊息。
- **新的測試**：
  - `site` 的 `csp::tests` 5 個：太長的 policy、份數超過的、去掉訊息之後其他都一樣、`deny_all` 什麼都不准、`SelfSource::new` 的上限。
  - `protocol` 的 `content_security_policy::tests` 5 個：來回之後是同一份 policy（原文、disposition、delivery、`'self'`）、沒有 policy、太長的和太多的 enforce policy 變成「全部不准」而 report-only 的丟掉、最壞情況編碼出來的長度等於 `MAX_WIRE_LEN`。
  - `browser` 的整合測試 `content_security_policy` 3 個（真的 renderer）：文件有回應的 policy（先 enforce、再 report-only，`'self'` 是回應的）而 `about:srcdoc`、初始 `about:blank`、`data:`、`blob:`、導覽去的 `about:blank`、`javascript:` 的子 frame 都拿到最上層的那一份，下一份沒有 header 的文件沒有；剛好在上限的 commit、超過的被拒絕並 commit 沒有 policy 的錯誤頁、report-only 超過的丟掉其餘留著；history 回到 `data:` 的文件拿回那一筆記著的。
  - `browser` 的單元測試 3 個：commit 的訊息帶著文件的 policy（`about:blank` 的，是發起者的，`'self'` 還是發起者的）；worker 的三種腳本（`blob:` 用做出 URL 的、沒有就用 owner 的，`data:`／`about:` 用 owner 的，其他用回應的）、超過上限時 `check_head` 回 `BlockedByResponse` 而且什麼都不記；shared worker 的啟動訊息帶的 policy（回應的、`blob:` 的）和超過上限時 client 收到 `SharedWorkerError`。原有的 worker 測試改成 owner 帶著一份 policy。
  - `renderer` 的單元測試 2 個：commit 之後文件有訊息帶的 policy（再解析一次，`'self'` 是訊息帶的、不是文件的 URL 的，訊息這時才有）、下一個 commit 換掉；dedicated worker 的 policy（local scheme 用 owner 的、network 用回應的、`file:` 沒有、超過上限時是「全部不准」）。
  - `dom_api` 2 個、`dom_js` 1 個加一段：子 frame 和換成本地的 frame 的初始 `about:blank`、`window.open` 的視窗、`new Worker` 的 `WorkerStart`（文件裡和 worker 裡各一個）拿到的是同一份清單（`Arc::ptr_eq`）。
  - `shell` 的 `devtools_log` 1 個（端到端）：report-only 超過上限時 `Log.entryAdded` 和 stderr 有那則訊息而文件照常；enforce 超過時 `Page.frameNavigated` 是 `chrome-error://chromewebdata/`。
- **mutation test**（`mutants-2.toml`，66 條）：65 條第一次就抓到。沒抓到的 1 條補了測試之後抓到：
  - 線上的旗標用 `=` 不用 `|=`（帶不過去的 enforce policy 後面還有帶得過去的時，旗標被蓋掉）：原本的案例裡帶不過去的那一份都排在最後。
  - 沒有等價的，也沒有編不過的。跑完檔案都還原了（`target/mutate/originals/` 是空的）。
  - **沒有 mutation 的一處**：renderer 的 `javascript:` URL 的文件留著被取代的那份的 policy（`documents.rs`）。renderer 的單元測試用的假引擎跑不了 script，這一段也還沒有人查 policy，端到端看不出來；Browser 那一側的同一件事有測（上面的整合測試）。第 3 段有 `img-src` 之後用 WPT 的 `content-security-policy/inheritance/` 和一個端到端的測試補上。
- **找到的問題**：
  - `window.open` 的初始 `about:blank` 的繼承寫在 `dom_api::frame::open_new_window`，不是 `frame_ops::open_window`；測試一開始寫在後者上而失敗，改成經過 `window.open()` 的 `dom_js` 測試。實作沒有錯。
  - `WorkerStart` 多一個欄位之後超過 clippy 的 `large_enum_variant` 的門檻，`dom_js` 的測試裡裝它的 enum 改成 `Box`。
- **跑過的**：
  - 改到的 crate 的測試（`site`、`protocol`、`protocol_macros`、`net`、`dom`、`dom_api`、`dom_js`、`browser`、`renderer`、`shell`）：21 個 binary，4748 個過、1 個失敗（下面不穩定的那一個）。
  - `python3 scripts/test.py wpt x-frame-options/ content-security-policy/frame-ancestors/`：40 個測試、193 個 subtest，沒有非預期的結果。
  - `python3 scripts/protocol_overview.py`（`MESSAGES.md` 沒有變：只多欄位，沒有多訊息）；`sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs` 都過。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 過；`cargo test --workspace --no-fail-fast`：71 個 binary，8321 個過、1 個失敗（下面不穩定的另一個）、2 個 ignored。
- **不穩定的測試**（和這一段無關，都是 `docs/test-gaps.md` 已經記著的那一項：重開 profile 的資料夾時回 `InUse`，占用的是測試自己的 process；補了這次的日期）：
  - 跑改到的 crate 的測試時 `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths` 失敗一次（`open profile 2: InUse`），單獨跑過。
  - 跑 `cargo test --workspace` 時 `browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 失敗一次（`InUse`），單獨跑過。

### 第 3 段：`<meta>`、Report-Only、`img-src`、違規（2026-12-19，Linux x86_64，Fedora 45）

- **做了什麼**：
  - `site::csp`：請求的種類對 directive 的表（`RequestDestination`，這一段只有 `Image`）、一個請求對每份 policy 的違規（`violations_of_request`，帶 Chromium 的 console 訊息）、報告用的 URL（`strip_url_for_report`）、`<meta>` 加的 policy 和上限（`added_by_meta`）、文件的 `'self'`（`SelfSource::of_document`）。
  - `dom`（`csp.rs`）：`<meta http-equiv>` 接上（只在 `<head>` 裡；`report-only` 的和 `<head>` 外面的不收、留 Chrome 的那則訊息）；`<img>` 的請求、兩條同步的捷徑和 CSS 的背景在共用的圖片清單之前查；違規排一個 `securitypolicyviolation` 的 task（目標是文件）和一則 console 訊息。
  - `dom_api`：`SecurityPolicyViolationEvent` 和它的 init dictionary（`Window`、`Worker` 都 expose）；`HTMLMetaElement.httpEquiv`；`FrameClient::did_add_content_security_policies`。
  - `protocol`：`RendererHostMsg::DidAddContentSecurityPolicies`（一則最多 2 MiB）、`NetErrorCode::BlockedByCsp`。
  - renderer：`ReceivedRedirect` 時再查一次，不准的送 `CancelResource`、那個請求以 `BlockedByCsp` 失敗；被擋的背景記在 `FrameView`（一份文件、一個 URL 只說一次）；commit 時把 header 的 policy 的解析訊息寫到 console。
  - Browser：`<meta>` 的 policy 加進那個 frame 的 policy 容器和它的 loader 的參數（之後的 local scheme 文件和 worker 繼承得到）；只信原文，enforce、`<meta>`、`'self'` 自己算；別的 frame 的、一則裡不是一份 policy 的是 bad message。
- **做的時候定下來的**（都寫進正文的第 3 段；和已決定的第 6 到 8 條不衝突，是它們沒有說到的地方）：
  - 檢查放在「文件要一個 URL」的地方、共用的圖片清單之前，不是「renderer 送出請求」的地方：同一個 renderer 裡別的文件已經載入的圖片，這份文件的 policy 不准時也拿不到。
  - 轉址後的 URL 只對送出請求的那份文件查（限制）。
  - `<meta>` 的 `'self'`：文件的 URL 的，`about:`／`blob:`／`data:` 的文件用 origin 的；opaque 的什麼都不合（Chromium 和 WebKit 用 precursor／owner 的 origin，machopo 沒有這個概念；比它們嚴）。
  - URL 的違規的 `sourceFile`、`lineNumber`、`columnNumber` 是空的：wpt.fyi 上那四個測試 Chrome、Edge、Safari 也不過，只有 Firefox 過。
  - worker 的事件目標留到 P2（worker 這一段還沒有會被查的請求）。
- **新的測試**：
  - `site` 的 `csp::tests`：請求對 policy 的違規（enforce 和 report-only、fallback、轉址前後的 URL）、訊息的文字（Chromium 的每一段、太長的 URL）、報告用的 URL、`'self'`（origin 的 tuple、opaque 的什麼都不合）、`<meta>` 的 policy 在上限內加上去、超過時換成「全部不准」（只加一次）。
  - `dom` 的整合測試 `csp` 5 個：一份文件拿不到共用清單裡別的文件的圖片；背景的請求問它的文件的 policy；轉址照原本的 URL 報告；「會不會准」的預查不說話；違規排進去的 task 帶著事件的每個欄位。
  - `dom_js` 的整合測試 `csp` 8 個：`<meta>` 的 policy 擋下圖片（沒有請求、`error` 在違規之後）並通知 host；事件的每個欄位和目標（文件，bubble 到 window）；report-only 的只說不擋；`<meta>` 只在該算的地方算（`<body>` 裡的、`report-only` 的、shadow tree 裡的、`DOMParser` 的文件裡的不算；`<head>` 裡不管多深、名字不分大小寫、一個 `content` 裡兩份 policy 都算；改 `content` 或接上之後才給 `http-equiv` 時再加一次，給過的留著；沒有 `content` 和空的不算）；解析訊息到 console；超過上限換成全部不准；`'self'` 是文件的；建構子。
  - `protocol`：`<meta>` 的訊息型別 4 個（來回、一則裡兩份 policy 被拒絕、超過線上的上限時說「全部不准」、最壞情況的長度等於上限）；`BlockedByCsp` 的名字和 DevTools 的原因。
  - `renderer`：policy 不准的背景不抓、不畫、只說一次。
  - `browser` 的整合測試 `content_security_policy` 多 4 個（真的 renderer）：`<meta>` 的 policy 被執行（被擋的圖片沒有請求、不准的轉址不跟）、Browser 的容器是 header 加 `<meta>` 的、之後的 `srcdoc` 和 `blob:` 的 iframe 繼承全部；`javascript:` URL 的文件在 renderer 裡留著 policy（第 2 段沒有 mutation 的那一處）；Browser 在上限內加、超過換成全部不准；別的 frame 的和不是一份 policy 的是 bad message。
  - `shell` 的端到端 2 個：`Log.entryAdded` 的訊息和 Chrome 的一樣（解析的錯誤、enforce 的 error、report-only 的 info，被擋的沒有請求）；不准的轉址是 `Network.loadingFailed` 的 `net::ERR_BLOCKED_BY_CSP`、`blockedReason: "csp"`。
  - `dom_api`、`dom_wasm` 的 interface 清單各加 `SecurityPolicyViolationEvent`。
- **WPT**：`content-security-policy/` 的 `parsing/`、`meta/`、`inheritance/`、`generic/`、`securitypolicyviolation/`、`img-src/`、`blob/` 整個加進 `include.txt`：121 個測試、341 個 subtest，211 個 subtest 過（47 個測試整個過），其餘寫成預期失敗。失敗的原因（`include.txt` 的註解）：
  - 還沒做的 directive、inline、nonce、hash、`eval`、worker 的請求、送出去的報告、service worker、`filesystem:`、favicon、SVG `<use>` 和 CSS filter 的圖片、`upgrade-insecure-requests`：路線圖後面的幾份。
  - `javascript:` URL 當 `src` 不執行（既有的限制）：`inheritance/` 十來個 subtest。
  - `parsing/invalid-bytes.html` 的 6 個、`generic/only-valid-whitespaces-are-allowed.html` 的 2 個：header 的值有控制字元時 hyper 把整行丟掉。**這一條是比三個引擎鬆的**，記進 `docs/limitations.md` 和「之後的可能」。
  - `inheritance/iframe-srcdoc-history-inheritance.html`：`about:srcdoc` 回上一頁時拿 parent 現在的 policy（比規範嚴；限制）。
  - `meta/sandbox-iframe.html`：opaque 的 `'self'`（上面）。
  - `securitypolicyviolation-block-*image*` 四個：來源位置（上面）。
- **找到的問題**：
  - `HTMLMetaElement` 沒有 `httpEquiv`：script 寫 `meta.httpEquiv = …` 只是設了一個普通的 property，`<meta>` 不算。WPT 的 `img-src/img-src-self-unique-origin.html` 因此 timeout，`dom_js` 的測試第一次也是這樣失敗。補上了。
  - 一開始每張圖片都先解析 URL 再看文件有沒有 policy；改成沒有 policy 的文件什麼都不做。
  - renderer 兩個新的 `send` 一開始用 `#[expect(clippy::let_underscore_must_use)]` 丟掉結果，`sanity.py boundary` 的計數擋下來；改成明寫兩種結果都不用處理的理由。
  - `sanity.py tla`：`Bodies.tla` 記的 `body_collector.rs` 的雜湊是第 2 段之前的（第 2 段在它的測試的 fixture 裡加了一個欄位，那時沒有跑 `tla`）。模型描述的協定沒有變，更新了雜湊。
- **mutation test**（`mutants-3.toml`，106 條：`site` 26、`dom` 21、`dom_js` 看的 33、`protocol` 7、`renderer` 2、`browser` 13、`shell` 看的 4）：101 條第一次就抓到。沒抓到的 5 條，補了測試或換成看得到它的測試之後都抓到：
  - 沒有視窗的文件的 `<meta>` 也算（`dom` 的 `csp_pragma_connected`）：`dom_js` 的測試只看頁面自己的文件，`DOMParser` 的文件的清單沒有人看。補 `dom` 的整合測試 `a_meta_gives_no_policy_to_a_document_without_a_window`。
  - `<meta>` 的 `'self'` 不管 URL 一律用 origin 的，renderer（`dom` 的 `document_self_source`）和 Browser（`frame_tree.rs`）各一條：原本的案例裡 URL 和 origin 是同一個 tuple。兩者只在 sandboxed 的 network 文件不一樣（origin 是 opaque，URL 是 `https`）；補 Browser 的整合測試 `a_sandboxed_documents_self_and_a_document_past_the_limit_reach_the_browser`（sandboxed 的 iframe 自己的圖片有送出請求、Browser 記的 `'self'` 是它的 URL 的）。
  - renderer 送給 Browser 的「全部不准」的旗標永遠是 `false`（`documents.rs`）：原本只用手做的訊息測 Browser 那一側。**這一條有實際的後果**（Browser 的容器少一份「全部不准」，之後的 `srcdoc`、`blob:` 文件繼承不到）；同一個新測試的後半用真的 renderer 加超過上限的 `<meta>`，看 Browser 的容器。
  - 不是圖片的請求的轉址被擋（`render_thread.rs` 的 `csp_allows_redirect`）：這一條原本指定的測試只有圖片的轉址。`shell` 的 `devtools_network::redirects_and_failures_are_told`（`fetch` 的轉址）抓得到，改成用它。
  - 沒有等價的，也沒有編不過的。跑完檔案都還原了（`target/mutate/originals/` 是空的）。
- **`python3 scripts/test.py browser fuzz --side-by-side`**（Browser 多處理一則 renderer 的訊息）：`renderer_message` 162335 次、`compromised_renderer` 60240 次，各 5 分鐘，沒有失敗。它順手改了 `crates/browser/fuzz/Cargo.lock`（`main` 上別的工作加的圖片解碼的依賴還沒有同步進去），和這一段無關，還原了。
- **跑過的**：
  - `python3 scripts/test.py wpt` 跑那七個目錄，登記之後跑三次：121 個測試、341 個 subtest，第二、三次沒有非預期的結果（第一次的在下面）。`x-frame-options/` 和 `content-security-policy/frame-ancestors/` 這一段沒有動到它們走的路，沒有重跑。
  - `python3 scripts/protocol_overview.py`（`MESSAGES.md` 多一則訊息）；`sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla` 都過。
  - `cargo fmt --check` 過；`cargo clippy --workspace --all-targets -- -D warnings` 第一次擋下 `site` 的測試裡 4 處 `cloned_ref_to_slice_refs`，改掉之後過；`cargo test --workspace --no-fail-fast`：71 個 binary，8358 個過、0 個失敗、2 個 ignored。
- **不穩定的測試**：WPT 的 `inheritance/blob-url-inherits-from-initiator.sub.html`：三次裡一次是 OK（第二個 subtest FAIL），兩次是 TIMEOUT（那個 subtest TIMEOUT）。跨 origin 的 frame 把 popup 導覽到 `blob:` URL 之後，popup 有時趕在 harness 的 timeout 之前回報、有時沒有，原因沒有找到；兩個 subtest 都要 `eval` 的檢查才可能過，所以在 `.ini` 標成 known intermittent、附註解，P3 做 `eval` 時再看。`cargo test` 這一段沒有不穩定的。
