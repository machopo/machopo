# RFC 0252 的進度：HSTS（`Strict-Transport-Security`）與 CORS Preflight Cache（`Access-Control-Max-Age`）

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. CORS Preflight Cache（`Access-Control-Max-Age`、三鍵網路分區、`LoadFlags` 與清除整合、WPT 納管與收斂） | ⬜ 待開始 | |
| 2. HSTS（`site::hsts`、SQLite 持久化、防 supercookie、合成 `307 Internal Redirect`、`ws:`→`wss:` 升級與收尾） | ⬜ 待開始 | |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |

## 做過的檢查

（尚無）
