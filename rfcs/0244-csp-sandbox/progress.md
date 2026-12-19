# RFC 0244 的進度：CSP `sandbox` directive

開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：核心解析、文件導覽合併、頂層 Opaque 鎖與 COOP 聯動 | 已完成 | 2026-12-19 |
| 第 2 階段：Worker CSP `sandbox`、頂層導覽邊角與全套 WPT 收斂 | 未開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `site::sandbox` 型別與 `Policy::parse` 解析 `Directive::Sandbox`、無效 token 錯誤與多 policy 聯集 | `cargo test -p site sandbox` |
| `protocol::sandbox` re-export 與 `MaxWireLen` 編解碼驗證 | `cargo test -p protocol sandbox`、`cargo test -p protocol bounded::tests::primitive_and_external_wire_bounds_match_ipc_codec` |
| `SiteInfo::of_document` 頂層 sandboxed opaque 獨立鎖與 built-in `about:` 例外 | `cargo test -p browser --lib site_info::` |
| 頂層／子 frame `CSP: sandbox` 合併、不寫回 `pending_sandbox`、`kept_site` 重載翻轉、`about:srcdoc`/`data:`/`blob:`/`about:blank` 歷史繼承與 COOP 聯動 | `cargo test -p browser --test it content_security_policy::csp_sandbox_` |
| 跨行程 `postMessage(..., "/")` 與 `target_origin: Some("null")` 三端拒絕 | `cargo test -p dom_js --test it remote_message::opaque_origin_remote_post_message_never_matches_slash_or_null`、`cargo test -p browser --lib route_message_event_refuses_null_target_origin_for_opaque_target` |
| DevTools `Log.entryAdded` 無效 `sandbox` token 與主／子框 `Page.frameNavigated` `securityOrigin: "://"` | `cargo test -p shell --test it devtools_log::csp_sandbox_invalid_token_is_logged_and_frame_navigated_reports_opaque_origin` |
| 既有 3 支 COOP＋CSP sandbox WPT 全過（移除 3 份 `.ini`）與 `html/browsers/sandboxing/` 零退步 | `python3 scripts/test.py wpt html/cross-origin-opener-policy/coop-csp-sandbox.https.html html/cross-origin-opener-policy/coop-csp-sandbox-navigate.https.html html/cross-origin-opener-policy/coop-navigate-same-origin-csp-sandbox.html`、`python3 scripts/test.py wpt html/browsers/sandboxing/` |

## 做過的檢查

### 第 1 階段（2026-12-19，Windows 11）

- **實作期間修正的設計與發現**：
  - 實測 WPT `coop-navigate-same-origin-csp-sandbox.html`、`coop-csp-sandbox.https.html` 與 `coop-csp-sandbox-navigate.https.html` 確認：HTML §7.5.6／Chromium `EnforceCOOP` 的 `refuses_sandboxed` 僅檢查瀏覽脈絡自身的 popup creation 沙箱（`creation_sandbox`，合併回應 CSP 前的 `pending_sandbox`），回應自身同時帶 `COOP: same-origin` 與 `CSP: sandbox` 時不應拒絕自己，而是以 opaque origin 觸發跨源 BCG 切換，並於其開啟未逃逸子 popup 時將沙箱寫入子 popup 的 `pending_sandbox` 從而拒絕子 popup 的 COOP 頁面。修正 `crates/browser/src/web_contents.rs` 並同步更新 `README.md` 後，3 支 COOP WPT（5/5 subtests）全數轉綠並移除對應 3 份 `.ini`。
  - 端對端 DevTools 測試驗證了頂層 `CSP: sandbox` 的獨立 opaque `SiteInfo` 行為：當頂層頁為 opaque 鎖時，同站未 sandbox 的子 `<iframe src="/child">` 會因 `SiteInfo` 不同而自然拆入獨立 OOPIF renderer（獨立 DevTools target）。
- **Mutation test（`rfcs/0244-csp-sandbox/mutants-stage1.toml`）**：**20/20 全數抓到（0 漏網）**；初跑第 3 條（`sandbox_flags_of` 不做聯集）漏網，因測試中第二份 policy 嚴格包含第一份，已補強為互斥旗標並加不含 `sandbox` 的第三份 policy 後複跑全數抓到，涵蓋 `site::csp`（4 項）、`browser::site_info`（3 項）、`browser::web_contents`（8 項）、`dom_api::message`（2 項）、`dom_js::engine`（1 項）與 `renderer::documents`（2 項）。
- **WPT**：
  - 3 支 COOP＋CSP sandbox WPT（`coop-csp-sandbox.https.html`、`coop-csp-sandbox-navigate.https.html`、`coop-navigate-same-origin-csp-sandbox.html`）：5/5 subtests 通過、0 unexpected（已刪除 3 份 `.ini`）。
  - `html/browsers/sandboxing/`：44/44 expected、0 unexpected。
- **全 workspace 測試與靜態檢查**：
  - `cargo test --workspace -- --test-threads=4`：全數通過（0 failed）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`（全部 8 項：`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）皆通過，修改與新增檔案全數為純 LF。
