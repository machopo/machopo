# RFC 0141 的進度：`Cross-Origin-Opener-Policy` 和換 `BrowsingInstance`

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。完成：2026-11-30，Linux（Fedora 45，x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 解析（`sfv`）、記住每份最上層文件的 COOP（包括彈出視窗的繼承）、判斷要不要換（Chromium 的表、redirect 的每一步、帶 sandbox 旗標的彈出視窗擋下） | 做完 | 2026-11-30 |
| 2. 換 `BrowsingInstance`（新的 `SiteInstance` 和 renderer、斷開 `opener`、清名字）、Browser 發起的跨網站導覽的換、WPT | 做完 | 2026-11-30 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 解析 | 四種 token、參數不看、其他的和好幾個 header 是沒有、`-Report-Only` 不讀；只有 secure context 的回應有 | `cargo test -p net --lib cross_origin_opener_policy` |
| 判斷 | Chromium 的表的每一格（同 origin、不同 origin、從初始的空白文件與否）；opaque 的 origin 和誰都不同；redirect 的每一步和前一步比、有一步要換整次就換；錯誤頁當成 `unsafe-none`、opaque 的 origin；彈出視窗的初始文件的 COOP；帶 sandbox 旗標的擋下；`same-origin` 頁面裡別的 origin 的文件開的視窗沒有 opener | `cargo test -p browser --lib cross_origin_opener_policy` |
| 記住 | 節點的 COOP 照 commit 的那一份、還在 commit 的不算、renderer 不在了是沒有、彈出視窗的初始文件帶著給它的；blob URL 帶著做出它的文件的 COOP（撤銷了也是） | `cargo test -p browser --lib frame_tree::tests::a_documents_opener_policy_is_as_it_committed`、`cargo test -p net --lib blob::tests::a_urls_opener_policy_is_its_makers` |
| 端對端（Browser） | 最上層文件有回應的 COOP；彈出視窗繼承；sandbox 的彈出視窗在文件和 redirect 被擋下（`CoopSandboxedIframeCannotNavigateToCoopPage`），沒有 COOP 的照樣 commit；`same-origin` 頁面裡別的 origin 的 iframe 開的視窗沒有 opener、沒有名字 | `cargo test -p browser --test it cross_origin_opener_policy::` |
| 換 `BrowsingInstance` | COOP 要求時是新的 `BrowsingInstance` 和 renderer、名字清掉；`same-origin-allow-popups` 的彈出視窗第一次導覽到沒有 COOP 的頁面時留著；錯誤頁和 redirect 的一步會換；Browser 發起的跨網站導覽換、名字留著，同網站的、重新整理、上一頁、新分頁的第一次、錯誤頁、`data:` 不換；blob URL 的文件帶著做出它的文件（和它同 origin 的 iframe）的 COOP、不換 | `cargo test -p browser --test it cross_origin_opener_policy::`；頁面自己導覽回同網站時重新加入共用的 renderer：`multi_local_root::shared_process_hidden_tab_load_and_rejoin_*`；`about:blank` 不算跨網站：`process_swap::` |
| renderer 那一側 | 對方的 `closed`、`opener`、名字，和 WPT 的其他部分 | `python3 scripts/test.py wpt html/cross-origin-opener-policy/`（跑得起來的通過；其他的照 `.ini` 寫的原因是預期的失敗；`reporting/` 停用）。`docs/test-gaps.md` 記著它守得不完整 |

## 做過的檢查

- **新的測試**：`net` 的 `cross_origin_opener_policy`（6 個）和 `blob::tests::a_urls_opener_policy_is_its_makers`；`browser` 的 `cross_origin_opener_policy` 單元測試（9 個）、`frame_tree::tests::a_documents_opener_policy_is_as_it_committed`、`cross_origin_opener_policy::` 整合測試（6 個）。整合測試自己送 `CreateNewWindow`，renderer 沒有彈出視窗的 page，所以彈出視窗要換到自己的 renderer（跨網站的 `localhost`，或換 `BrowsingInstance`）才 commit 得了；`localhost` 和 `127.0.0.1` 都是 secure context。
- **mutation test**：`mutants-1.toml`（18 條）、`mutants-2.toml`（19 條），全部抓到。第一段第一次有一條沒抓到（「每一步和導覽開始時比，不和前一步比」：原本的 redirect 測試兩種比法結果一樣），補了 `same-origin-allow-popups` 的彈出視窗經過 b 的 `unsafe-none` 頁面、到 b 的 `same-origin-allow-popups` 頁面那一個；第二段有一條第一次編不過（`status` 被 move），改寫之後抓到。
- **找到的**：
  - Chromium 的表和 HTML 差一格（`noopener-allow-popups` 到 `unsafe-none`、不是從初始的空白文件時，HTML 換、Chromium 不換），照 Chromium。
  - WPT 找到三件原本沒做的，照 Chromium 補上：`same-origin` 頁面裡別的 origin 的 frame 開的視窗沒有 opener、沒有名字（`CoopSuppressOpener`，`iframe-popup-same-origin-to-*`）；redirect 時也擋 sandbox 的彈出視窗（`OnRequestRedirected` 也呼叫 `SanitizeResponse`，`coop-sandbox-redirects-cuts-opener`）；blob URL 的文件帶著做出它的文件的 COOP（blob URL 的 policy container，`blob-popup`）。
  - Browser 發起到 `about:blank` 的導覽一開始被當成跨網站（`process_swap` 的兩個測試抓到）；照 Chromium 的 `IsSameSite`，沒有網站的文件和任何網站同網站。
  - `multi_local_root::shared_process_hidden_tab_load_and_rejoin_*` 原本用 Browser 發起的導覽從 `data:` 回到原本的網站、期望回到同一個 renderer，現在那會換 `BrowsingInstance`（Chrome 也是），改成頁面自己導覽回去（CDP 的 `Runtime.evaluate`）。
  - 整合測試一開始用 `visible_url()` 等 commit：Browser 發起的導覽一開始就顯示 pending 的網址，沒有等到；改成看 frame tree 的 commit 的網址。
  - WPT 的預期的失敗，每個 `.ini` 寫了原因（COEP 和 `crossOriginIsolated`、`BroadcastChannel`、CSP 的 `sandbox`、service worker、表單的 `submit()`、`document.write`、`javascript:` 網址的字串不取代文件、跨網站的彈出視窗沒有遠端 window、彈出視窗的初始 `about:blank` 的 window 不給第一份文件沿用、`test_driver.bless` 在沒有 testharness 的視窗丟例外）。兩個還沒查原因，記在 `.ini`：`navigate-to-aboutblank` 的一個變形、`header-parsing-failures` 的 carriage return。
  - 附近的 WPT（`html/browsers/`、`the-iframe-element/`、`FileAPI/`、`webstorage/`、`fetch/metadata/`）有 111 個不符預期的結果，第一段（沒有第二段的改動）跑出來一模一樣（同樣 65 個檔案、同樣的 subtest），不是這份造成的，沒有在這份處理。
- **跑過的檢查**（2026-11-30，Linux）：`cargo test --workspace`（5368 個通過、0 個失敗、1 個 ignored）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 numerics、docs、boundary、deps、unsafe、tests、spans、`test.py scenarios`（103 次、0 個失敗）、`test.py wpt html/cross-origin-opener-policy/` 和上面附近的目錄。
