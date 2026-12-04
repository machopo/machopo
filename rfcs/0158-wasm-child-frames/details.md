# RFC 0158 的細節：wasm 文件的子 frame

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 現況

2026-12-04 讀 `main` 的 `9140e372` 得到的，沒有跑。

### iframe 的步驟在 wasm 文件裡走到哪

1. `<iframe>` 插入：`dom_api` 的 `frame.rs` 的 `create_child_frame` 呼叫 `frame_ops::create_child`。
2. `create_child` 向 host 要 window：`host.create_window_realm(cross_origin_isolated, None)?`（`frame_ops.rs`）。`dom_wasm` 的 `Host` 沒有實作，預設值回 `None`，`create_child` 在這裡返回。
3. 之後的都沒發生：沒有 `dom` 的 frame、`Frames` 沒有記錄、Browser 不知道有這個 frame、iframe 不導覽。

所以「wasm 文件的 iframe 沒有子文件」只卡在第 2 步；它之後的操作（告訴 Browser、`child_view_created`、導覽、換成遠端）是 `dom_api` 共用的。

### `ScriptHost` 上 frame 的 hook（`dom_api` 的 `typed.rs`）

| hook | 預設值 | `dom_js` | `dom_wasm` 現在 | wasm 有子 frame 之後 |
| --- | --- | --- | --- | --- |
| `with_frames` | 無（必填） | 有 | 有 | 一樣 |
| `create_window_realm` | `None` | 建 V8 的 context | 預設 | 建文件和 window |
| `realms_gone` | 不做事 | 重設 token、告訴 inspector | 預設 | 丟掉那些 frame 的 Store |
| `child_view_created` | 不做事 | 借 layout、`child_frame_created` | 預設 | 和 `dom_js` 一樣 |
| `child_view_removed` | 不做事 | 借 layout、`child_frame_removed` | 預設 | 和 `dom_js` 一樣 |
| `unload_frame_document` | 在 host 自己的 realm 裡 unload | 進那個 frame 的 context | 預設 | 預設的就對（wasm 的 frame 沒有各自的 realm） |
| `local_root_gone` | 不做事 | 告訴 inspector | 預設 | 不做事（Store 由 engine 在呼叫前丟） |
| `window_leaving` | 不做事 | 舊 realm 的 window 標成離開 | 預設 | 不做事 |
| `make_remote_window_proxy` | 不做事 | 建 global proxy | 預設 | 不做事（沒有 wrapper） |
| `terminate_workers` | 不做事 | 停 worker | 預設 | 不做事（沒有 worker） |
| `new_root_realms` | `None` | inspector 的 context group | 預設 | `None` |
| `set_realm_origin` | 不做事 | security token | 預設 | 不做事 |
| `realm_made` | 不做事 | 告訴 inspector | 預設 | 不做事 |
| `script_stack`、`script_on_stack` | `None`、`false` | V8 的 stack | 預設 | 待定（guest 的呼叫算不算「script 在跑」，只影響 script 開的 window，wasm 不開） |

最後一欄是讀程式的推測，實作時才確定。

### wasm 的 engine 裡假設「只有 local root」的地方

- `WasmEngine::create_window`：`self.root(frame)?`，不是 local root 就回 `None`。
- `Script::root`：Store 記的是 local root；`drop_scripts_for(root)` 照它丟。
- `engine.rs` 用 `root_document(frame)`、`self.root(frame)`、`self.root_mut(frame)` 的 21 處：`ScriptEngine` 裡收一個 frame 的方法，wasm 都當它是 local root。
- `Host::call_listener` 照 listener 的 word 找 Store，不看 frame：不用改。
- `lend_page` 借 DOM、layouts 和 frame 的記錄：不看 frame，不用改。

### renderer

- 最上層的 commit（`render_thread/documents.rs`）：`script_engine == Wasm` 時 `loading.with_wasm_scripts()`。
- 子 frame 的 commit（同一個檔案的 `commit_child`）：經過 `engine.create_sandboxed_window(frame, …)`，沒有 `with_wasm_scripts`。JS 的 renderer 不需要；wasm 的 renderer 要補。
- 子 frame 的 view（`FrameLayout::child_frame_created`、`child_frame_removed`）是 renderer 的，engine 無關。

### Browser 怎麼選 process

`browser` 的 `web_contents.rs` 的 `prepare_subframe_commit`：

- 文件的 engine 由 `ScriptEngineKind::of_document(mime, body, …)` 從回應的開頭判斷（有沒有 `<meta name="script" content="wasm">`），不看 parent。
- 留在原本的 process 的條件包含 `admits_script_engine`：wasm 的 renderer 不收 JS 的文件，反過來也是。
- 不能留時找同一個 browsing instance 裡 site 和 engine 都對的 renderer（`instance_for`），沒有就開一個；原本的 process 收到「換成遠端」。
- `about:srcdoc` 也照它的內容判斷 engine：wasm 文件裡沒有 meta 的 `srcdoc` 是 JS 的文件，JS 文件裡有 meta 的 `srcdoc` 是 wasm 的文件（後者 `main` 上現在就走得到）。`srcdoc` 的 site 是「沒有」（`SiteInfo::of_subframe`），engine 和 parent 不同時：不能留在原本的 process，`instance_for` 對沒有 site 的永遠找不到現成的，所以每個這樣的 `srcdoc` 各開一個新的 renderer，它沒有鎖 site，commit 的是 parent 的 origin。`browser` 和 `shell` 的測試裡沒有 `srcdoc` 跨 engine 的 case；這條路通不通、那個 renderer 之後鎖成什麼，沒有跑過。
- 導覽到 `about:blank`：site 照它繼承的 origin，內容是空的所以是 JS 的文件；從 wasm 的 renderer 出發會去同網站的 JS renderer。

所以有網址的子文件 Browser 不用改；wasm 的 renderer 只要能建子 frame，剩下的分流已經在了。`srcdoc` 和 `about:blank` 要不要改，是 `README.md` 的「待決定」第 1 題。

### 測試的 guest

- `crates/dom_wasm/tests/guests/page.c` 照文件的 `data-case` 做事（`hello`、`print`、`trap`、`sleep`、`window`、聽事件的幾個）。子文件帶同樣的 `data-case` 就能用同一份 `.wasm`。
- 重編 guest 要 wasi-sdk 34.0 和 wit-bindgen 0.62.0（`scripts/ci.py guests`）。2026-12-04 這台 Linux（x86_64）開發機原本沒有 wasi-sdk；裝了之後（GitHub 上 wasi-sdk 的 release `wasi-sdk-34` 的 `wasi-sdk-34.0-x86_64-linux.tar.gz`，SHA-256 `b761e3a0721dbae9c09a0059e5fdb2bf917d1b4a8a7b430fb3b5aafb0984b2c4`，解到 machopo 旁邊放第三方專案的資料夾）沒改原始碼重編，`dom.wasm`、`page.wasm`、`todomvc.wasm` 和 repo 裡的逐 byte 相同。

## 參考資料

- Chromium：`third_party/blink/renderer/core/html/html_frame_owner_element.cc`（`LoadOrRedirectSubframe`）、`core/frame/local_frame_client.h`、`core/loader/empty_clients.h`（`EmptyLocalFrameClient`）、`content/browser/renderer_host/render_frame_host_manager.cc`（選 `SiteInstance`）。
