# RFC 0174 的進度：DOM 這一側剩下的小項

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. 文件留著解析好的 URL | 完成（留） | 2026-12-08 |
| 1b. origin 是建文件時定下來的物件 | 完成（留） | 2026-12-08 |
| 2. collection 的走訪 | 未開始 | |
| 3. `querySelector` 每個元素的成本 | 未開始 | |
| 4. `input.value` 的 getter | 未開始 | |
| 5. 字串和屬性的表示法 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 每段的行為不變 | 改到的 crate 的測試、相關目錄的 WPT |
| 1b 的同源判斷不變 | 改之前寫好的表格式測試，改完同一份通過；不同的逐一列出 |
| 每段少做了工 | 受影響的 suite 上和上一版輪流取樣三輪，那個 API 底下的 cycle |
| 1a：解析好的 URL 跟著文件的 URL | `cargo test -p dom --test it a_documents_parsed_url_follows_its_url` |
| 1b：origin 照 URL、sandbox、來源決定一次；同源的比較 | `cargo test -p dom --test it -- a_documents_origin document_domain_is a_documents_url_does` |
| 1b：每種文件的 origin、彼此同不同源、engine 的 realm 檢查、初始 window 沿不沿用 | `cargo test -p dom_js --test it origins::` |
| 1b：commit 帶的來源從 renderer 一路到 engine | `cargo test -p shell --test it about_blank_has_its_initiators_origin` |

## 做過的檢查

### 排程前（2026-12-08，Linux x86-64）

- 重新取樣和照 API 歸戶、各項的拆解：`details.md` 的「取樣（2026-12-08）」和「各項的拆解」。
- 新 wrapper 的 realm 規則的上限：`details.md` 的「上限的實驗（2026-12-08，丟掉不留）」；不換。

### 1a（2026-12-08，Linux x86-64）

做了什麼：文件資料的 URL 改成字串加解析好的 `url::Url`（`DocumentUrl`），`Cx::set_document_url` 是唯一寫入的地方、在那裡解析一次。`Cx::with_parsed_document_url`（借用）和 `parsed_document_url`（複製）；改成讀它的：`origin_document` 的 scheme 判斷、`document_origin`、base URL 的三處（`fallback_base_url`、`keep_about_base_url`、`copy_about_base_url`、`with_document_base_url` 的 `about:` 路）、`dom_api` 的 `history::document_url`、`location` 的 getter（`with_url` 借用，不複製）、cookie、fragment 導覽、style sheet 的 URL context、document loader 的兩處，renderer 第一次 style update 的 URL context。

新的測試：

- `dom` 的 `a_documents_parsed_url_follows_its_url`：沒有 URL 時沒有；設了之後各部分、origin、base URL 是它的；再設一次跟著換；解析不了的沒有、字串照留；字串是設定時的樣子、不是解析後的。
- `dom` 的 `a_document_has_its_origin_from_its_frames_owner_or_its_source`：`origin_document` 的每條路（自己、`about:`／`javascript:` 經過 frame 的 owner 一路往上、自己的 URL、明確設的來源和來源的來源、sandbox 成 opaque 之後是自己、原本經過它的跟著變）。原本 `dom` 沒有 origin 的測試。

mutation test（`mutants.toml`，8 條，全部抓到）：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 設定時不解析 | `a_documents_parsed_url_follows_its_url` |
| 再設一次時留著第一次解析的 | 同上 |
| `location` 不管文件的 URL 都讀 `about:blank` | `dom_js` 的 `location` 各測試 |
| `about:`／`javascript:` 的文件不經過 frame 的 owner | `a_document_has_its_origin_from_its_frames_owner_or_its_source` |
| `javascript:` 的文件不經過 frame 的 owner | 同上 |
| `document_origin` 一律沒有 | `a_documents_parsed_url_follows_its_url` |
| srcdoc 的文件在 iframe 放開它時不留 base URL | `dom`、`dom_api`、`dom_js` 的測試 |
| `about:blank` 的文件不拿 about base URL | 同上 |

第四條第一次沒抓到：`dom_api` 和 `dom_js` 的測試全部通過，表示建文件的地方幾乎都明確設了來源（`set_origin_source`），經過 frame 的 owner 的後備路沒有測試走到。補了上面第二個測試之後抓到。哪些實際的路徑靠這條後備路，1b 開始時查。

量測：`bench.py speedometer --sample --against HEAD --suites NewsSite-Next,TodoMVC-jQuery,TodoMVC-Angular-Complex-DOM --iterations 10`，`HEAD` 是 `fcf1648e`，兩個版本輪流各三輪（樣本，一百萬個 cycle 一個）：

| 三個 suite 合計 | 改之前 | 改之後 | 中位數 |
| --- | --- | --- | ---: |
| `same_origin_domain` 底下的 cycle | 137、155、117 | 4、7、10 | 137 → 7 |
| `origin_document` 底下的 cycle | 114、116、90 | 4、7、10 | 114 → 7 |
| `location` 底下的 cycle | 68、79、74 | 6、3、5 | 74 → 5 |
| URL 的解析（`ParseOptions::parse`）的 cycle | 197、223、180 | 10、7、14 | 197 → 10 |
| 全部的 cycle | 10653、10751、10665 | 10383、10404、10366 | −2.6% |
| 全部的指令 | 29601、29589、29543 | 29057、29054、29013 | −1.8% |

每個 suite 的 cycle（中位數和範圍）：NewsSite-Next 3280（3270–3317）→ 3128（3103–3236），−4.6%；TodoMVC-jQuery 4196（4172–4228）→ 4090（4076–4092），−2.5%；TodoMVC-Angular-Complex-DOM 1416（1401–1421）→ 1365（1305–1379），−3.6%。三個 suite 兩邊的範圍都不重疊。留。

1a 之後 `same_origin_domain` 底下剩 7 個樣本（三個 suite、10 個 iteration）：1b 在速度上能再拿的不超過這個數字。

跑過的檢查：`cargo test -p dom -p dom_api -p dom_js -p renderer`（321、238、692、164 個通過，另外幾個小的 binary 也通過）、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`；`test.py wpt html/browsers/origin/ html/browsers/history/the-location-interface/` 沒有預期以外的結果（`same-hash.html` 的 7 個 subtest 是清單上已知不穩定的）。

### 1b（2026-12-08，Linux x86-64）

做了什麼：

- `dom`：文件的 origin 是 heap 裡的物件 `SecurityOrigin`（tuple 或 opaque、是不是 sandbox 成的、`document.domain`、當初決定它的文件），文件資料指向它。`Cx::commit_document_origin(document, url, sandboxed, source)` 是唯一決定的地方：sandbox 的是新的 opaque；有來源的指向來源的同一個物件；其餘照 URL。原本的 `origin_source`、`opaque_origin` 旗標、存在來源文件上的 `domain`、`origin_document` 沿 frame 的 owner 往上的走訪、`set_origin_source` 都拿掉。`same_origin`、`same_origin_domain` 搬進 `dom`，先比是不是同一個物件，再借用著比 tuple 和 domain（不再每次複製一份 `url::Origin`）。`set_sandbox` 只記旗標。決定過再決定、或決定之後把 URL 設成別的 origin 的，在 debug build 是 assert。
- `dom_api`：`commit_document(cx, document, url, flags, source)` 把 sandbox 旗標和 origin 一起交出去；建文件的地方都經過它（子 frame 的初始 `about:blank`、`window.open`、proxy 換回 local、`install_new_document`、`createDocument`、`createHTMLDocument`、`new Document()`、`DOMParser`）。`install_new_document` 多收 sandbox 和 host 給的來源，realm 的 origin（engine 的 security token）用同一組輸入在 `RealmOrigin::of_new` 算一次。
- engine 的介面：`create_sandboxed_window` 多一個 `origin_source` 參數、變成必要的那一個；`create_window` 是它的預設包裝；`inherit_origin` 拿掉。`dom_js` 原本在建好之後補的兩步（sandbox 的換 opaque token、有來源的換來源的 token）拿掉，要不要沿用初始 `about:blank` 的 window 也照決定好的 origin 判斷（`keeps_initial_window`）。
- renderer 的兩處 commit（頂層和子 frame）把來源直接交給 `create_sandboxed_window`。
- 「之後才知道要換成 opaque」的路：整理時確認實際的程式沒有（sandbox 旗標都在 commit 時就有；只有測試在文件建好之後才設旗標），所以沒有留那個入口。

改之前先寫的對照：`dom_js` 的 `each_kind_of_document_has_its_origin_and_those_of_the_same`（9 種文件：頂層、同源的子 frame、別的 origin 的、`about:blank`、`about:srcdoc`、`javascript:`、sandbox 的、host 給了來源的 `about:blank`、別的 origin 的文件裡的 `about:blank`；各自的 origin 和 9×9 的同源表，設 `document.domain` 之前和之後各一次；`contentDocument` 讀不讀得到；四種 script 建的文件的 `domain`）。改之前通過，改完同一份通過、一個字沒改（只把 `inherit_origin` 的那一步換成新的參數）。

和改之前結果不同的情況（都不在上面那張表裡，是讀程式、改測試和跑 WPT 時找到的）：

| 情況 | 改之前 | 改之後 | 對照 |
| --- | --- | --- | --- |
| 子 frame 的初始 `about:blank` 被**別的 origin 的文件**導覽到 `about:blank`（commit 帶來源） | 沿用初始的 window，之後把 token 換成來源的：新的文件拿到舊 origin 放過東西的 window | 建新的 window | HTML 只在 same origin-domain 時沿用；Blink 的 `ShouldReuseDefaultView` 也是 |
| 頂層（popup）的初始 `about:blank` 被**同源的 opener** 導覽到 `about:blank`（commit 帶來源） | 一律建新的 window（建的時候還不知道來源） | 沿用 | 同上 |
| `javascript:` URL 的子 frame 文件的 realm | V8 的 token 是新的 opaque，每次跨 realm 存取走 DOM 的檢查 | 和 iframe 的文件同一個 token | 同源的結果不變，只是少走檢查 |
| renderer 決定子 frame 要不要沿用 parent 的 encoding（比兩邊的 origin） | 來源還沒設就比：`about:blank` 一律算和 parent 同源 | 比決定好的 origin：來源是別的 origin 的不沿用 | |
| 文件建好之後才 sandbox | origin 當場變 opaque，原本經過它推的文件跟著變 | 不變（只記旗標）；只有測試這樣做 | Blink 的 `SetSecurityOrigin` 是 `CHECK` |
| `has_opaque_origin`：sandbox 的文件用 script 建的沒有 window 的文件 | false（旗標只在 sandbox 的那份上） | true（共用同一個物件） | 看得到的行為沒有不同：`document.domain` 的 setter 原本就查來源的那份 |
| `Document.parseHTMLUnsafe()` 建的文件 | 沒有 origin（`domain` 是空的）：它沒有經過設來源的那一步 | 建立者的 origin | WPT 的 `domparsing/parsed-document-origin.window.js` 那個 subtest 原本就失敗，現在通過 |

新的測試：

- `dom` 的 `a_documents_origin_is_decided_from_its_url_its_sandbox_and_its_source`（取代 1a 的 `a_document_has_its_origin_from_its_frames_owner_or_its_source`：沿 frame 的 owner 推的路沒有了）、`document_domain_is_set_for_all_that_have_the_origin`、`a_documents_origin_is_not_decided_twice`、`a_documents_url_does_not_change_to_another_origins`（後兩個是 debug build 的 assert）。
- `dom_js` 的 `origins::` 三個：上面的對照（多加一行 engine 自己的跨 realm 檢查：直接讀 `contentWindow.document`）、`an_initial_window_stays_by_its_new_documents_origin`（七種 commit：沿不沿用，和 DOM 的同源一致）、`a_document_script_makes_has_its_makers_origin`（五種 script 建的文件；建立者之後設的 `document.domain` 它們也有）。
- `dom_js` 的 `a_popups_first_document_of_its_openers_origin_keeps_its_window` 多一段：opener 導覽過去的 `about:blank` 沿用 window。
- `shell` 的 `about_blank_has_its_initiators_origin` 多一項（發起者自己讀得到它導覽過去的 `about:blank`），新增 `about_blank_has_its_initiators_origin_among_one_sites_frames`（同一個 site、不同 origin 的子 frame 在同一個 renderer 裡導覽它的兄弟）。原本只看 parent 讀不到，來源沒傳到 engine 時文件變成 opaque、一樣讀不到，分不出來。
- 改了預期的：`dom_api` 的 `an_about_document_in_a_child_frame_is_of_its_parents_origin`（`javascript:` 的 realm 從 `Opaque` 變成 `SameAs`）。

mutation test（`mutants.toml` 的 1b 那一段，34 條，全部抓到；1a 的 8 條裡有 3 條弄壞的是沿 frame 的 owner 推的那段程式，已經不存在，從 spec 拿掉，其餘 5 條照新的程式改寫後也都抓到）：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| sandbox 的文件拿來源的 origin；sandbox 的文件的 origin 照 URL | `dom` 的 `a_documents_origin_is_decided_from_its_url_its_sandbox_and_its_source` |
| 有來源的文件拿到的是複製的 origin，不是同一個物件 | 同上，和 `document_domain_is_set_for_all_that_have_the_origin` |
| 同一個物件不算同源（都要比）；沒決定過的文件和自己不同源 | `a_documents_origin_is_decided_…` |
| 只有一邊設 `document.domain` 還算 same origin-domain；兩邊都設時還比 port；兩邊都設時不比 scheme | `document_domain_is_set_for_all_that_have_the_origin` |
| same origin 不比 port；每個決定過的 origin 都算 sandbox 的；決定時不設 URL；決定過的 origin 每次照 URL 算 | `a_documents_origin_is_decided_…` |
| `document.domain` 的變更用設的那份文件的編號告知 | `document_domain_is_set_for_all_that_have_the_origin` |
| origin 可以決定第二次；URL 可以換到別的 origin | `a_documents_origin_is_not_decided_twice`、`a_documents_url_does_not_change_to_another_origins` |
| sandbox 的 origin 旗標不讓 origin 變 opaque；host 給的來源不理；sandbox 的文件的 realm 照 URL | `dom_js` 的 `each_kind_of_document_has_its_origin_and_those_of_the_same` |
| commit 不記 sandbox 旗標；`about:` 的子 frame 文件不拿 iframe 的文件的 origin；`javascript:` 的不拿；來源設了 `document.domain` 還共用 realm；realm 照來源的 tuple 而不是它的 frame 的；子 frame 的初始 `about:blank` 不拿 parent 的 | `dom_api` 的 `frame_ops::` |
| 初始的 window：任何來源都沿用；sandbox 成自己的 origin 還沿用；不管 host 給的來源；`about:` 的文件不沿用 | `dom_js` 的 `an_initial_window_stays_by_its_new_documents_origin` |
| 文件不照來源的 agent cluster 分法 | `dom_js` 的 `origin_agent_cluster::` |
| `new Document()`、`DOMParser`、`parseHTMLUnsafe` 的文件不拿建立者的 origin | `dom_js` 的 `a_document_script_makes_has_its_makers_origin` 和對照 |
| 頂層的 commit 不把來源交給 engine；子 frame 的 commit 不交 | `shell` 的兩個 `about_blank_has_its_initiators_origin…` |

最後兩條第一次沒抓到（上面 `shell` 的測試原本分不出來），補了之後抓到。改之前的 `inherit_origin` 有同一個缺口。

WPT（`test.py wpt`，`html/browsers/origin/`、`sandboxing/`、`the-window-object/`、`the-windowproxy-exotic-object/`、`windows/`、`history/the-location-interface/`、`browsing-the-web/navigating-across-documents/`、`html/semantics/embedded-content/the-iframe-element/`、`domparsing/`、`url/javascript-urls.window.js`；536 個測試、2007 個 subtest）：預期以外的三個，在改之前的程式上各跑一次對照：

- `domparsing/parsed-document-origin.window.js` 的 `Document.parseHTMLUnsafe()`：改之前就失敗（預期寫的是通過）；補了上表最後一列之後通過。
- `the-iframe-element/iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html`：改之前也 timeout（預期寫的是 FAIL），和這一步無關，沒有動。
- `sandboxing/window-open-blank-from-different-initiator.html`：改之前第一個 subtest 等不到 popup 的 `load`（window 換掉了，listener 掛在舊的上面）而 timeout，第二個沒跑到；現在 popup 的 window 沿用、`load` 收得到，第一個走到 `document.write`（machopo 沒有）才失敗，第二個 timeout。預期照新的結果改了。第二個為什麼等不到沒有查：它以前沒跑到，沒有可以對照的。

量測（1b 照測試和結構決定留不留，這裡只確認沒有變慢）：和 1a 一樣的指令，`HEAD` 是 `6f2f0285`，兩個版本輪流各三輪：

| 三個 suite 合計 | 改之前 | 改之後 | 中位數 |
| --- | --- | --- | ---: |
| `same_origin_domain` 底下的 cycle | 13、9、11 | 3、4、5 | 11 → 4 |
| `contentDocument` 底下的 cycle | 15、11、10 | 4、3、5 | 11 → 4 |
| 全部的 cycle | 10344、10513、10454 | 10412、10401、10404 | −0.5% |
| 全部的指令 | 28937、28976、28919 | 28992、29083、28949 | +0.2% |

同源檢查底下兩邊的範圍不重疊（不再每次複製一份 `url::Origin` 來比），但只有個位數的樣本；全部的 cycle 和指令兩邊重疊，在雜訊裡。每個 suite 的 cycle：TodoMVC-Angular-Complex-DOM 1358（1337–1413）→ 1336（1328–1368），TodoMVC-jQuery 4126（4068–4133）→ 4098（4096–4101），NewsSite-Next 3184（3138–3186）→ 3180（3143–3188）。沒有變慢。

跑過的檢查：`cargo test --workspace`（0 個失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項。

