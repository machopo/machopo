# RFC 0147 的進度：跨 process 的 script 和生命週期（遠端 window、`postMessage`、`MessagePort`、`load` 接力）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-01。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 遠端 window 和 proxy 的鏡像：fork 綁 remote context 和 release；`dom::RemoteWindow`；遠端的 WindowProxy；Browser 的 proxy 補成整棵樹的鏡像；`contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名、`closed` | 還沒開始 | |
| 2. `load` 的接力：`RemoteFrameLoading`、父頁面的 `load` 等遠端的子孫、`<iframe onload>`；拿掉 headless 的過渡等待 | 還沒開始 | |
| 3. `postMessage` 和導覽：`RouteMessageEvent`、`PostMessageEvent`、來源 proxy 按需補；遠端的 `location`、具名的導覽 | 還沒開始 | |
| 4. 跨網站彈出視窗的 `opener`：Browser 記 opener、main frame 的 proxy、opener 的鏈、`close()`、`closed`、`focus()` | 還沒開始 | |
| 5. 跨 renderer 的 `MessagePort`：port router（開始前再確認一次） | 還沒開始 | |
| 6. 收尾：WPT、文件、限制 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 排程之前（2026-12-01，Linux，Fedora 45，x86_64）

- remote context 的身分互換用暫時的綁定實測過（`details.md` 的「remote context 的驗證」）；綁定和測試都還原了。
- 還沒驗證的：舊文件在 `pagehide` 送的訊息和來源 frame 已經拿掉時的行為（第 4 條的理由是從程式的結構推的）；router 每則訊息兩次 IPC 的延遲。
