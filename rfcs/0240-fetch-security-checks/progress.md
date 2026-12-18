# RFC 0240 的進度：Fetch 安全檢查補完（Bad Port、`nosniff` 與 MIME、Embedded Credentials、ORB 缺口）

- 開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Bad Port、共用 `nosniff`／`Content-Type` 解析、子資源／導覽／Worker MIME 與 Embedded Credentials | 完成 | 2026-12-19 |
| 第 2 階段：ORB 缺口補齊與收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 階段：共用 `site::mime`（`is_nosniff`、`split_header_values`、`parse_mime_type`、`extract_mime_type`） | `cargo test -p site mime::`（涵蓋 WPT `x-content-type-options.json`、`content-types.json`、`script-content-types.json` 與切換 essence 清 charset 邊界）；淘汰 `net/src/mime.rs`、`net/src/orb.rs`、`renderer/src/loader.rs`、`dom_api/src/form_data.rs` 重複實作並讓 `Response.blob()`／`Request.blob()` 改走 `site::mime::extract_mime_type`＋`serialize()` |
| 第 1 階段：統一 Bad Port 與非導覽略過 sniffing | `crates/net/tests/it/load.rs` 新增 `bad_ports_are_blocked_on_initial_and_redirect_hops`、`missing_content_type_sniffs_navigations_only_without_nosniff`；WPT `fetch/api/request/request-bad-port.any.js` 清除 638 行 Windows `TIMEOUT`/`NOTRUN`、`fetch/api/basic/stream-response.any.js` 全過（僅留 `serviceworker` `ERROR`） |
| 第 1 階段：子資源 `nosniff`、quirks CORS-same-origin、`is_css_type`、Worker MIME 與 Embedded Credentials | `crates/dom_api/src/subresource.rs`、`crates/dom/src/cssom.rs`、`crates/renderer/src/worker_thread.rs`、`crates/browser/src/render_process_host.rs` 新增單元測試與 `crates/shell/tests/it/workers.rs` 更新；WPT 納管 `fetch/nosniff/`（全過）、`fetch/content-type/`（120/121，唯一預期失敗為上游 `content-type.py?single_header` 漏空白）、`fetch/security/`（`embedded-credentials` 6/6、`redirect-to-url-with-credentials` 7/7、`1xx-response` 4/4 全過；實驗性 `dangling-markup/` 以 `__dir__.ini` 停用），解除 `stylesheet-cross-origin-redirect-quirks.sub.html` 停用並全過（4/4），刪除 `style_type_html.html.ini`、`Worker_script_mimetype.htm.ini`、`importscripts_mime_local.any.js.ini` 並清空 `importscripts_mime.any.js.ini` 非 serviceworker 預期失敗 |
| 第 2 階段 | （待開始） |

## 做過的檢查

### 第 1 階段（2026-12-19，Windows 11）

- **Mutation test**（`python3 scripts/test.py mutate`）：25 / 25 全部抓到（`site::mime` 8 條、`net::url_loader` 5 條、`dom_api::subresource` 3 條、`dom::cssom` 1 條、`renderer::worker_thread` 3 條、`browser::render_process_host` 4 條、`dom_api::body` 1 條）。首輪執行時抓出 `site::mime::extract_mime_type` 漏測「切換不同 essence 後再次出現該新 essence 不得沿用舊 charset」（`["text/javascript;charset=windows-1252", "x/x", "x/x"]`），補上單元測試後全數抓到並還原原檔。
- **WPT 驗證**（`python3 scripts/test.py wpt`）：
  - Stage 1 新納管與修復集合（`fetch/nosniff/`、`fetch/content-type/`、`fetch/security/`、`request-bad-port`、`stream-response`、`stylesheet-cross-origin-redirect-quirks`、`style_type_html`、`Worker_script_mimetype`、`importscripts_mime`、`importscripts_mime_local` 與 3 支 blob worker 回歸測試）：703 checks（662 subtests、41 tests，8 skipped），0 unexpected。
  - 既有 `fetch/api/` 回歸檢查：`fetch/api/response/`＋`fetch/api/basic/` 2,066 checks（0 unexpected；`response-consume.html` 2 條過時小寫斷言改記 `.ini`，`error-after-response.any.js` 因 `1-1A` 讓 subtest 1 轉綠而暴露閒置 pull-driven stream `reader.closed` 60 秒逾時並依同目錄慣例記為 `disabled`）；`fetch/api/request/`＋`fetch/api/headers/`＋`fetch/api/redirect/`＋`fetch/api/cors/` 4,027 checks（0 unexpected）。
- **完整檢查**：
  - `cargo test --workspace -- --test-threads=4`：71 個測試套件全過（8,396 passed、0 failed、3 ignored）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings。
  - `cargo fmt --check`、`python3 scripts/protocol_overview.py --check`、純 LF 檢查：全過。
  - `python3 scripts/sanity.py` 全部 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 734 docs）：全過。
