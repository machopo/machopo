# RFC 0141 的進度：`Cross-Origin-Opener-Policy` 和換 `BrowsingInstance`

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。Linux（Fedora 45，x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 解析（`sfv`）、記住每份最上層文件的 COOP（包括彈出視窗的繼承）、判斷要不要換（Chromium 的表、redirect 的每一步、帶 sandbox 旗標的彈出視窗擋下） | 做完 | 2026-11-30 |
| 2. 換 `BrowsingInstance`（新的 `SiteInstance` 和 renderer、斷開 `opener`、清名字）、Browser 發起的跨網站導覽的換、WPT 和情境 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 解析：四種 token、參數不看、其他的和好幾個 header 是沒有、`-Report-Only` 不讀；只有 secure context 的回應有 | `cargo test -p net --lib cross_origin_opener_policy` |
| Chromium 的表的每一格（同 origin、不同 origin、從初始的空白文件與否）；opaque 的 origin 和誰都不同；redirect 的每一步和前一步比、有一步要換整次就換；彈出視窗的初始文件的 COOP；帶 sandbox 旗標的擋下 | `cargo test -p browser --lib cross_origin_opener_policy` |
| 節點的 COOP 照 commit 的那一份、還在 commit 的不算、renderer 不在了是沒有、彈出視窗的初始文件帶著給它的 | `cargo test -p browser --lib frame_tree::tests::a_documents_opener_policy_is_as_it_committed` |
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
