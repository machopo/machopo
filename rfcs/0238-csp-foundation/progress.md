# RFC 0238 的進度：CSP 的底座

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. parser 和比對搬到 `site`、補完整；`frame-ancestors` 改用它 | 完成 | 2026-12-18 |
| 2. policy 帶著走（policy 容器、commit 和 worker、繼承、renderer 存起來） | 完成 | 2026-12-19 |
| 3. `<meta>`、Report-Only、`img-src`、違規的三個出口；收 WPT | 還沒開始 | |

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
