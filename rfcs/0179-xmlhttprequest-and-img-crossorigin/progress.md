# RFC 0179 的進度：`XMLHttpRequest` 與 `<img crossorigin>`

- 開始日期：2026-12-09
- 完成日期：2026-12-09（Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`<img crossorigin>`（CORS 載入、`ImageCacheKey`、per-request `origin_clean`、`relevant-mutations`） | 已完成 | 2026-12-09 |
| 第 2 段：非同步 `XMLHttpRequest`（`Window`／`DedicatedWorker`／`SharedWorker`） | 已完成 | 2026-12-09 |
| 第 3 段：同步 `XMLHttpRequest`、Basic Auth、`about:demo`／情境與收尾 | 已完成 | 2026-12-09 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `<img crossorigin>` | `ScriptCors::from_attribute` / `as_keyword`、`relevant-mutations` 規範狀態去重、`ImageCacheKey { url, cors, origin }`（含 opaque `origin_document` 與同站跨源隔離）、per-request `origin_clean`、併發 `no-cors`/`cors` 回報配對與 `loading="lazy"` `resuming` 重設 | `cargo test -p dom --test it images::` |
| `<img crossorigin>` | 響應式 `srcset` 候選快取查找遵循元素自身的 `crossorigin` 狀態 | `cargo test -p dom_api --test it images::` |
| `<img crossorigin>` | 端對端跨源 `anonymous`／`use-credentials` 載入、`Sec-Fetch-Mode: cors`、`Origin`、cookie 攜帶／省略、`<canvas>` `getImageData` taint 隔離、同站跨源 iframe 快取隔離、跨源 redirect 與 CORP 互動 | `cargo test -p shell --test it images::img_crossorigin_cors_headers_and_canvas_taint` |
| 網路與 Basic Auth | HTTP/1.x 自訂／空 `statusText`、`use_cors_preflight` 強制 `OPTIONS`、`send("")` `Content-Length: 0`、同源 `401 Basic` challenge-response 單次重試（含 `percent_decode`、多 scheme `WWW-Authenticate` 解析、作者 `Authorization` 優先且 401 不覆寫、`CredentialsMode::Omit` 與跨源 CORS 不重試、URL userinfo 剝除、RFC 4648 `encode_base64` padding） | `cargo test -p net --test it` |
| XML 解析與序列化 | XML 宣告 `encoding` 擷取、單趟 XML 1.0 well-formedness 前檢查與 `XMLDocument` 介面標記、精簡 XML serializer | `cargo test -p html --test it xml::` |
| 非同步與同步 `XMLHttpRequest` | `Window`／`DedicatedWorker`／`SharedWorker` 端對端非同步串流（`ipc::data_pipe`、UTF-8 跨 chunk／BOM、中途 `abort()`、`loadstart` 內 `abort()`、各式 `send()` body 與 charset 覆寫、CORS／`xhr.upload` preflight、`timeout` 動態重排、`overrideMimeType`、`responseType` 與 `JsEdge` 快取、HTML/XML `responseXML`、`data:`/`blob:`/revoked `blob:`、worker `onerror` 重入、GC keep-alive）；`Window` 同步載入（`FetchResourceSync` 自動跟隨 redirect、事件順序 `[1, 4, load, loadend]`、忽略 upload listener preflight、非零 `timeout`/`responseType` 擲 `InvalidAccessError`、`withCredentials` 可寫、錯誤擲 `NetworkError`、revoked `blob:`、DevTools `"XHR"`／`redirectResponse`／`getResponseBody`）；worker 同步載入（`json`/`arraybuffer`/`blob`、忽略 `"document"`、`timeout` 擲 `TimeoutError`、併發 `>512 KiB` 非同步串流保留 `WorkerTask::XhrBody`、`terminate()` 乾淨退出）；sync/async Basic Auth 與跨源不重試 | `cargo test -p shell --test it xhr::` |
| 示範與情境 | `about:demo` 的 `#xhr-demo`（非同步／同步 `data:` XHR）與 `tests/scenarios/pages/xhr.html`（真實 HTTP async XHR、main-thread sync XHR、worker sync XHR、`<img crossorigin="anonymous">` canvas readback） | `python scripts/test.py scenarios xhr` |
| WPT 納管與收斂 | `tests/wpt/include.txt` 整目錄納管 `xhr/`（取代 `xhr/formdata/`）與 `referrer-policy/4K/`、`referrer-policy/4K-1/`、`referrer-policy/4K+1/`，並收斂既有受影響 `.ini` | `python scripts/test.py wpt xhr/ referrer-policy/4K/ referrer-policy/4K-1/ referrer-policy/4K+1/` |

## 做過的檢查

- **第 1 段（2026-12-09，Windows 11，commit `5787b184`；`1A`/`2A`/`3A`）**：
  - 定向測試：`cargo test -p dom -p dom_api -p shell --test it -- images`（`dom` 32/32、`dom_api` 9/9、`shell` 12/12）。
  - WPT：刪除 5 份全綠 `.ini` 並精簡 `element-{img,picture}.https.sub.html.ini`（24 項 `UNEXPECTED-PASS`），重跑受影響 12 份測試 9,779/9,779 checks、0 unexpected；未納管 `referrer-policy/{4K,4K-1,4K+1}` 由 276/324 升至 288/324（全數 `img-tag` 通過）。
  - Mutation test（`stage1-mutate.toml`，已移除）：**14/14 caught**（`dom` 11、`dom_api` 1、`shell` 2）。
  - 全域檢查：`fmt`、`clippy --workspace --all-targets -- -D warnings`、7 項 `scripts/sanity.py` 全過；`cargo test --workspace` 63 suites 合計 6,622 passed、0 failed、2 ignored（`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 初次高負載 10.65s 逾時，單跑 `shell --test it` 928/928 全過）。
- **第 2 段（2026-12-09，Windows 11，commit `52218ce5`；`2-1A`–`2-4A`）**：
  - 定向測試：`net --test it` 193/193、`html --test it xml::` 8/8、`dom_api --lib` 53/53、`shell --test it xhr::` 10/10。
  - 抓出並修正：`worker_thread.rs` `fetches.borrow_mut()` 跨 `onerror` 回呼的 `RefCell` 重入 panic、`http.rs` 明確空 body 漏送 `Content-Length: 0`、以及 6 項非同步 WPT 邊界（`blob` fallback `"text/xml"`、`overrideMimeType` 未知 charset 停在 UTF-8、`send(URLSearchParams)` charset 覆寫、`responseType == ""` XML `responseText` sniffing、`send(SharedArrayBuffer)` 擲 `TypeError`、`is_fully_active` 與 `abort()` 內重入 `open()` 事件順序）。
  - WPT：刪除 10 份、精簡 8 份既有 `.ini`（226 tests / 2,549 checks、0 unexpected）；`referrer-policy/{4K,4K-1,4K+1}` 達 324/324 全過；非同步 `xhr/` 約 282/309 檔通過（0 crashes）。
  - Mutation test（`stage2-mutate.toml`，已移除）：**17/17 caught**（首輪 16/17 抓出 `crates/html/tests/it/xml.rs` 缺少 `is_xml_document_interface` 斷言，補上後 `--only` 重測 1/1 caught）。
  - 全域檢查：更新 `dom_api/tests/it/table.rs` 與 `dom_wasm/tests/it/wit.rs` 快照；`fmt`、`clippy`、純 LF、7 項 `scripts/sanity.py` 全過；`cargo test --workspace` 63 suites 合計 6,638 passed、0 failed、2 ignored。
- **第 3 段（2026-12-09，Windows 11；`3-1A`/`3-2A`/`3-3A`）**：
  - 定向與情境測試：`net --test it` `load::basic_auth_401_challenge_retry_author_precedence_and_cors_block` 1/1、`shell --test it xhr::` 13/13（0.76s）、`python scripts/test.py scenarios xhr` 1/1（`0 failed`）。
  - 抓出並修正：
    - 依 WPT `xhr/access-control-preflight-credential-{async,sync}.htm` 與 Fetch §4.5，移除原置於 `Cors::start` 的初始跨源 URL userinfo 拒絕，改於 `crates/net/src/url_loader.rs` 剝除 userinfo 並將 `401 Basic` 自動重試嚴格限於同源 hop（`ResponseTainting::Basic`），跨源 `401` 原樣回傳且絕不送出 URL 憑證。
    - 查明 `navigator.any.js` 失敗實因 `hyper` 將 HTTP/1.1 request header 名稱一律送小寫（`user-agent` 而非 `User-Agent`），同步更正 `docs/limitations.md`。
    - 將 `crates/net` 的 Base64 編碼改為精簡 RFC 4648 `encode_base64` 並移除 `crates/net/Cargo.toml` 的 `base64` 相依邊，維持 `Cargo.lock` 零變動。
    - 將 `worker_thread.rs` 的 `SyncLoad::Done` 改為 `Box<LoadResult>` 消除 `clippy::large_enum_variant`。
  - WPT 納管與收斂：
    - 首輪既有 23 份受影響測項測得 224 項 `UNEXPECTED-PASS`（13 檔，0 `UNEXPECTED-FAIL`）；解除停用 4 份原因缺 XHR 而停用的 `.ini`（`workers/semantics/xhr/{004,006}.html`、`workers/semantics/encodings/004.html`、`dom/abort/crashtests/timeout-close.html`）並全數通過。合計本段刪除 **15 份**、精簡 **3 份**既有 `.ini`（全案三階段共刪除 **30 份**既有 `.ini`）。
    - `tests/wpt/include.txt` 以 `xhr/` 取代 `xhr/formdata/`（434 tests：3 份因 `javascript:` iframe 或移除 iframe 靜默取消而標 `disabled`，33 份既有非 XHR 差異附註理由 `.ini`，1 份 `xhr/xhr-timeout-longtask.any.js` 因主執行緒忙等 200 ms 期間 32 路負載下 `delay.py?ms=100` 偶爾晚於 renderer 端 150 ms `NativeAction::XhrTimeout` 計時器抵達而標為 known intermittent `[PASS, FAIL]`）並納入 `referrer-policy/{4K,4K-1,4K+1}`（**324/324 全綠，零 `.ini`**）。清潔重跑 775 tests / 5,693 checks（4,918 subtests）：0 crashes、5,689 expected（3 known intermittents）、3 skipped、1 unexpected（即上述 `xhr-timeout-longtask.any.html`，已補 `.ini` 並單獨重跑驗證格式）。
  - Mutation test（`stage3-mutate.toml`，已移除；確認 `target/mutate/originals` 不存在）：**15/15 caught**（`net` 7：`url_loader_allows_cross_origin_basic_auth_retry`、`url_loader_retries_basic_auth_without_credentials`、`url_loader_overrides_author_authorization_on_401`、`url_loader_retries_non_basic_challenge`、`url_loader_skips_strip_credentials`、`url_loader_basic_scheme_ignores_expect_scheme`、`url_loader_encode_base64_wrong_pad`；`dom_api` 5：`xhr_sync_allows_window_timeout_setter`、`xhr_sync_allows_window_response_type_setter`、`xhr_sync_allows_open_with_timeout_or_rt`、`xhr_sync_enables_upload_listener_preflight`、`xhr_sync_skips_throwing_error`；`renderer` 3：`worker_sync_load_maps_timeout_to_network_error`、`worker_sync_load_drops_other_browser_tasks`、`documents_fetch_sync_skips_revoked_blob_check`）。過程中 `worker_sync_load_drops_other_browser_tasks` 初次漏檢，補強 `sync_xhr_worker_types_timeout_and_concurrent_async`（於 `onprogress` 內 `setTimeout(..., 0)` 待 `pipe.watch` 掛載後對 `9 + 600 KiB` 超過 512 KiB `BODY_PIPE_CAPACITY` 的串流發起同步 XHR 觸發 backpressure）後成功攔截。**三階段合計 46/46 caught**。
  - 全域驗證：`cargo fmt --check`、純 LF（0 CRLF）、`Cargo.lock` 零變動、`cargo clippy --workspace --all-targets -- -D warnings`（0 warnings）、全部 7 項 `scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`：`582 docs`）全數通過；`cargo test --workspace --no-fail-fast` **63 suites，6,642 passed，0 failed，2 ignored**（一次全綠）。
  - **Merge 後待辦**：
    - 因新增 `GcObject` 型別（`dom::XhrData`、`dom::XhrUploadData`），merge 回 `main` 後需於 GitHub Actions 手動觸發 **`gc.yml`**。
    - 整份 RFC merge 回 `main` 後執行 `cargo clean` 清理 `target/` 殘留輸出。
