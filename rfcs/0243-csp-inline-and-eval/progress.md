# RFC 0243 的進度：CSP 的 inline 和 `eval`

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. inline 的 `<script>` 和 `<style>`：`site::csp` 的 inline 檢查和 hash、`dom` 的入口、違規的新欄位；`nonce` 的 slot、nonceable、隱藏 | 還沒開始 | |
| 2. 屬性和 `javascript:`：事件屬性、`style` 屬性、`javascript:` URL、`'unsafe-hashes'` | 還沒開始 | |
| 3. `eval` 和 wasm：V8 的兩個 callback、字串的 timer，文件和 worker | 還沒開始 | |
| 4. `base-uri`；收 WPT；收尾 | 還沒開始 | |

## 驗收

照 `README.md` 的「動機」的六個目標，各步做完時填。

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。
