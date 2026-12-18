# RFC 0238 的進度：CSP 的底座

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-18
- 完成日期：2026-12-19
- 驗證平台：Linux（Fedora 45，x86_64，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. parser 和比對搬到 `site`、補完整；`frame-ancestors` 改用它 | ✅ | 2026-12-18 |
| 2. policy 帶著走（policy 容器、commit 和 worker、繼承、renderer 存起來） | ✅ | 2026-12-19 |
| 3. `<meta>`、Report-Only、`img-src`、違規的出口；收 WPT | ✅ | 2026-12-19 |

## 驗收

照 `README.md` 的「動機」的六個目標。mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 目標 1：parser 只有一份，兩邊都用；來源清單和 URL 的比對照規範

| 項目 | 怎麼驗證 |
| --- | --- |
| policy 和 directive 的切分、不認得的和重複的、值裡不是可印 ASCII 的、report-only 和 `<meta>` 不收的 directive、每一條解析的訊息、寫回文字 | `site` 的 `csp::tests` |
| 來源清單：`'none'`、`'self'`、`*`、scheme 和 host、關鍵字、nonce、hash | `site` 的 `csp::tests` |
| URL 合不合來源（scheme 的升級、host 的萬用、port、path、轉址之後不看 path） | `site` 的 `csp::tests`：Chromium 的 `csp_source_unittest.cc` 的 `AllowScheme`、`AllowHost`、`AllowPort`、`UpgradeRequests`、`BasicMatching`、`AllowPath`、`RedirectMatching`、`CustomScheme` 照搬 |
| fallback 的鏈、誰管一個 directive | `site` 的 `csp::tests` |
| `frame-ancestors` 用同一份 parser，行為不變 | `net` 的 `frame_ancestors.rs` 的 9 個測試不改；`shell` 的 `frame_ancestors`；WPT 的 `x-frame-options/`、`content-security-policy/frame-ancestors/`（40 個測試，結果不變） |
| renderer 和 Browser 對同一份原文得到同一份 policy | `protocol` 的 `content_security_policy::tests`（來回之後是同一份）；`browser` 的整合測試 `content_security_policy`（真的 renderer，兩邊的清單對得上） |

### 目標 2：文件和 worker 的 policy 在 Browser 的 policy 容器裡，renderer 有同一份

| 項目 | 怎麼驗證 |
| --- | --- |
| 文件有回應的 policy：先 enforce、再 report-only，`'self'` 是回應的 | `browser` 的 `content_security_policy::a_document_has_its_responses_policies_and_local_schemes_inherit_them` |
| commit 的訊息帶著文件的 policy，renderer 再解析一次、下一個 commit 換掉 | `browser` 的 `a_commit_carries_its_documents_content_security_policies`；`renderer` 的 `a_committed_document_has_its_commits_content_security_policies` |
| 上限：剛好在上限的 commit，enforce 的超過時回應不 commit（錯誤頁），report-only 的超過時丟掉、其餘留著 | `site` 的 `csp::tests`；`browser` 的 `a_response_with_more_than_a_document_carries_is_refused`；`shell` 的 `devtools_log`（`Log.entryAdded` 的訊息、`chrome-error://chromewebdata/`） |
| 線上帶不過去的 enforce policy 變成「全部不准」，最壞情況的長度等於上限 | `protocol` 的 `content_security_policy::tests` |

### 目標 3：local scheme 的文件、history 回去的、worker 照 HTML 繼承

| 項目 | 怎麼驗證 |
| --- | --- |
| `about:srcdoc`、初始 `about:blank`、`data:`、`blob:`、導覽去的 `about:blank`、`javascript:` 的子 frame 拿到做出它的文件的那一份，`'self'` 還是原本那份的；下一份沒有 header 的文件沒有 | `browser` 的 `a_document_has_its_responses_policies_and_local_schemes_inherit_them` |
| history 回到 `data:` 的文件拿回那一筆記著的 | `browser` 的 `a_traversal_has_its_history_items_policies` |
| renderer 自己做的文件（子 frame 和 `window.open` 的初始 `about:blank`）拿同一份清單 | `dom_api`、`dom_js` 的測試（`Arc::ptr_eq`） |
| `javascript:` URL 的文件在 renderer 裡留著被取代的那份的 policy | `browser` 的 `a_javascript_urls_document_keeps_the_policies_in_its_renderer`（它的圖片被擋、沒有請求） |
| worker 的三種腳本（`blob:` 用做出 URL 的、沒有就用 owner 的，`data:`／`about:` 用 owner 的，其他用回應的），超過上限時載入失敗 | `browser` 的單元測試（`check_head`、shared worker 的啟動訊息和 `SharedWorkerError`）；`renderer` 的 `a_dedicated_workers_policies_are_its_scripts_or_its_owners`；`dom_js` 的 `WorkerStart` |

### 目標 4：`<meta>` 算；Report-Only 只報不擋

| 項目 | 怎麼驗證 |
| --- | --- |
| `<meta>` 只在該算的地方算：`<body>` 裡的、`report-only` 的、shadow tree 裡的、沒有視窗的文件的不算；`<head>` 裡不管多深、名字不分大小寫、一個 `content` 兩份 policy 都算；改 `content` 或之後才給 `http-equiv` 時再加一次 | `dom_js` 的 `csp::a_meta_gives_a_policy_only_where_it_may`；`dom` 的 `csp::a_meta_gives_no_policy_to_a_document_without_a_window` |
| `<meta>` 的 policy 告訴 Browser，進它的容器，之後的 `srcdoc`、`blob:` 文件繼承得到 | `browser` 的 `a_metas_policies_are_enforced_and_told_to_the_browser` |
| `'self'`：文件的 URL 的（sandboxed 的 network 文件也是），`about:`／`blob:`／`data:` 的用 origin 的，opaque 的什麼都不合 | `site` 的 `csp::tests`；`dom_js` 的 `self_in_a_metas_policy_is_the_documents`；`browser` 的 `a_sandboxed_documents_self_and_a_document_past_the_limit_reach_the_browser` |
| 超過上限換成一份「全部不准」，只加一次，renderer 和 Browser 一樣 | `site` 的 `csp::tests`；`dom_js` 的 `metas_past_the_limit_refuse_everything`；`browser` 的 `the_browser_adds_a_metas_policies_within_the_limit` 和上一列那個測試的後半（真的 renderer） |
| Browser 只信原文：別的 frame 的、一則裡不是一份 policy 的是 bad message | `browser` 的 `a_metas_policies_of_another_frame_or_not_one_policy_each_are_bad_messages`；`protocol` 的訊息型別的 4 個測試；`python3 scripts/test.py browser fuzz` |
| report-only 的 policy 只說不擋 | `dom_js` 的 `a_report_only_policy_tells_and_refuses_nothing`；`shell` 的 `devtools_log` |

### 目標 5：違規的出口

| 項目 | 怎麼驗證 |
| --- | --- |
| console 的訊息和 Chrome 的一樣（enforce 是 error、report-only 是 info，來源 security；fallback 和 `*` 的附註；太長的 URL 省略），DevTools 的 `Log.entryAdded` 看得到 | `site` 的 `csp::tests`；`shell` 的 `devtools_log::what_a_content_security_policy_refuses_is_logged_as_chrome_logs_it` |
| policy 裡解析不了的部分說到 console（commit 時和 `<meta>` 接上時） | `dom_js` 的 `a_metas_policys_errors_are_told`；`shell` 的同一個測試 |
| `securitypolicyviolation`：每個欄位、目標是文件、bubble 到 window、在圖片的 `error` 之前；報告用的 URL | `site` 的 `csp::tests`；`dom` 的 `csp::a_violation_is_queued_with_what_the_event_tells`；`dom_js` 的 `a_violations_event_says_what_was_refused_and_by_which_policy` |
| `SecurityPolicyViolationEvent` 的 interface 和建構子 | `dom_js` 的 `the_events_constructor`；`dom_api`、`dom_wasm` 的 interface 清單；WPT 的 `securitypolicyviolation/idlharness.window.html`、`constructor-required-fields.html` |

### 目標 6：`img-src` 和 `default-src` 對圖片有作用

| 項目 | 怎麼驗證 |
| --- | --- |
| 被擋的 `<img>` 不送請求、發 `error` | `dom_js` 的 `a_metas_policy_refuses_an_image_and_tells_of_it`；`browser` 的 `a_metas_policies_are_enforced_and_told_to_the_browser`（伺服器沒有收到） |
| 在共用的圖片清單之前查：別的文件載過的圖片這份文件不准時拿不到；兩條同步的捷徑先不出聲地問 | `dom` 的 `csp::a_document_isnt_given_what_the_list_has_for_another`、`asking_whether_a_request_would_be_allowed_tells_nothing` |
| CSS 的背景：不抓、不畫、一份文件一個 URL 只說一次 | `dom` 的 `a_backgrounds_request_is_asked_of_its_documents_policy`；`renderer` 的 `a_background_a_policy_refuses_is_neither_fetched_nor_drawn_and_told_once` |
| 轉址再查一次，不准的不跟；`blockedURI` 是轉址之前的；`Network.loadingFailed` 是 `net::ERR_BLOCKED_BY_CSP`、`blockedReason: "csp"`；不是圖片的請求的轉址照常 | `dom` 的 `a_redirect_is_asked_of_the_policy_and_told_by_the_url_first_asked_for`；`browser` 的同一個端到端測試；`shell` 的 `devtools_network::a_redirect_a_policy_refuses_fails_with_its_reason`、`redirects_and_failures_are_told` |
| 沒有 policy 的文件什麼都不做（不解析 URL） | 讀程式；`dom` 的 `asking_whether_a_request_would_be_allowed_tells_nothing` 看得到結果，看不到省下的工作 |

### WPT

`content-security-policy/` 的 `parsing/`、`meta/`、`inheritance/`、`generic/`、`securitypolicyviolation/`、`img-src/`、`blob/` 整個在 `tests/wpt/include.txt`：121 個測試、341 個 subtest，211 個 subtest 過（47 個測試整個過），其餘寫成預期失敗。失敗的原因（也在 `include.txt` 的註解）：

- 還沒做的：其他的 directive、inline、nonce、hash、`eval`、worker 的請求、送出去的報告、service worker、`filesystem:`、favicon、SVG `<use>` 和 CSS filter 的圖片、`upgrade-insecure-requests`。路線圖後面的幾份。
- `javascript:` URL 當 `src` 不執行（既有的限制）：`inheritance/` 十來個 subtest。
- `parsing/invalid-bytes.html` 的 6 個、`generic/only-valid-whitespaces-are-allowed.html` 的 2 個：header 的值有控制字元時 hyper 把整行丟掉，文件少一份 policy。**比三個引擎鬆**；`docs/limitations.md` 和 `README.md` 的「之後的可能」。
- `inheritance/iframe-srcdoc-history-inheritance.html`：`about:srcdoc` 回上一頁時拿 parent 現在的 policy（比規範嚴）。
- `meta/sandbox-iframe.html`：opaque origin 的 `'self'` 什麼都不合（Chromium 和 WebKit 用 precursor／owner 的 origin）。
- `securitypolicyviolation-block-*image*` 四個：URL 的違規沒有來源位置；wpt.fyi 上（2026-12-19 查）Chrome、Edge、Safari 也不過，只有 Firefox 過。

## 做過的檢查

### mutation test

三段各一份 spec，一共 246 條，補測試之後全部抓到；沒有等價的，也沒有編不過的；每次跑完檔案都還原了（`target/mutate/originals/` 是空的）。

| 段 | 條數 | 第一次抓到 | 沒抓到的和補上的 |
| --- | --- | --- | --- |
| 1（parser 和比對） | 74 | 71 | 只有 `'self'` 的清單寫回文字變成 `'none'`（寫回文字的測試沒有只有 `'self'` 的）；`wss` 沒有預設的 port（沒有帶 host 的 `wss` 來源不寫 port 的案例）；祖先當成轉過址的去比（沒有帶 path 的來源的案例）。各補一個案例 |
| 2（policy 帶著走） | 66 | 65 | 線上的旗標用 `=` 不用 `\|=`（帶不過去的 enforce policy 後面還有帶得過去的時被蓋掉；原本的案例裡帶不過去的都排在最後）。補案例 |
| 3（`<meta>`、`img-src`、違規） | 106 | 101 | 下面五條 |

第 3 段沒抓到的五條：

- 沒有視窗的文件的 `<meta>` 也算（`dom` 的 `csp_pragma_connected`）：`dom_js` 的測試只看頁面自己的文件。補 `dom` 的 `a_meta_gives_no_policy_to_a_document_without_a_window`。
- `<meta>` 的 `'self'` 不管 URL 一律用 origin 的，renderer（`dom` 的 `document_self_source`）和 Browser（`frame_tree.rs`）各一條：原本的案例裡 URL 和 origin 是同一個 tuple，兩者只在 sandboxed 的 network 文件不一樣。補 `browser` 的 `a_sandboxed_documents_self_and_a_document_past_the_limit_reach_the_browser`。
- renderer 送給 Browser 的「全部不准」的旗標永遠是 `false`（`documents.rs`）：原本只用手做的訊息測 Browser 那一側。這一條有實際的後果（Browser 的容器少一份「全部不准」，之後的 `srcdoc`、`blob:` 文件繼承不到）；同一個新測試的後半用真的 renderer 加超過上限的 `<meta>`。
- 不是圖片的請求的轉址被擋（`render_thread.rs` 的 `csp_allows_redirect`）：指定的測試只有圖片的轉址；`shell` 的 `devtools_network::redirects_and_failures_are_told`（`fetch` 的轉址）抓得到，改成用它。

第 2 段當時沒有 mutation 的一處（renderer 的 `javascript:` URL 的文件留著 policy：那時沒有人查 policy，端到端看不出來），第 3 段有端到端的測試和一條 mutation。

### 量測

線上傳原文、renderer 每次 commit 多解析一次的成本（`README.md` 已決定的事項第 2 條；2026-12-19，release，`site::csp::parse` 重複跑取平均，兩次的結果）：

| policy | 長度 | 一次 |
| --- | --- | --- |
| 中位數大小（三個 directive） | 76 bytes | 0.37 µs |
| 第 90 百分位大小（八個 directive、十幾個來源） | 436 bytes | 1.9 µs |
| 上限（一個 directive、約 2000 個帶 path 的來源） | 65,532 bytes | 0.34 ms |

### 找到的問題

- 盤點（RFC 0237）把 IPv6 的 host 列成缺的：規範的文法和 Chromium 的 `ParseHost` 都沒有，更正了。Chromium 的兩份比對（network service 的、Blink 的）在邊緣不一樣，選前者（`README.md` 的「parser 和比對」）。
- `port_matching` 照 Chromium 寫的一個條件是多的（兩邊都寫了 port 時走到那裡一定不相等），拿掉了。
- `HTMLMetaElement` 沒有 `httpEquiv`：script 寫 `meta.httpEquiv = …` 只是設了一個普通的 property，`<meta>` 不算。WPT 的 `img-src/img-src-self-unique-origin.html` 因此 timeout。補上了。
- 一開始每張圖片都先解析 URL 再看文件有沒有 policy；改成沒有 policy 的文件什麼都不做。
- renderer 兩個新的 `send` 一開始用 `#[expect(clippy::let_underscore_must_use)]` 丟掉結果，`sanity.py boundary` 的計數擋下來；改成明寫兩種結果都不用處理的理由。
- `WorkerStart` 多一個欄位之後超過 clippy 的 `large_enum_variant` 的門檻，`dom_js` 的測試裡裝它的 enum 改成 `Box`。
- `sanity.py tla`：`Bodies.tla` 記的 `body_collector.rs` 的雜湊是第 2 段之前的（第 2 段在它的測試的 fixture 裡加了一個欄位，那時沒有跑 `tla`）。模型描述的協定沒有變，更新了雜湊。
- `frame-ancestors` 在邊緣變了的（WPT 的兩個目錄結果不變）：一個回應有 enforce 和 report-only 兩種 header 時訊息先 enforce 的；`'self'` 是回應的 URL 的 scheme、host、port；`*` 也收 `ws`／`wss` 和 policy 自己的 scheme；來源的 path 裡不是 UTF-8 的 percent escape 一個 byte 解成一個字元。

### 不穩定的測試

- WPT 的 `inheritance/blob-url-inherits-from-initiator.sub.html`：三次裡一次是 OK（第二個 subtest FAIL），兩次是 TIMEOUT。跨 origin 的 frame 把 popup 導覽到 `blob:` URL 之後，popup 有時趕在 harness 的 timeout 之前回報、有時沒有，原因沒有找到；兩個 subtest 都要 `eval` 的檢查才可能過，在 `.ini` 標成 known intermittent、附註解，做 `eval` 的那一份再看。
- 和這份無關、`docs/test-gaps.md` 已經記著的那一項（重開 profile 的資料夾時回 `InUse`，占用的是測試自己的 process），第 1、2 段各碰到：`shell` 的 `clear_site_data::clear_site_data_wildcard_clears_all_storage_and_live_renderer_caches_multi_process`、`shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`、`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 各失敗一次，單獨跑或重跑整個 workspace 時過。第 3 段最後的 `cargo test --workspace` 沒有碰到。

### 跑過的（最後一次，2026-12-19）

- `cargo test --workspace --no-fail-fast`：71 個 binary，8358 個過、0 個失敗、2 個 ignored（第 1 段結束時 8300 個，第 2 段 8321 個）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 過。
- `sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla` 都過；`python3 scripts/protocol_overview.py`（`MESSAGES.md` 多一則 `DidAddContentSecurityPolicies`）。
- `python3 scripts/test.py wpt` 跑上面七個目錄：121 個測試、341 個 subtest，登記之後跑三次，後兩次沒有非預期的結果（第一次是上面不穩定的那一個）。`x-frame-options/` 和 `content-security-policy/frame-ancestors/`：40 個測試、193 個 subtest，第 2 段結束時沒有非預期的結果，第 3 段沒有動到它們走的路。
- `python3 scripts/test.py browser fuzz --side-by-side`（Browser 多處理一則 renderer 的訊息）：`renderer_message` 162,335 次、`compromised_renderer` 60,240 次，各 5 分鐘，沒有失敗。
- merge 之前 rebase 到 `main`（它多了別的工作的三個 commit；只有產生出來的 `MESSAGES.md` 衝突，重新產生）之後再跑一次：`cargo fmt --check`、`sanity.py` 的八項、clippy 過；`cargo test --workspace --no-fail-fast` 71 個 binary，8386 個過、0 個失敗、2 個 ignored；`python3 scripts/test.py wpt content-security-policy/ x-frame-options/` 161 個測試、534 個 subtest，沒有非預期的結果。
- `reftest`、`scenarios`、`wdspec`、`matrix`、GC 的 `fuzz` 沒有在本機跑（每天的 CI 跑）。
