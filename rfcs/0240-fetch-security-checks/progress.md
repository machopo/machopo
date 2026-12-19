# RFC 0240 的進度：Fetch 安全檢查補完（Bad Port、`nosniff` 與 MIME、Embedded Credentials、ORB 缺口）

- 開始日期：2026-12-19
- 完成日期：2026-12-19（Windows 11，Rust toolchain 見 `rust-toolchain.toml`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Bad Port、共用 `nosniff`／`Content-Type` 解析、子資源／導覽／Worker MIME 與 Embedded Credentials | 完成 | 2026-12-19 |
| 第 2 階段：ORB 缺口補齊與收尾 | 完成 | 2026-12-19 |

## 驗收

| 領域 | 測了什麼與怎麼驗證 |
| --- | --- |
| 共用 `site::mime`（`is_nosniff`、`split_header_values`、`parse_mime_type`、`extract_mime_type`、`is_javascript_mime_type`） | `cargo test -p site mime::`（涵蓋 WPT `x-content-type-options.json`、`content-types.json`、`script-content-types.json` 與切換 essence 清 charset 邊界）；淘汰 `net/src/mime.rs`、`net/src/orb.rs`、`renderer/src/loader.rs`、`dom_api/src/form_data.rs` 與 `dom_api/src/script.rs` 重複實作並讓 `Response.blob()`／`Request.blob()` 改走 Fetch §5.2 `extract_mime_type`＋`serialize()` |
| 全請求 Bad Port 與缺 `Content-Type` 嗅探收緊 | `cargo test -p net --test it load::bad_ports_are_blocked_on_initial_and_redirect_hops`、`load::missing_content_type_sniffs_navigations_only_without_nosniff`；WPT `fetch/api/request/request-bad-port.any.js` 清除 638 行 Windows `TIMEOUT`/`NOTRUN`、`fetch/api/basic/stream-response.any.js` 全過（僅留 `serviceworker` `ERROR`） |
| 子資源 `nosniff`、quirks CORS-same-origin、`is_css_type`、Worker MIME 與 Embedded Credentials | `cargo test -p dom_api subresource::`、`cargo test -p dom cssom::`、`cargo test -p renderer worker_thread::`、`cargo test -p browser render_process_host::`、`cargo test -p shell --test it workers::`；WPT 納管 `fetch/nosniff/`（全過）、`fetch/content-type/`（120/121，唯一預期失敗為上游 `content-type.py?single_header` 漏空白）、`fetch/security/`（`embedded-credentials` 6/6、`redirect-to-url-with-credentials` 7/7、`1xx-response` 4/4 全過；實驗性 `dangling-markup/` 以 `__dir__.ini` 停用）；解除 `stylesheet-cross-origin-redirect-quirks.sub.html` 停用並 4/4 全過；刪除 `style_type_html.html.ini`、`Worker_script_mimetype.htm.ini`、`importscripts_mime_local.any.js.ini` 並清空 `importscripts_mime.any.js.ini` 非 serviceworker 預期失敗 |
| ORB 缺口補齊（magic-byte sniffer、缺 CT／未知 MIME＋`nosniff`、non-ok、206、`font/*`、safelist 修正、`2-1B` 嚴格解析、`2-2A` 純 JSON 文件與 `fetch(no-cors)` 網路錯誤） | `cargo test -p net --lib orb::tests::`、`cargo test -p net --test it load::orb_blocks_fetch_and_subresource_gaps_and_preserves_unlabeled_images`；WPT 刪除 `fetch/orb/tentative/content-range.sub.any.js.ini`、`fetch/orb/tentative/img-mime-types-coverage.tentative.sub.html.ini` 與 `fetch/corb/response_block.tentative.https.html.ini`（三者皆 100% 通過），清空 `nosniff.sub.any.worker.html`、`status.sub.any.worker.html` 與 `known-mime-type.sub.any.worker.html` 4/5 預期失敗（僅剩 `text/plain` 需 JS parser）；對舊 CORB 放行 `application/dash+xml` 與早版草稿 `unknown-mime-type.sub.any.js`（上游 `text.ttf` 404 與空 CT 放行 JSON）留存最小 `.ini` |

## 做過的檢查（2026-12-19，Windows 11）

- **Mutation test**（`python3 scripts/test.py mutate`，共 **45 / 45 全部抓到**，兩份暫存 spec 均已移除）：
  - 第 1 階段（25 / 25）：`site::mime` 8 條、`net::url_loader` 5 條、`dom_api::subresource` 3 條、`dom::cssom` 1 條、`renderer::worker_thread` 3 條、`browser::render_process_host` 4 條、`dom_api::body` 1 條。首輪抓出 `site::mime::extract_mime_type` 漏測「切換不同 essence 後再次出現該新 essence 不得沿用舊 charset」（`["text/javascript;charset=windows-1252", "x/x", "x/x"]`），補上單元測試後全數抓到並還原原檔。
  - 第 2 階段（20 / 20）：`net::cors` 1 條、`net::url_loader` 2 條、`net::orb` 17 條（`applies`、non-ok、206 blocklisted、前置與後置 `nosniff`、JS MIME 豁免、`font/*`、`audio/mpegurl`、圖片／影音 magic-byte、MP4 `box_size`、WebM `DocType`、MP3 雙幀與 RFC 8259 JSON 文件檢查器），全數抓到並還原原檔。
- **WPT 驗證**（`python3 scripts/test.py wpt`）：
  - `fetch/orb/`＋`fetch/corb/`＋`fetch/nosniff/`＋`fetch/content-type/`＋`fetch/security/`：550 checks（487 subtests、63 tests，7 skipped），0 unexpected。
  - 第 1 階段修復與回歸集合（`request-bad-port`、`stream-response`、`stylesheet-cross-origin-redirect-quirks`、`style_type_html`、`Worker_script_mimetype`、`importscripts_mime`、`importscripts_mime_local` 與 3 支 blob worker 測試）：全數 0 unexpected。
  - `fetch/api/` 回歸檢查：`fetch/api/cors/`＋`fetch/api/basic/`＋`fetch/api/response/`＋`fetch/api/redirect/` 3,776 checks（0 unexpected，30 known intermittents；第 1 階段亦驗證 `fetch/api/request/` 與 `fetch/api/headers/` 0 unexpected）。
- **最終全量檢查**：
  - `cargo test --workspace -- --test-threads=4`：71 個測試套件全過（8,397 passed、0 failed、3 ignored）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings。
  - `cargo fmt --check`、`python3 scripts/protocol_overview.py --check`、純 LF 檢查：全過。
  - `python3 scripts/sanity.py` 全部 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 734 docs）：全過。
