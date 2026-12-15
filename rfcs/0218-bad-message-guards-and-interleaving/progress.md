# RFC 0218 的進度：壞訊息理由逐一對過與交錯生命週期原語（A4）

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Referrer 兩端對齊 4,096 bytes（`Option<BoundedString<4096>>`＋9 處清洗）＋Compositor `MAX_RENDER_PASSES` 畫面外 cull 與降級攤平 | 已完成 | 2026-12-15 |
| 第 2 階段：輕量 `RetiredSet<K>`＋`epoch` ack barrier、TLA+ 模型（`Retirement.tla`、`Frames.tla`）、Frame Race A／B／C、WebSocket 交錯與 Viz `SinkAuth` | 待做 | |
| 第 3 階段：MessagePort 64 MiB 超限溫和關閉（`RetiredSet`＋雙邊 `PortClosed`＋送端早停）＋修復 3 處巢狀 port transfer 與 `MAX_PENDING_RELEASES` bug | 待做 | |
| 第 4 階段：補齊剩餘 5 項實質缺口＋稽核其餘 13 種（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 37→0）＋擴充 `random-actions.html` 與結案文件 | 待做 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Referrer 兩端對齊 4,096 bytes（`site::sanitize_referrer_url`、`protocol::network::BoundedReferrerUrl`、`MAX_REFERRER_URL = 4096`、`network.rs` `legacy_unbounded` 32→31） | `cargo test -p site`、`cargo test -p protocol`（含 `bounded_referrer_url_enforces_4096_byte_wire_limit_and_sanitizes` 與 4,097 B wire decode 拒絕）、`cargo test -p net`（compile-time assert `MAX_REFERRER_LENGTH == MAX_REFERRER_URL`）、`python scripts/sanity.py boundary`、`python scripts/protocol_overview.py --check` |
| Renderer 全部 9 處 `ResourceRequest.referrer` 與 Browser 導覽／SharedWorker 清洗接線，`InvalidReferrer` 升格 `SenderChecked`（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 37→36） | `cargo test -p renderer`（`loader::tests::sanitize_referrer_for_request_bounds_and_enforces_empty_origin_lock`）、`cargo test -p browser`（`bad_message::tests`、`render_process_host::tests::check_request_validates_and_sanitizes_referrer_and_sets_trusted_policy`、`bad_messages` 跨 origin `Empty` case、`referrer::long_hash_and_long_url_subresources_sanitize_referrer_without_killing_renderer`）、WPT `referrer-policy/`、`boundary` `long-hash-referrer` 與 `long-url-referrer` |
| Compositor `MAX_RENDER_PASSES`（1,024）離屏／零面積剔除（含子 pass／資源／額度 rollback）與超額壓平（含 `DstIn` 遮罩略過以維持 `RootBlendMode`） | `cargo test -p compositor`（4 項新增單元測試：`offscreen_render_surfaces_are_culled_without_consuming_pass_budget`、`render_surfaces_beyond_viz_limit_flatten_into_parent_pass`、`nested_render_surfaces_beyond_limit_flatten_without_dangling_passes`、`flattened_mask_surface_skips_dst_in_mask_to_preserve_root_blend_mode`）、`boundary` `render-passes`（1,100 個 `backdrop-filter` 畫完 10 幀，不再 panic 或觸發 `TooManyRenderPasses`） |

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
