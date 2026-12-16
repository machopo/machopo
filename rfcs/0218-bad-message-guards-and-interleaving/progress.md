# RFC 0218 的進度：壞訊息理由逐一對過與交錯生命週期原語（A4）

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Referrer 兩端對齊 4,096 bytes（`Option<BoundedString<4096>>`＋9 處清洗）＋Compositor `MAX_RENDER_PASSES` 畫面外 cull 與降級攤平 | 已完成 | 2026-12-15 |
| 第 2 階段：輕量 `RetiredSet<K>`＋`epoch` ack barrier、TLA+ 模型（`Retirement.tla`、`Frames.tla`）、Frame Race A／B／C、WebSocket 交錯與 Viz `SinkAuth` | 已完成 | 2026-12-15 |
| 第 3 階段：MessagePort 64 MiB 超限溫和關閉（`RetiredSet`＋雙邊 `PortClosed`＋送端早停）＋修復 3 處巢狀 port transfer 與 `MAX_PENDING_RELEASES` bug | 已完成 | 2026-12-16 |
| 第 4 階段：補齊剩餘 5 項實質缺口＋稽核其餘 13 種（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 37→0）＋擴充 `random-actions.html` 與結案文件 | 待做 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Referrer 兩端對齊 4,096 bytes（`site::sanitize_referrer_url`、`protocol::network::BoundedReferrerUrl`、`MAX_REFERRER_URL = 4096`、`network.rs` `legacy_unbounded` 32→31） | `cargo test -p site`、`cargo test -p protocol`（含 `bounded_referrer_url_enforces_4096_byte_wire_limit_and_sanitizes` 與 4,097 B wire decode 拒絕）、`cargo test -p net`（compile-time assert `MAX_REFERRER_LENGTH == MAX_REFERRER_URL`）、`python scripts/sanity.py boundary`、`python scripts/protocol_overview.py --check` |
| Renderer 全部 9 處 `ResourceRequest.referrer` 與 Browser 導覽／SharedWorker 清洗接線，`InvalidReferrer` 升格 `SenderChecked`（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 37→36） | `cargo test -p renderer`（`loader::tests::sanitize_referrer_for_request_bounds_and_enforces_empty_origin_lock`）、`cargo test -p browser`（`bad_message::tests`、`render_process_host::tests::check_request_validates_and_sanitizes_referrer_and_sets_trusted_policy`、`bad_messages` 跨 origin `Empty` case、`referrer::long_hash_and_long_url_subresources_sanitize_referrer_without_killing_renderer`）、WPT `referrer-policy/`、`boundary` `long-hash-referrer` 與 `long-url-referrer` |
| Compositor `MAX_RENDER_PASSES`（1,024）離屏／零面積剔除（含子 pass／資源／額度 rollback）與超額壓平（含 `DstIn` 遮罩略過以維持 `RootBlendMode`） | `cargo test -p compositor`（4 項新增單元測試：`offscreen_render_surfaces_are_culled_without_consuming_pass_budget`、`render_surfaces_beyond_viz_limit_flatten_into_parent_pass`、`nested_render_surfaces_beyond_limit_flatten_without_dangling_passes`、`flattened_mask_surface_skips_dst_in_mask_to_preserve_root_blend_mode`）、`boundary` `render-passes`（1,100 個 `backdrop-filter` 畫完 10 幀，不再 panic 或觸發 `TooManyRenderPasses`） |
| 輕量 `RetiredSet<K, V>` 原語（`crates/protocol/src/retirement.rs`，`MAX_RETIRED_ENTRIES = 65_536`、`InvalidAck`、`RetiredOverflow`、無 closure）與 `crates/protocol/tla/Retirement.tla` 模型 | `cargo test -p protocol`（`retirement::tests`）、`python scripts/test.py tla`、`python scripts/sanity.py boundary`、`python scripts/sanity.py tla` |
| Viz `SinkAuth` 以 `RetiredSet<(FrameSinkId, EmbedToken)>` 搭配 `CompositorFrameMetadata.embed_epoch` ack barrier 回收（捲出再捲回不提前清除、超限與偽造未來 epoch 拒絕） | `cargo test -p browser --lib sink_auth`、`cargo test -p compositor`、`cargo test -p renderer` |
| WebSocket 改以每執行緒 `RetiredSet<u64>`（共享 per-renderer 全域上限）＋`AckEpoch`／`WorkerDone` 取代固定 1,024 筆 FIFO，補齊離線 worker／上限拒收 `Open` 退役、`LiveSocket::{Opening, Open}` 防鎖重入死鎖與跨 task 嚴格單調 `retire_epoch` | `cargo test -p browser --lib websocket`（含 `retired_overflow_enforces_global_cap_across_multiple_workers`）、`cargo test -p renderer --lib websocket`、`boundary` `websocket-workers-churn` 與 `websockets-in-one-task`、WPT `websockets/` |
| `FrameLifecycle`（`crates/browser/src/frame_lifecycle.rs`）＋`crates/protocol/tla/Frames.tla`＋每行程 `AckFrameLifecycleEpoch` 合併回報與 `Hosted.retired_roots` 遷移，修齊 Race A／B／C、未 commit `SwapRemoteToLocal` 阻擋非預期 `javascript:` commit 與 `did_commit_on` 升格保留同 `speculative` host 較新提交 | `cargo test -p browser --lib`（`frame_lifecycle`、`frame_tree` 含 `speculative_promotion_preserves_newer_queued_commits_for_same_speculative_host`、`web_contents`）、`cargo test -p browser --test it site_per_process::`、`cargo test -p browser --test it fullscreen::`、`python scripts/test.py tla`、`boundary` `frame-churn`／`srcdoc-frame-removed`／`random-actions-1`／`random-actions-2`／`random-actions-2272246602`／`random-actions-2883829463` 與 `--explore 20` |
| 15 項 Frame／WebSocket／Viz `BadMessageReason` 升格 `SenderChecked`（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 36→21）、`crates/protocol/MESSAGES.md` 同步與 `docs/limitations.md`／`docs/architecture.md`／`crates/protocol/README.md` 更新 | `cargo test -p browser --lib bad_message`、`python scripts/protocol_overview.py --check`、`python scripts/sanity.py boundary`、`python scripts/sanity.py docs` |
| `MessagePort` 退役生命週期（`PortClosed.retire_epoch`、固定大小行程級 `AckPortEpoch`、renderer 跨主執行緒＋全活躍 worker `PortEpochBarrier`、IO→UI FIFO 回收、`RetiredSet<PortId>` 滿額隔離單一肇事行程與嚴格拒絕未知 `PortId`）與 `PortRouting::claim_checked`／`gone_renderers` | `cargo test -p browser --lib port_router`、`cargo test -p browser --lib shared_worker`、`cargo test -p browser --test it bad_messages::`、`cargo test -p browser --test it site_per_process::`、`cargo test -p renderer --lib port_bridge` |
| `PortBridge::export` 送端 64 MiB（`protocol::renderer::PORT_QUEUE_LIMIT`）預排早停與殘留巢狀 port 關閉、修復 3 處巢狀 `PortReleaseDone`／`PostPortMessage` 雙重轉交／已定居 peer 洩漏與 `MAX_PENDING_RELEASES` 溫和關閉、`InvalidPortMessage` 升格 `SenderChecked`（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 21→20） | `cargo test -p renderer --lib port_bridge`、`cargo test -p browser --lib port_router`、`cargo test -p browser --lib bad_message`、`python scripts/protocol_overview.py --check`、`python scripts/sanity.py boundary`、`python scripts/sanity.py docs`、`boundary` `port-messages-past-the-limit` 與 `port-messages-queued`、WPT `webmessaging/` |

## 做過的檢查

### 第 1 階段（2026-12-15）

- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）。
- `python scripts/protocol_overview.py --check`、`python scripts/sanity.py` 全 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`）、`python scripts/sanity_boundary_test.py`：全數通過。
- 單元與整合測試：
  - `cargo test --workspace -- --test-threads=8`：70 個測試套件，7,728 passed、0 failed、3 ignored（含 6 個 `protocol` doc-tests）。首次全量執行時，`shell --test it` 的 `blob_registry::truncated_file_blob_fails_cleanly_across_all_consumers` 在高並行負載下於本機 barrier socket 出現一次暫時性 `net::ERR_CONNECTION_RESET`（與本階段改動無關）；單跑 0.43 s 通過，後續完整重跑 `cargo test --workspace -- --test-threads=8` 0 失敗。
- Mutation test（`python scripts/test.py mutate <scratch-spec> --keep-going`）：20 個 mutants 覆蓋 `site::sanitize_referrer_url`（scheme、fragment、credentials、4,096 邊界、origin 上限與 fallback）、`protocol::network::MAX_REFERRER_URL`、`renderer::loader::sanitize_referrer_for_request`、`renderer::eventsource`、`browser::render_process_host::sanitize_referrer`，以及 `compositor::layer_tree_host_impl`（離屏 cull、budget rollback、root slot 保留、巢狀預留、超額壓平、`DstIn` 遮罩略過、壓平子層與巢狀子 surface 遞迴）。初輪 19/20 caught；唯一 missed 的 `.filter(|origin| *origin != "null")` 屬等價 mutant（因下一行 `origin.ascii_serialization() != lock` 對 tuple `http:`/`https:` origin 必然攔截 `"null"`），移除該冗餘過濾並改以 `Empty` 守衛條件 mutant 補測後 1/1 caught（合計 20/20 caught，所有工作目錄檔案皆已還原）。
- Boundary 壓力測試（`python scripts/test.py boundary long-hash-referrer long-url-referrer render-passes`，`ci` profile，Windows）：`3 run, 0 unexpected`：
  - `long-hash-referrer`：`pass`（Browser +6 MiB，renderer 190 MiB，341 open files，3 s）。
  - `long-url-referrer`：`pass`（Browser +32 MiB，renderer 45 MiB，341 open files，3 s）。
  - `render-passes`：1,100 個 `backdrop-filter` 於 3 s 內正常畫完 10 幀（不再 panic 或觸發 `FrameSink(TooManyRenderPasses)`）；Windows DX12 1,100 次 `CreateSharedImage` 分配仍觸發預期的 `browser-memory`（+1,172 MiB，屬共享影像總預算範圍）。
- WPT（`python scripts/test.py wpt --profile ci --processes 8 referrer-policy/`）：324 tests、1,248 subtests（1,572 checks），0 unexpected。

### 第 2 階段（2026-12-15）

- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）。
- `python scripts/protocol_overview.py --check`、`python scripts/sanity.py` 全 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`）、`python scripts/sanity_boundary_test.py`：全數通過。
- TLA+ 模型檢查（`python scripts/test.py tla`，Windows 補齊 `crates/protocol/tla/check.py` 與 `crates/ipc/tla/check.py` 的 `java.exe` 偵測）：全數 8 份模型通過（`ipc` 4 份：`Channel`、`Regions`、`Lanes`、`DataPipes`；`protocol` 4 份：`Requests`、`Bodies`、`Retirement`、`Frames`），每個 `Mutation` 均觸發預期反例。建模期間 TLC 針對 `Frames.tla` 的 `NoFalseBadMessage` 找出一項關鍵協定條件：`SwapRemoteToLocal(R1 -> L2)` 須與緊隨其後的 `CommitNavigation(L2)` 成對入列同一條 FIFO 通道，使 pre-commit `DidCreateChildFrame(L2, LG)` 的 `RetireFrameEpoch` 必排在 `CommitNavigation(L2)` 取代 placeholder 文件並銷毀 `LG` 之後（與 `web_contents.rs` 實作一致）。
- 單元與整合測試：
  - `cargo test --workspace -- --test-threads=8`：70 個測試套件，7,744 passed、0 failed、3 ignored（含 6 個 `protocol` doc-tests）。修正 `crates/browser/tests/it/site_per_process.rs`（3 處）與 `crates/browser/tests/it/fullscreen.rs`（1 處）原仰賴永不回收 `retired_tokens` 的 retired-token 測試：於 `OopifTab` 新增暫扣／放行 `AckFrameLifecycleEpoch` 輔助方法以確定性測試 ack 前在途視窗，並補測 ack 後重用已回收 token 必觸發壞訊息。
- Mutation test（`python scripts/test.py mutate <scratch-spec> --keep-going`）：合計 20/20 caught（所有原檔皆已還原，無暫存 spec 留於 repo）：
  - 首輪 18 個 mutants 覆蓋 `RetiredSet`（ack 邊界、溢位上限）、Viz `SinkAuth`（`embed_epoch` ack 與未來 epoch 拒絕）、`WebSocketHost`（全域多 worker 退役上限、離線 worker 拒 `Open` 退役、`AckEpoch`、`WorkerDone`）與 `FrameLifecycle`／`FrameTree`／`WebContents`（Race A／B／C、`RetireFrameEpoch`、`AckFrameLifecycleEpoch`）。初跑揪出 1 處測試空缺：`ws_host_skip_global_retired_cap` 未被單一 `worker: None` 溢位測試抓到；補上 `retired_overflow_enforces_global_cap_across_multiple_workers` 後重跑 18/18 caught。
  - 後續為 `--explore 20` 揪出的 `did_commit_on` `speculative` 升格修補另跑 2 個 mutants（覆蓋清空較新提交與漏清較舊略過提交），2/2 caught。
- Boundary 壓力測試（`python scripts/test.py boundary`，`ci` profile，Windows）：
  - 整套 67 份情境：`67 run, 0 unexpected`（更新預期的 6 份目標情境 `frame-churn`、`srcdoc-frame-removed`、`random-actions-1`、`random-actions-2`、`random-actions-2272246602`、`websocket-workers-churn` 與 `frame-churn-quiet` 全數 `pass`）。
  - 首次 `--explore 20` 揪出 3 組隨機種子（`636975779`、`683542892`、`2883829463`）於主行程觸發 `CommitOfNoNavigation`：根因為重用 uncommitted `SwapRemoteToLocal` `speculative` host 排入第二筆提交後，`FrameTree::did_commit_on` 升格第一筆時呼叫 `node.committing.clear()` 誤刪同 host 排在後方的提交。修補後新增回歸情境 `tests/boundary/random-actions-2883829463.toml`（machopo +12 MiB／17 s，Chrome 152.0.7977.82 +50 MiB／21 s 皆通過），再跑全新 `--explore 20`：**`20 run, 0 unexpected`（20/20 pass，Browser 增長 15–23 MiB）**。
- WPT（`python scripts/test.py wpt --profile ci --processes 8 websockets/ html/semantics/embedded-content/the-iframe-element/`）：
  - `websockets/`：0 unexpected。
  - `html/semantics/embedded-content/the-iframe-element/`（880 tests、1,629 subtests）：無本階段退步；僅 6 項自先前既有 `.ini` 漂移（4 項 sandbox-download `UNEXPECTED-PASS`、1 項同源 `srcdoc` `<object>` 下載 `TIMEOUT` 與 1 項 `test_driver.bless()` `ClickIntercepted` `TIMEOUT`，經 `--processes 1` 重驗確認皆與本階段無關）。

### 第 3 階段（2026-12-16）

- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）。
- `python scripts/protocol_overview.py --check`、`python scripts/sanity.py` 全 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`）、`python scripts/sanity_boundary_test.py`：全數通過。
- 單元與整合測試：
  - `cargo test --workspace -- --test-threads=8`：70 個測試套件，7,751 passed、0 failed、3 ignored（含 6 個 `protocol` doc-tests）。首次全量執行時，`shell --test it` 的 `blob_registry::truncated_file_blob_fails_cleanly_across_all_consumers` 再次於高並行負載下於本機測試 barrier socket 出現既有暫時性 `net::ERR_CONNECTION_RESET`（與本階段無關）；單跑 0.46 s 通過，後續完整重跑 `cargo test --workspace -- --test-threads=8` 全套件 0 失敗。
  - 新增 7 項單元測試（`port_router` 4 項、`port_bridge` 2 項、`web_contents` 1 項）與 2 項 `bad_messages` fake-renderer 案例（未知 `PortId` 之 `ClosePort`、偽造未來 `AckPortEpoch(999)`）。
- Mutation test（`python scripts/test.py mutate <scratch-spec> --keep-going`）：合計 17/17 caught（所有原檔皆已還原，無暫存 spec 留於 repo）：
  - 涵蓋 `port_router.rs` 13 項（`ships`／`post`／`close`／`release` 退役吸收與未知 `PortId` 拒絕、`post` 清除 `carrier` 防雙重轉交、`MAX_PENDING_RELEASES` 溫和關閉、`PortReleaseDone` 接受 `carrier`／拒絕重複與自我巢狀／撤銷巢狀 port 的舊 lane、`ack` 拒絕偽造未來 epoch、`close_end` 回收已定居 peer、`PortRouting::claim_checked` 略過已離線 renderer）、`port_bridge.rs` 3 項（`export` 64 MiB 早停、`on_port_closed` 退役 barrier 與殘留 `releasing` 清理）與 `task_queue.rs` 1 項（barrier 必須涵蓋所有活躍 worker 執行緒）。首輪 16/16 有效突變皆 caught，第 17 項（`port_bridge_on_port_closed_skip_releasing_cleanup`）修正突變定義中的型別路徑後補跑 1/1 caught。
- Boundary 壓力測試（`python scripts/test.py boundary`，`ci` profile，Windows）：
  - 兩份目標情境 `port-messages-past-the-limit` 與 `port-messages-queued` 的 `renderer-gone:page:killed:InvalidPortMessage`、`renderer-gone:page:abnormal:QueueFull` 與 `not-done` 皆已消除，兩行程皆正常存活並以結束碼 0 退出（Browser 因轉送上限內前 3 則 16 MiB 訊息產生固定 112–148 MiB 共用記憶體池開銷，與 `port-messages-to-a-busy-frame`／`port-messages-unread` 相同且不隨訊息數成長，兩情境皆更新為 `memory_limit_mib = 256`、`limitation = "事件"` 並移除 `[expected.mac]` 平台差異）。
  - 整套 68 份情境：67/68 符合預期（所有 port、stream、shared-worker 與 5 份 `random-actions-*` 皆通過／符合預期）；唯一非預期為與本階段無關的 `fetches-to-a-silent-server`（3,000 個並行未回應 `fetch()` 達 5,917 handles、Browser 記憶體峰值 278 MiB 略高於 256 MiB 上限），單獨複驗為 247 MiB（5,409 handles）符合預期。
  - 全新 `--explore 20`：**`20 run, 0 unexpected`（20/20 pass，Browser 增長 13–20 MiB）**。
- WPT（`python scripts/test.py wpt --profile ci --processes 8 webmessaging/`）：381 checks（136 tests、245 subtests、7 skipped），0 unexpected。
