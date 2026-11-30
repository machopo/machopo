# RFC 0141 的進度：`Cross-Origin-Opener-Policy` 和換 `BrowsingInstance`

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。Linux（Fedora 45，x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 解析（`sfv`）、記住每份最上層文件的 COOP（包括彈出視窗的繼承）、判斷要不要換（Chromium 的表、redirect 的每一步、帶 sandbox 旗標的彈出視窗擋下） | 做完 | 2026-11-30 |
| 2. 換 `BrowsingInstance`（新的 `SiteInstance` 和 renderer、斷開 `opener`、清名字）、Browser 發起的跨網站導覽的換、WPT | 做完 | 2026-11-30 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 解析：四種 token、參數不看、其他的和好幾個 header 是沒有、`-Report-Only` 不讀；只有 secure context 的回應有 | `cargo test -p net --lib cross_origin_opener_policy` |
| Chromium 的表的每一格（同 origin、不同 origin、從初始的空白文件與否）；opaque 的 origin 和誰都不同；redirect 的每一步和前一步比、有一步要換整次就換；彈出視窗的初始文件的 COOP；帶 sandbox 旗標的擋下 | `cargo test -p browser --lib cross_origin_opener_policy` |
| 節點的 COOP 照 commit 的那一份、還在 commit 的不算、renderer 不在了是沒有、彈出視窗的初始文件帶著給它的 | `cargo test -p browser --lib frame_tree::tests::a_documents_opener_policy_is_as_it_committed` |
| 換 `BrowsingInstance`：COOP 要求時是新的 `BrowsingInstance` 和 renderer、名字清掉；`same-origin-allow-popups` 的彈出視窗第一次導覽到沒有 COOP 的頁面時留著；錯誤頁和 redirect 的一步會換；Browser 發起的跨網站導覽換、名字留著，同網站的、重新整理、上一頁、新分頁的第一次、錯誤頁、`data:` 不換；`same-origin` 頁面裡別的 origin 的 frame 開的視窗沒有 opener、沒有名字；blob URL 的文件帶著做出它的文件的 COOP | `cargo test -p browser --test it cross_origin_opener_policy` |
| renderer 那一側（對方的 `closed`、`opener`、名字），和 WPT 的其他部分 | `python3 scripts/test.py wpt html/cross-origin-opener-policy/`（跑得起來的通過；其他的照 `.ini` 寫的原因是預期的失敗） |
| 端對端：最上層文件有回應的 COOP；彈出視窗繼承 opener 的最上層文件的（同 origin 時）；sandbox 的 iframe 開的彈出視窗導覽到有 COOP 的頁面時被擋下（`CoopSandboxedIframeCannotNavigateToCoopPage`），沒有的照樣 commit；沒有 sandbox 的彈出視窗不擋 | `cargo test -p browser --test it cross_origin_opener_policy` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第一段（2026-11-30，Linux）

- **新的測試**：
  - `net` 的 `cross_origin_opener_policy`（6 個）。
  - `browser` 的 `cross_origin_opener_policy`（8 個）、`frame_tree::tests::a_documents_opener_policy_is_as_it_committed`。
  - `browser` 的整合測試 `cross_origin_opener_policy::documents_and_popups_have_their_opener_policy_and_a_sandboxed_popup_none`。測試自己送 `CreateNewWindow`，renderer 沒有彈出視窗的 page，所以彈出視窗導覽到另一個網站（`localhost`），換到自己的 renderer 才 commit 得了；`localhost` 和 `127.0.0.1` 都是 secure context。
- **mutation test**（`mutants-1.toml`，18 條，全部抓到）：
  - 第一次跑有一條沒抓到：「每一步和導覽開始時的比，不和前一步比」（`self.current = policy` 拿掉）。原本的 redirect 測試兩種比法結果一樣；補了一個分得出來的：`same-origin-allow-popups` 的彈出視窗經過 b 的 `unsafe-none` 頁面、到 b 的 `same-origin-allow-popups` 頁面，和前一步比要換，和開始時比不換。
  - 判斷的結果（`requires_swap`）在這一段只有測試讀；`WebContents` 裡 redirect 每一步的比和 sandbox 時的強制換，第二段和換一起測（`mutants-2.toml`）。
- **找到的**：
  - Chromium 的表和 HTML 差一格（`noopener-allow-popups` 到 `unsafe-none`、不是從初始的空白文件時，HTML 換、Chromium 不換），照 Chromium，記在 RFC。
  - 整合測試一開始用 `visible_url()` 等 commit：Browser 發起的導覽一開始就顯示 pending 的網址，所以沒有等到。改成看 frame tree 的 commit 的網址。
- **跑過的檢查**：`cargo test -p net -p browser -p protocol`（`browser` 72 + 整合 265、`net` 154 + 178、`protocol` 26 + 15，全過）、`cargo clippy -p net -p browser -p protocol --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs。整個 workspace 的測試在第二段做完時跑。

### 第二段（2026-11-30，Linux）

- **做的**：照 RFC 換 `BrowsingInstance`（COOP 的、Browser 發起的跨網站導覽的），錯誤頁當成 `unsafe-none`、opaque 的 origin 比（Chromium 的 `ComputePoliciesToCommitForError`）。
- **WPT 找到的、原本沒做的**（都照 Chromium 補上，RFC 的「詳細設計」改了）：
  - `same-origin` 頁面裡別的 origin 的 frame 開的視窗一律沒有 opener、沒有名字（HTML 的 rules for choosing a navigable，Chromium 的 `CoopSuppressOpener`）：`iframe-popup-same-origin-to-*` 期望的。
  - 帶 sandbox 旗標的彈出視窗經過有 COOP 的 redirect 也擋下（Chromium 在 `OnRequestRedirected` 也呼叫 `SanitizeResponse`）：`coop-sandbox-redirects-cuts-opener`。
  - blob URL 的文件帶著做出它的文件的 COOP（Chromium 的 blob URL 的 policy container）：loader 表記著每份文件的 COOP，`RegisterBlobUrl` 交給 `net` 的 blob 表。`blob-popup` 原本因為換了 `BrowsingInstance` 而失去 opener；補上之後 opener 留著，剩下的失敗是彈出視窗的初始 window 不沿用（下面）。
  - Browser 發起到 `about:blank` 的導覽不算跨網站（Chromium 的 `IsSameSite` 把 `about:blank` 當成和任何網站同網站）：`process_swap` 的兩個測試抓到的。
- **改了的測試**：`multi_local_root::shared_process_hidden_tab_load_and_rejoin_*` 原本用 Browser 發起的導覽從 `data:` 回到原本的網站、期望回到同一個 renderer；現在那是跨網站的 Browser 發起的導覽、換 `BrowsingInstance`（Chrome 也是），改成頁面自己導覽回去（CDP 的 `Runtime.evaluate`），照樣測重新加入共用的 renderer。
- **新的測試**：`browser` 的 `cross_origin_opener_policy::` 整合測試加到 6 個；`cross_origin_opener_policy` 單元測試 9 個；`net` 的 `blob::tests::a_urls_opener_policy_is_its_makers`。
- **mutation test**（`mutants-2.toml`，19 條，全部抓到）：一條第一次編不過（`status` 被 move），改寫之後抓到。
- **WPT**：`html/cross-origin-opener-policy/` 加進清單，`reporting/` 停用（沒有 Reporting API）；預期的失敗每個 `.ini` 寫了原因：COEP 和 `crossOriginIsolated`、`BroadcastChannel`、CSP 的 `sandbox`、service worker、表單的 `submit()`、`document.write`、`javascript:` 網址的字串不取代文件、跨網站的彈出視窗沒有遠端 window、彈出視窗的初始 `about:blank` 的 window 不給第一份文件沿用（`docs/limitations.md` 新的一條）、`test_driver.bless` 在沒有 testharness 的視窗丟例外。兩個還沒查原因，記在 `.ini`：`navigate-to-aboutblank` 的一個變形、`header-parsing-failures` 的 carriage return。
- **附近的 WPT**（`html/browsers/`、`the-iframe-element/`、`FileAPI/`、`webstorage/`、`fetch/metadata/`）：有 111 個不符預期的結果，但第一段（沒有第二段的改動）跑出來的一模一樣（同樣 65 個檔案、同樣的 subtest），不是這一段造成的；看起來是 `main` 上合進 `window.open` 之後就有的，沒有在這份處理。
- **跑過的檢查**：`cargo test --workspace`（5368 個通過、0 個失敗、1 個 ignored）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的各項、`test.py scenarios`（103 次、0 個失敗）、`test.py wpt html/cross-origin-opener-policy/`。
