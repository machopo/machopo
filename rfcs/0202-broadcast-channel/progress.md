# RFC 0202 的進度：`BroadcastChannel`

- 開始日期：2026-12-12
- 完成日期：2026-12-12
- 驗證平台：macOS（Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：協議、Browser `BroadcastChannelService` 與 `dom`／`dom_api`／`dom_js`／`renderer` 端到端實作 | ✅ 已完成 | 2026-12-12 |
| 第 2 段：WPT 納管、既有 `.ini` 收斂、示範／情境與文件收尾 | ✅ 已完成 | 2026-12-12 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 協議線上限值與 `ClonedImageBitmap` 驗證（`MAX_CHANNEL_NAME_BYTES`、`MAX_BROADCAST_MESSAGE_BYTES`、`MAX_TRANSFERRED_IMAGE_BITMAP_BYTES`、`locked_to_agent_cluster` 空附件檢查、`opaque_scope` 與 `worker` 互斥） | `cargo test -p protocol --lib broadcast_channel::`（1 passed） |
| Browser IO 執行緒 `BroadcastChannelService`：建立順序送達、自我排除、3-tuple `StorageKey` 與 `opaque_scope` 隔離、同 renderer `local_token` + `ReleaseLocalAttachment`、跨行程大 `Blob` 1 對 N 扇出與 refcount 歸零、`Worker::for_child` opaque `blob:` worker 繼承同一個 `Origin::Opaque` | `cargo test -p browser --lib broadcast_channel`（4 passed） |
| DOM 條件強 GC 根（僅在 `!closed && registered && (has_message || has_messageerror)` 時強參考，移除最後一個 listener 或無 listener 時由 GC 回收並經 `BroadcastChannelCloseHook` 送 `Unregister`） | `cargo test -p dom --lib broadcast_channel::`（1 passed）與 `cargo test -p dom_js --test it broadcast_channel::conditional_strong_gc_rooting_and_close_hook_on_collection` |
| WebIDL 暴露面（`Window`／`DedicatedWorker`／`SharedWorker` 含非安全上下文）、建構子字串轉型與參數檢查、`eligible -> closed (InvalidStateError) -> StructuredSerialize (DataCloneError)` 檢查順序、`close()` 抑制已排隊事件、跨 realm `MessageEvent`、`Blob`/`File`/`DOMException`/`SharedArrayBuffer`/`WebAssembly.Module` 結構化克隆與跨 `AgentCluster` 降級 `messageerror`、detached iframe 與 `WorkerGlobalScope.close()` 靜默忽略 | `cargo test -p dom_api --test it table::`（13 passed）、`cargo test -p dom_wasm --test it wit::`（3 passed）、`cargo test -p dom_js --test it broadcast_channel::`（5 passed） |
| Renderer `LocalBroadcastAttachments` 與 `BroadcastWireMessage` 編解碼（鎖定 `AgentCluster` 降級 `messageerror`） | `cargo test -p renderer --lib broadcast_channel::`（2 passed） |
| 真實多行程 E2E：`Window` ↔ `DedicatedWorker`（同 `AgentCluster` 共享 `SharedArrayBuffer`）↔ 獨立行程 `SharedWorker`（`SharedArrayBuffer` 觸發 `messageerror`、70 KiB `Blob` 與 2×2 `ImageBitmap` 跨行程像素完整還原）、`data:` iframe ↔ `blob:` worker 同 opaque origin (`e.origin === 'null'`) 與 sibling/`sandbox` 隔離、多獨立分頁 punycode origin 與 6 參與者第三方 3-tuple `StorageKey` 分區（含 A→B→A cross-site ancestor 隔離） | `cargo test -p shell --test it broadcast_channel::`（3 passed） |
| 上游 WPT `webmessaging/broadcastchannel/`（14 tests：12 全數通過，2 支依賴未實作 Service Worker 者設 `disabled`；`cross-partition.https.tentative.html` 實測前 4 子測 4/4 PASS、第 5 子測等待 Service Worker 逾時）與 33 份既有受影響 `.ini` 收斂（17 份整份刪除全綠、5 份精簡、11 份 `pageswap/` 改設 `disabled`） | `python3 scripts/test.py wpt --processes 4 webmessaging/broadcastchannel/` 與涵蓋 33 份既有測試的整合實跑（52 tests、337 checks、Expected 323、Skipped 14、Unexpected 0） |
| 雙同源分頁跨視窗廣播（`tests/scenarios/pages/broadcast-channel.html`、`originOk=true`、關閉第二分頁後持續運作）與 `about:demo` `#broadcast-channel-demo` 離線自足檢查 | `python3 scripts/test.py scenarios broadcast-channel shared-worker eventsource`（5 runs, 0 failed） |

## 做過的檢查（2026-12-12，macOS Apple Silicon）

- **Mutation test**（暫存 spec `mutants-1.toml`，收尾時已移除）：16 項 mutants 全部攔截（16/16 caught，覆蓋 `protocol` 4 項、`browser` 5 項、`dom` 3 項、`dom_js` 3 項、`renderer` 1 項）。
  - 過程中 `dom_conditional_rooting_collects_listenerless` 曾漏網一次，揪出 `crates/dom/src/broadcast_channel.rs` 單元測試尚未涵蓋「加入 `message` listener 後再移除最後一個 listener 並由 GC 回收」的轉換；補齊該案例後重跑即攔截。
- **實作期間測試捕獲並修正的問題**：
  - `dom_api::broadcast_channel::construct` 曾多餘呼叫 `op.construct_object`，與 `InfoConstructor` trampoline 重複 wrap 導致 `bindings::unified_heap::wrap` panic；改為直接回傳 `Ok(bc)` 後修正。
  - `sanity.py boundary` 捕獲 `crates/protocol/src/broadcast_channel.rs` 單元測試使用 `bytes::Bytes`；改為 `BigBuffer::copy_from_slice` 通過。
  - 補齊 `Front::broadcast_message_arg` 中 HTML §9.5 Step 1（messaging eligibility 檢查優先於 Step 2 `closed` 與 Step 3 `StructuredSerialize`），確保 detached iframe 與 closing worker 傳入不可克隆值或先 `close()` 後呼叫 `postMessage()` 皆靜默忽略而不拋例外。
  - 全量掃描既有 WPT metadata 後，除原列 19 份外額外收斂 `html/cross-origin-opener-policy/coep-blob-popup.https.html`、`coep-redirect.https.html`、`html/semantics/links/links-created-by-a-and-area-elements/rel-attribute-clearing.html` 全數轉 PASS（共 17 份 `.ini` 整份刪除、5 份精簡），並將 11 份原本因缺 `BroadcastChannel` 立即 `ERROR`、現改等待未實作 `pageswap` 事件逾時的 `pageswap/` `.ini` 依同目錄 `pageswap-initial-navigation.html.ini` 慣例設為 `disabled`。
- **最終全套檢查**：
  - `cargo test --workspace --no-fail-fast`：68 個測試套件、7243 passed、0 failed、2 ignored。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：7/7 全部通過。
  - `python3 scripts/test.py scenarios broadcast-channel shared-worker eventsource`：5 runs、0 failed。
  - `python3 scripts/test.py wpt --processes 4`（`webmessaging/broadcastchannel/` 與所有受影響既有測試）：52 tests、337 checks、0 unexpected。
