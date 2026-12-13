# RFC 0211 的進度：請求的結果和預算

開始日期：2026-12-14

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：送的結果 | 完成 | 2026-12-14 |
| 第 2a 段：型別、編號、模型和同步呼叫 | 還沒開始 | |
| 第 2b 段：renderer 非同步等的 | 還沒開始 | |
| 第 2c 段：Browser 等 renderer 的 | 還沒開始 | |
| 第 3 段：期限和沒有回應 | 還沒開始 | |
| 第 4 段：預算表 | 還沒開始 | |

## 第 1 段：送的結果

### 做了什麼

- `ipc`：帶管道的訊息在開管道時才發現通道已經結束的，照實回 `SendError::Gone`（原本報成 `Refused`）。
- `protocol`：`send_over(_in_lane)` 回 `Result<(), SendError>`，`SendError { Gone, Refused }`；`Refused` 照舊記一行 error，不再回 `Ok(())`。`BrowserSender`、`RendererSender`、`CompositorSender`、`CompositorFrameSinkSender` 都回 `SendError`，`--single-process` 的 `Way::Local` 只回 `Gone`；拿掉 `BrowserGone`、`ChannelGone`、`CompositorGone`、`VizGone`（`RendererGone` 留給 scheduler 自己的 `post`）。
- 讀送的結果的地方：暫時把四個 sender 的 `send` 換成不是 `Result`、每個方法都標 `#[deprecated]` 的型別，`cargo check --workspace --all-targets --keep-going` 列出每一個讀結果的地方（`let _` 照樣編得過，不列），共 58 處，其中 46 處在測試裡（`unwrap`、比對結果），正式程式 12 處：
  - Browser 的包裝 5 處（`RendererHandle::send`、`send_process`、`send_input_event`，`RenderProcessHost::send_process`、`send_to_root`）：`Gone` 和 `Refused` 分開記，不再都說「renderer is gone」。被拒的輸入事件等不到 ack，和 renderer 不回答一樣，由第 3 段的期限處理。
  - compositor 1 處：`LayerTreeFrameSink::submit_compositor_frame` 回傳送出去了沒有；送不出去的 frame 不算畫了（swap promise 收到 `None`、輸入照舊對著上一個畫出來的文件），`BeginFrame` 回 `DidNotProduceFrame`。原本被拒的 frame 讓 Viz 一直等那個 `BeginFrame` 的回答，那個頁面再也拿不到 `BeginFrame`。
  - 字型 thread 1 處：被拒的 `FontFiles` 改送空的，renderer 不再永遠等；renderer 不在了就不送。
  - renderer 5 處：`BroadcastChannel` 送不出去時放掉附件（兩種錯都對，不變）；剪貼簿和文字輸入的 4 個通知記下是哪一種錯（原本都說 channel closed）。
  - 217 個 `let _` 照舊兩種都丟（第 2 段把等回答的換成請求的型別）。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，14/14 抓到）**：spec 是這個資料夾的 `mutate.toml`。`ipc` 開管道時發現通道結束的報成 `Refused`、`send_in` 不管管道發現了什麼（2）；`protocol` 被拒報成送到、通道結束報成被拒、同一個 process 的 Browser 不在了報成被拒、沒綁 sink 的 frame sink 報成被拒（4）；compositor 送不出去的 frame 算畫了、算成畫出來的文件、算成畫出來的 commit，channel sink 說每個 frame 都送了，compositor thread 不在了報成被拒（5）；renderer main thread 不在了報成被拒（1）；字型 thread 被拒的 `FontFiles` 不補空的、renderer 不在了還補（2）。一次全部抓到。
- 沒有測試的：Browser 的包裝和 renderer 的 4 個通知只改了 log 的內容（分開記 `Gone` 和 `Refused`），行為不變。
- **整個 workspace（2026-12-14，Linux）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過；`cargo test --workspace --no-fail-fast` 70 個測試 binary 7,453 個通過、2 個 ignored；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 和 `protocol_overview.py --check` 通過。`sanity.py boundary` 擋下 compositor 測試裡寫了 `VizMsg`（Browser 那一側的型別），改成只看有沒有送到。
- **熱路徑計數**：`shell` 的 `hot_paths::` 14 個都通過，成功的路上送的訊息數、thread 和同步呼叫都不變。
- **`test.py boundary`（2026-12-14，Linux）**：65 個情境，64 個照預期；`history-state-after-a-redirect` 非預期地通過（另一個 site 的文件讀不到這個 entry 的 `history.state`）。連跑三次都通過；把這一段的改動拿掉、在 `main`（d1f51901）上跑也一樣通過，所以不是這一段改的，是 RFC 0205 收尾（9009db3c）之後 `main` 上的改動。2026-12-14 決定這份 RFC 不處理：它的預期和 limitations 的條目留給 RFC 0210 那邊改。
- **`bench.py ipc --against main`（2026-12-14，Linux，AMD Ryzen AI 9 HX 370，接電源，每邊 3 次輪流）**：中位數的比（這一段 ÷ `main`）`fetch-body` 1.00、`script` 1.01、`frame-round-trip` 0.99、`cookie-round-trip` 0.98、`post-message` 1.00，95% 區間都重疊：吞吐量和來回的時間不變。
