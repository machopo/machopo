# RFC 0239 的進度：CSP 抓資源的 directive

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 文件裡的子資源：表、`script-src-elem`（含 nonce 和 `'strict-dynamic'`）、`style-src-elem`、`font-src`、`connect-src`，請求之前和 renderer 跟的轉址 | ✅ | 2026-12-19 |
| 2. Browser 跟的轉址，和違規送回 renderer | | |
| 3. worker | | |
| 4. 導覽；收 WPT；收尾 | | |

## 驗收

mutation test 的結果在下面「做過的檢查」。

| 項目 | 怎麼驗證 |
| --- | --- |
| 一種請求問哪個 directive（含 fallback）；nonce 只放行 script 和 stylesheet；`'strict-dynamic'` 看 parser 插入與否；`'self'` 照 CSP3 的規則（含 `ws:`、`wss:`） | `site` 的 `csp::tests`；`'self'` 的案例照 Blink 的 `CSPSourceMatchesAsSelf` |
| script（classic、module 和它 import 的、`import()`、`modulepreload`）被擋時不送出、`error` 事件、違規的事件和 console；nonce 和 `'strict-dynamic'` 放行 | `dom_js` 的 `csp.rs`；WPT 的 `script-src/`、`script-src-attr-elem/` |
| 請求帶的 nonce 和 parser 的標記：parser 的、script 插入的、module 的 graph、`import()`（classic 的從 host-defined options）、`modulepreload`、wasm 文件的 script、event handler 的 | `dom_api` 的 `module.rs` 和 `scripts.rs`；`dom_js` 的 `scripts.rs`、`document_write.rs` |
| `<link>` 的 stylesheet 被擋時交給 host 當成失敗、失敗之前照樣擋著 script 和 render | `dom_api` 的 `link_style.rs`；WPT 的 `style-src/` |
| `fetch()`、XHR（同步和非同步）、beacon、`EventSource`、`WebSocket` 被擋時不送出、照各自的方式失敗 | `dom` 的 `csp.rs`；`dom_js` 的 `csp.rs`；WPT 的 `connect-src/`、`default-src/` |
| 字型在共用的快取之前查 `font-src`，report-only 的只回報 | `renderer` 的 `web_fonts.rs`；`shell` 的 `devtools_log.rs`（WPT 的 `font-src/` 還失敗：沒有文字用的 face 不載入，見 `docs/limitations.md`） |
| renderer 跟的轉址照請求的種類和 metadata 查 | `dom` 的 `csp.rs`；`shell` 的 `devtools_network.rs`（`Network.loadingFailed` 的 `blockedReason` 是 `csp`） |
| console 的訊息照 Chrome 的字 | `shell` 的 `devtools_log.rs` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 段：文件裡的子資源（2026-12-19，Linux x86_64，Fedora 45）

- **做了什麼**：`site::csp::RequestDestination` 加了 `Empty`（`connect-src`）、`Font`、`Script`（`script-src-elem`）、`Style`（`style-src-elem`）四列；請求帶 `FetchMetadata`（元素的 nonce、是不是 parser 插入的），nonce 和 `'strict-dynamic'` 照 Chromium 的 `CSPDirectiveListAllowFromSource` 和 URL 在同一個函式裡查。每種請求在送出的地方查：script（classic、module 和它 import 的、`import()`、`modulepreload`）和 `<link>` 的 stylesheet 在交給 load sink 之前，`fetch()`、XHR、beacon 在 DOM 排進佇列時，同步 XHR 在等之前，`EventSource` 在連線和重連時，`WebSocket` 在建立時，字型在 renderer 的字型的 store 查共用的快取之前。被擋的走那一種請求原本的失敗的路（README 的「renderer：請求送出之前」）。renderer 跟的轉址照 `Dom::sent_request` 記著的種類和 metadata 查（字型的照 store 記著的第一個要它的文件）。module 的 graph 帶根的 metadata；classic script 的 `import()` 從 host-defined options 拿（Blink 的 `ReferrerScriptInfo`，長度 5 的 `PrimitiveArray`）。
- **`'self'` 改照 CSP3 的規則**：RFC 0238 留給這一段對 WPT 定的 `'self'` 對 `ws`、`wss`（README 的同一節）。WPT 的 `connect-src-websocket-self.sub.html` 過。
- **新的測試**（19 個）：
  - `site` 的 `csp::tests` 5 個：nonce 的比對、每種 destination 問它的 directive（含 fallback）、nonce 放行 script 和 stylesheet（不放行圖片）、`'strict-dynamic'` 看 parser 插入與否和訊息的說明、`'self'` 照 Blink 的 `CSPSourceMatchesAsSelf` 的案例。
  - `dom` 3 個：被擋的 `fetch()` 排成 `Refused`、不記成要載入的、console 有訊息；`sent_request` 照請求的種類給轉址的檢查；請求和轉址都拿 nonce 和 parser 的標記去問。
  - `dom_api` 3 個：module 的 descendant 和 compile 帶根的 metadata（worker 的 graph 是預設的）；被擋的 `<link>` 交給 `refuse_subresource`、照樣擋著 script 和 render 直到失敗、nonce 放行；wasm 文件的 parser 的 script 帶 nonce 和 parser 的標記。
  - `dom_js` 5 個：`connect-src` 擋 `fetch()`、同步和非同步的 XHR、beacon、`EventSource`、`WebSocket`；`script-src` 擋 script、nonce 和 `'strict-dynamic'` 放行、被擋的請求也記著 metadata；script 的請求帶的 nonce 和 parser 的標記（classic、module、inline module 的 graph、preload、descendant、`import()`、host 跑的 classic script（有沒有 nonce、base URL 和文件不同）、event handler）；parser 的 script 都標成 parser 插入的；parser 的 inline、外部和 `async` module 的 `import()` 也是。
  - `renderer` 1 個：字型的 store 在共用的快取之前查 `font-src`、report-only 的只回報、記住第一個要它的文件。
  - `shell` 2 個（端到端）：每種請求被擋時照它的方式失敗、轉址被擋時 `Network.loadingFailed` 的 `blockedReason` 是 `csp`（含字型的轉址）、nonce 的 script 從別的 origin 載入；console 的訊息照 Chrome 的字（字型的是 layout 查到的，`'strict-dynamic'` 的說明在 fallback 的說明之前）。
- **WPT**：收了 `content-security-policy/` 的 `connect-src/`、`default-src/`、`font-src/`、`script-src/`、`script-src-attr-elem/`、`style-src/`（`include.txt` 的註解寫了失敗的原因）。
  - 目錄裡還失敗的都不在這一段：inline、屬性、hash、`eval`（P3）；worker（第 3 段）；Browser 跟的轉址（第 2 段）；SRI、Trusted Types、service worker、URL 的 hash、preload、`@import`、JSON 和 text module、WebTransport、audio worklet。
  - 結果（只算這段收的和 RFC 0238 收的 `content-security-policy/` 目錄）：334 個檔案裡 174 個整個過，743 個 subtest 過 455 個；照新的預期重跑，1070 個結果（736 個 subtest、334 個測試）沒有不在預期裡的。`font-src/` 0/5、`script-src/` 43/90（subtest 108/206）、`style-src/` 24/42（57/87）、`connect-src/` 18/30（21/38）、`default-src/` 1/4（8/17）、`script-src-attr-elem/` 4/8（6/10）。
  - RFC 0238 留下的預期失敗：`generic/` 的五個現在過，`.ini` 刪了；`blob/blob-urls-do-not-match-self.sub.html.ini` 過時（測試已經過），刪了；`blockeduri-ws-wss-scheme.html` 從 TIMEOUT 變成 FAIL（`WebSocket` 現在會被擋，`blockedURI` 是 `ws:` 和 Chrome 一樣，見 `docs/limitations.md`）。
- **找到的問題**：
  - `'self'` 對同一個 host 的 `wss:` 不合（`https:` 的頁面的 `WebSocket` 被擋）：RFC 0238 照 network service 的比對做 `'self'`，那是 Browser 只問導覽時的寫法；改成 CSP3 的規則（上面）。
  - WPT 的 `font-src/font-stylesheet-font-blocked` 逾時：用一個暫時的 `shell` 測試確認 CSP 在有文字用到那個 face 時是擋的；原因是 machopo 只在文字用到 face 時才載入它，和 CSP 無關，記進 `docs/limitations.md`。
  - `docs/limitations.md` 說 DevTools 的 `Log` 沒有 CSP 的違規和解析的警告，已經過時：CSP 的違規、policy 的解析錯誤和 sandbox 擋下的事都會寫；改了。
  - RFC 正文說 module map 是文件之間共用的，不對：共用的是圖片的清單和每個 origin 的字型快取，module map 每個 realm 一個、在 CSP 之後才查；改了正文。
- **mutation test**：`mutants-1.toml`。
  - 第一次 101 個：84 個抓到、14 個沒抓到、3 個編不過。
  - 沒抓到的：
    - nonce 的比對裡多的「不是空的」：等價（解析器不會把空的 nonce 放進清單），把條件拿掉、mutant 刪了。
    - `'self'` 沒有 scheme 時提早回傳：等價，留著，記進 `docs/test-gaps.md`。
    - `'self'` 的升級要 `https:`／`wss:` 或 `http:`、port 一樣也算：補了 `ws:` 對 `ws:` 和不是預設 port 的升級的案例。
    - `dom` 的請求和轉址不拿 metadata 去問：補了 `dom` 的測試。
    - 被擋的 script 不記 metadata、執行中的 script 和 parser 的 inline script 不帶 parser 的標記、module 的 `import()` 不帶、inline module 的 graph 的根不帶、沒有 nonce 的 parser 的 script 不帶標記（host-defined options 的長度）、長的 host-defined options 沒有 base URL：補了 `dom_js` 的測試（上面）。base URL 那條原本的測試 script 的 URL 和文件的一樣，分不出來。
    - 字型的違規不算要做的事（`has_queued_work`）：`renderer` 的測試改成只剩違規時也看。
  - 編不過的 3 個是 mutant 寫錯了（不存在的函式、不合法的 match），改寫之後都抓到。
  - clippy 要 `queue_module` 少一個參數，nonce 和 parser 的標記改成在 `fetch_metadata` 一個地方讀；`script.rs` 的 mutant 照新的寫法重寫，多了一條 wasm 的 script 不帶 metadata：沒抓到，補了 `dom_api` 的測試之後抓到。
  - 最後 100 個：99 個抓到，1 個等價的（上面）。
- **不穩定的測試**：`browser` 的 `navigation::oversized_window_name_and_iframe_name_cap_at_64kib_and_preserve_local_read` 單獨跑也大約四次錯一次（`main` 上一樣，這一段沒動 `browser`）。原因：它要 Browser 轉出 `"init"` 和 `""` 兩次改名，但 Browser 的 IO thread 在一個 frame 的改名還在往 UI thread 的路上時，只留最新的那個，等那個被處理時直接套上（RFC 0231 加的）；`""` 在 `"init"` 被處理之前到，就只看得到一則。測試早於那個改動。改成兩種都接受，最後 frame 的名字是 `""` 照樣檢查；重複的超長名字只送一次 `""` 本來就由 renderer 的測試守著。改了之後連跑 30 次都過。
- **跑過的檢查**：`cargo test --workspace`（71 個 binary）8404 個通過、2 個 ignored、1 個失敗（上面那個不穩定的，改了之後過）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`。
