# RFC 0238 的進度：CSP 的底座

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. parser 和比對搬到 `site`、補完整；`frame-ancestors` 改用它 | 完成 | 2026-12-18 |
| 2. policy 帶著走（policy 容器、commit 和 worker、繼承、renderer 存起來） | 還沒開始 | |
| 3. `<meta>`、Report-Only、`img-src`、違規的三個出口；收 WPT | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 段：parser 和比對（2026-12-18，Linux x86_64，Fedora 45）

- **做了什麼**：`net` 私有的 `csp` 模組刪掉，parser、型別和比對在 `crates/site/src/csp.rs`（照 Chromium 的 network service 的 `content_security_policy.cc`、`csp_source.cc`、`csp_source_list.cc`、`csp_context.cc`）；`net` 的 `frame_ancestors.rs` 改用它。renderer 還沒有用到，頁面看得到的行為只有下面「`frame-ancestors` 變了的」那幾條。
- **新的測試**：`site` 的 `csp::tests` 27 個：policy 和 directive 的切分、不認得的和重複的、值裡不是可印 ASCII 的、report-only 和 `<meta>` 不收的、fallback 的鏈、誰管一個 directive、`'none'`、`'self'`、`*`、關鍵字、nonce、hash、每一條解析的訊息、寫回文字；Chromium 的 `csp_source_unittest.cc` 的 `AllowScheme`、`AllowHost`、`AllowPort`、`UpgradeRequests`、`BasicMatching`、`AllowPath`、`RedirectMatching`、`CustomScheme` 照搬。原本 `net::csp` 的測試搬過來。`frame_ancestors.rs` 的 9 個測試不改就過，另外加了「帶 path 的來源不合任何祖先」。
- **`frame-ancestors` 變了的**（都是邊緣，WPT 的兩個目錄結果不變）：
  - 一個回應有 enforce 和 report-only 兩種 header 時，訊息的順序是先 enforce 的（原本照 header 出現的順序）。
  - `'self'` 是回應的 URL 的 scheme、host、port（原本是 `url.origin()`）；導覽的回應是 `http`／`https` 的，兩者一樣。
  - `*` 也收 `ws`／`wss` 和 policy 自己的 scheme（原本只收 `http`／`https`）；祖先的 origin 不會是 `ws`／`wss`，自己的 scheme 是 `http`／`https`，所以結果一樣。
  - 來源的 path 裡不是 UTF-8 的 percent escape，一個 byte 解成一個字元（原本換成 U+FFFD）；只影響訊息裡寫出來的來源。
- **和盤點不一樣的**：RFC 0237 的盤點把 IPv6 的 host 列成缺的，規範的文法和 Chromium 的 `ParseHost` 都沒有，更正了；RFC 的草稿說「第 1 段照 Blink 的 `csp_source.cc` 逐條對」，讀了之後 Chromium 的兩份比對在邊緣不一樣，選 network service 那一份（RFC 的「parser 和比對」）。
- **mutation test**（`mutants-1.toml`，74 條）：71 條第一次就抓到。沒抓到的 3 條補了測試之後抓到：
  - 只有 `'self'` 的清單寫回文字變成 `'none'`：寫回文字的測試沒有只有 `'self'` 的。
  - `wss` 沒有預設的 port：沒有帶 host 的 `wss` 的來源不寫 port 的案例（Chromium 的 `csp_source_unittest.cc` 裡允許的 `wss` 來源都只有 scheme）。
  - 祖先當成轉過址的去比（不看 path）：沒有帶 path 的來源的案例。
  - 沒有等價的，也沒有編不過的。跑完檔案都還原了（`target/mutate/originals/` 是空的）。
- **做的時候改掉的**：`port_matching` 原本照 Chromium 寫「兩邊有一邊沒寫 port 而且 scheme 有預設的 port」才比預設的 port；兩邊都寫了時走到這裡一定不相等，那個條件是多的，拿掉了（`port_matching` 的表的測試不變）。
- **跑過的**：
  - `cargo test -p site`：56 加 17 個過；`cargo test -p net`：232 加 245 個過；`cargo test -p browser --test it navigation::`：185 個過；`cargo test -p shell --test it frame_ancestors`：1 個過。
  - `python3 scripts/test.py wpt x-frame-options/ content-security-policy/frame-ancestors/`：40 個測試，沒有非預期的結果。
  - `sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs` 都過。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 過；`cargo test --workspace --no-fail-fast`：71 個 binary，8300 個過、0 個失敗、2 個 ignored。
- **不穩定的測試**（和這一段無關）：第一次跑 `cargo test --workspace` 時 `shell` 的 `clear_site_data::clear_site_data_wildcard_clears_all_storage_and_live_renderer_caches_multi_process` 失敗一次（第二次打開同一個 profile 的資料夾時 `profile opens: InUse`，占用的是測試自己的 process）；不中斷地重跑整個 workspace 時過。是 `docs/test-gaps.md` 已經記著的那一項（重開 profile 的資料夾時鎖還沒放掉），這一段沒有動 profile 和 storage；在那一項補了這次的日期。
