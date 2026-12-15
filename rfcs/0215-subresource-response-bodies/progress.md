# RFC 0215 的進度：子資源的回應

- 開始日期：2026-12-15
- 完成日期：2026-12-15
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 模型；`net` 的「讀到結尾或門檻」（`net` 的部分 1c 拿掉） | ✅ | 2026-12-15 |
| 1b 協定、Browser、renderer 的 IO thread 收齊和上限（非同步的載入，和 worker 的同步 XHR、`importScripts`） | ✅ | 2026-12-15 |
| 1c `bench.py ipc` 的 `small-scripts`、`medium-scripts`，量門檻；量完改成一律開 pipe | ✅ | 2026-12-15 |
| 2a main thread 的同步 XHR | ✅ | 2026-12-15 |
| 2b worker 的主 script（dedicated、shared） | ✅ | 2026-12-15 |
| 3a `blob:`：`net` 的一個入口、走 pipe；拿掉 `bodies` 的預算 | ✅ | 2026-12-15 |
| 3b beacon：程式和文件照今天的樣子（renderer 收齊再丟） | ✅ | 2026-12-15 |
| 3c `bench.py ipc` 的 `cookie-round-trip-while-loading`，全部的 case `--against` 改之前的 `main`，收尾 | ✅ | 2026-12-15 |

## 驗收

mutation test 的結果在下面「做過的檢查」各段；spec 已刪，要看的話在 git 的歷史裡。

### 模型

| 項目 | 怎麼驗證 |
| --- | --- |
| 模型成立，每一部分拿掉都找得到反例 | `python3 scripts/test.py tla --crate protocol` |

### renderer 收齊的一方

| 項目 | 怎麼驗證 |
| --- | --- |
| pipe 的結尾和好的結束都到了才交出一則 `ResourceResponse`（哪一個先到都一樣；main thread 的同步 XHR 交出一則帶著轉址的 `SyncResourceResponse`，直接給等著的 main thread、不排 task）；壞的結束、`RequestFailed` 當場交出失敗、放掉 pipe；別的載入的結束照舊交出去；超過上限（測試裡調小）或配置失敗是網路錯誤、放掉 pipe，那一筆留到結束來了再拿掉（好的結束先到的當場拿掉）；`Content-Length` 先配好（不超過上限）；renderer 結束（`Shutdown`、main thread 走了）時放掉每一個、之後的也不收 | `cargo test -p renderer --lib -- body_collector task_queue::tests::a_` |
| dedicated worker 的主 script 收齊才交出一則 `DedicatedWorkerScript` 給 worker 的 thread，shared worker 的 `CreateSharedWorker` 收齊才交給 main thread（失敗的當場交），之前收到那個 worker 的 `TerminateSharedWorker` 時放掉它和 pipe、別的 worker 的不動；shared worker 的 thread 檢查和解碼 script（status、MIME、nosniff，classic 的 `data:`、`blob:` 不限），不過的告訴 Browser script 失敗、不建 engine | `cargo test -p renderer --lib -- body_collector task_queue::tests::a_ worker_thread::tests::a_` |

### Browser 和 `net`

| 項目 | 怎麼驗證 |
| --- | --- |
| 不串流的載入的 body 不論長短都經過 pipe 整個交給 renderer，不記在預算上（Browser 沒有 `bodies` 這個預算）；沒有回應的交出一則失敗；串流的照舊（開頭和結束交給發出請求的 thread）；已經送出開頭的載入被取消、client 走了、送開頭時同時被取消，都送失敗（同步的載入也是） | `cargo test -p browser --lib -- render_process_host::tests::a_` |
| 同步的載入由 Browser 跟著轉址（在 handle 存好之前到的也是）、記下來和開頭一起送，沒有回應的失敗也帶著 | `cargo test -p browser --lib -- render_process_host::tests::a_sync` |
| worker 的主 script 照開頭檢查 COEP、記下 worker 的政策，body 經過 pipe（經過轉址、長的也是）；shared worker 的主 script 的開頭和 pipe 隨 `CreateSharedWorker` 交給 worker 的 renderer、結束隨後轉給它，沒有回應的、client 沒結束就被放掉的是失敗，MIME type 不對的也交給 worker 的 renderer 去擋 | `cargo test -p browser --lib -- render_process_host::tests::a_workers shared_worker::tests::` |
| `blob:` URL 的載入（子資源、同步的、worker 的主 script、串流的、shared worker 的主 script）一樣是開頭（有時間）、pipe、結束，在記憶體裡的（比 pipe 長的）和在 blob storage 裡的都是；storage 給的比 blob 長或短是失敗（訊息帶網址）；不在的沒有開頭；子資源只載入自己的 partition 的、撤銷之後不載入，導覽和 UI thread 排的（shared worker 的主 script）到 UI thread 忘掉之前都載入 | `cargo test -p net --test it blob_loads`、`cargo test -p net --lib blob_source`、`cargo test -p browser --lib -- render_process_host::tests::a_ shared_worker::tests::a_blob` |
| 導覽到 `blob:` URL：文件有做它的文件的 policy container（top-level 的 COOP 照它比）；被 sandbox 的 popup 照樣載入做它的文件有 COOP 的 blob（回應本身沒有 COOP） | `cargo test -p browser --test it cross_origin_opener_policy:: cross_origin_embedder_policy::a_blob` |

### 頁面看得到的

| 項目 | 怎麼驗證 |
| --- | --- |
| 1 KiB 和 1 MiB 的 script、worker 自己的 script 和 `importScripts`、main thread 的同步 XHR 的訊息和複製（開頭、pipe、結束；main 或 worker 只收到一則，同步的只醒一次） | `cargo test -p shell --test it hot_paths::` |
| 200 MiB 的 `<script>`、`<img>`、main thread 和 worker 的同步 XHR 成功，8 個 120 MiB 的 `<img>` 同時載入不結束 renderer，1100 MiB 的 `<img>` 在 renderer 的上限停下、renderer 照常；dedicated 和 shared worker 的 200 MiB 的主 script 跑得起來，停住時 Browser 只留 pipe 的量；頁面在記憶體裡做的 200 MiB 的 blob 的 `fetch()` 照預期失敗（`createObjectURL()` 的登記送不出去，`docs/limitations.md` 的「網路」） | `python3 scripts/test.py boundary script image sync-xhr worker shared-worker blob` |
| beacon 的回應（比 pipe 長的）讀到結尾，之後才還它的 keepalive 額度 | `cargo test -p shell --test it fetch::a_beacons_response` |

### 吞吐量和延遲

| 項目 | 怎麼驗證 |
| --- | --- |
| 很多個小的、幾個中的子資源的載入時間，和別的網站的 iframe 一直下載時的 cookie 的來回（和 Chrome，或 `--against` 別的版本） | `python3 scripts/bench.py ipc --cases small-scripts,medium-scripts,cookie-round-trip,cookie-round-trip-while-loading` |
| 和改之前比：全部的 case | `python3 scripts/bench.py ipc --against 506a95fc --runs 5` |

## 做過的檢查（2026-12-15，Fedora 45）

### 第 1 段：模型、`net`、Browser 和 renderer 收齊

- **做的時候改的設計**（理由在 `README.md` 的「已決定的事項」）：讀滿的回應原本定成一則新的訊息，1b 改成 `ResourceResponseHead` 加 `collect`（新的訊息要多兩個 `legacy_unbounded`，`sanity.py boundary` 不准；第 6 條）；收齊的一方的表原本不加鎖，1b 加一把（`--single-process` 時寫 pipe 的 network service 的 thread 也會呼叫它）；worker 的同步 XHR 和 `importScripts` 送的是同一個 `FetchResource`，在 1b 就跟著接上（原本排在第 2 段）；1c 量過門檻之後改成一律開 pipe（第 1 條），`net` 的「讀到結尾或門檻」（1a 的 `buffered.rs`、`load_buffered` 和它的 15 個測試）拿掉。
- **模型找到的**：已經送出開頭的載入被取消時，Browser 照 A1 的規則什麼都不說，IO thread 表裡那一筆會一直等（`forget_started` 的反例）。改成送失敗（1b）。
- **注意到的**：不串流的本機 scheme（`data:`、`file:`）的 `receive_headers_end` 是回應的開頭做好的時間，不是結尾（串流的載入本來就這樣記）；只有 DevTools 的 Network 看得到，沒有改。Chrome 的 renderer 在 `image-past-the-renderers-limit` 只到約 200 MiB（零不是圖，它在結尾之前就放棄了），machopo 收到上限才停（約 1.1 GiB）。
- **mutation test**：1a 12 條、1b 28 條、1c 6 條，都抓到。第一次沒抓到、補了測試的：1a 整個的回應沒有設 `response_end`（`http` 先把它設成 head 到的時間，原本的測試只比大小；補了 body 比 head 晚到的測試，1c 跟著 `buffered.rs` 拿掉）。1b 第一次是 29 條，「超過上限時 pipe 在鎖裡放掉」是等價的（被換掉的那一筆連同 pipe 本來就會放掉，只差拿著鎖的時間），順便看出收到的 body 反而在鎖裡放掉，改成整筆拿出來，記進 `docs/test-gaps.md`。
- **模型**（`test.py tla --crate protocol`）：不拿掉任何部分時，一個載入 765 個狀態、兩個載入 347,591 個，都成立；八個 mutation 在兩個規模上都給出預期的反例（1a 有門檻時是九個，1c 拿掉門檻的那一個）。

### 第 2 段：同步的等待和 worker 的 script

- **找到的**：shared worker 的 `CreateSharedWorker` 在 IO thread 等 script 的時候，Browser 結束那個 worker 的 `TerminateSharedWorker` 不經過收齊的一方、先到 main thread（那時沒有這個 worker、什麼都不做），script 收齊之後才建出一個沒有人要的 worker。改成收齊的一方看到它時放掉那個 worker 正在收的（連同 pipe，Browser 的載入因此停下），之後到的結束丟掉（Chromium 結束 worker 時也取消它的主 script 的載入）。`shared_worker.rs` 說「丟掉 `_load` 會取消載入」的註解不對（`net` 的 `LoadHandle` 被丟掉時載入繼續跑），照現在的行為改寫。
- **`net`**：2b 之後在 `net` 外面沒有人用的整個 body 的 API 拿掉（`fetch`、`fetch_with_*`、`Listener::Whole`、`collect`），`net` 的整合測試改用 `tests/it/whole.rs`（用 client 的 API 載入、讀到結尾）。
- **mutation test**：2a 15 條、2b 26 條，都抓到。2b 有一條（module 的 shared worker script 用 classic 的規則解碼）要先改 `shell` 的 `workers::shared_worker_module_graph_*` 的 `blob:` 的內容才抓得到：原本的內容當 classic 跑也是語法錯誤，結果一樣是 `err`。跑完 mutation test 之後 `sanity.py boundary` 擋下一個新的 `let _ =`，改用 `WorkerHostPool::send_process`，那一條用 `--only` 再跑一次，抓到。
- **注意到的**：`shell` 的整個 `it` 用 `MACHOPO_SINGLE_PROCESS=1` 跑時，`automation_pipe::discovery_tells_of_the_tabs` 和 `a_frames_renderer_that_goes_is_told_of_with_how` 失敗：兩個都要 renderer 是自己的 process（讀 pid、讓它 abort、從外面殺掉），和這份無關。

### 第 3 段：`blob:`、beacon 和驗收

- **找到的**（3a）：照網路的導覽走之後，被 sandbox 的 popup 導覽到「做它的文件有 COOP」的 blob 會被擋（blob 的文件的 COOP 是做它的文件的）；原本的 `blob:` 的路不擋，Chromium 的 `SanitizeResponse` 只看回應本身的 header（記得的，這次沒有讀），改成不擋。`blob:` 的導覽現在也有結束，DevTools 的 Network 收到 `loadingFinished`（和網路的導覽一樣）。
- **驗收改的**（3a）：`blob-fetch-over-a-message` 照第 3 段的測試計畫拿掉預期之後還是失敗：頁面在記憶體裡做的 200 MiB 的 blob，`createObjectURL()` 時 renderer 把整個 blob 放在 `RegisterBlobUrl` 裡，超過一則訊息、送不出去，網址不存在。失敗在登記，不在載入（`main` 上也是），登記是 B2 的範圍；預期放回去、說明改成登記，`README.md` 的分階段、測試計畫和「預計解決的條目」照它改，`docs/limitations.md` 記上（三家的做法照讀到的原始碼：Chromium 的 `PublicURLManager::RegisterUrl` 只送 blob 的參照，位元組在 `BlobBytesProvider` 後面由 Browser 要；Firefox 的 `BroadcastBlobURLRegistration` 送 `IPCBlob` 的 stream；WebKit 建 `Blob` 時 `RegisterInternalBlobURL` 送部分，`createObjectURL` 只送兩個網址）。
- **mutation test**：3a 21 條抓到 18 條；3b 2 條、3c 6 條，都抓到。沒抓到的：`EventSource` 接上 pipe 之後自己再排一次讀（等價：`Consumer::watch` 在 pipe 已經能讀或已經結束時當場叫一次），那一次多的拿掉了；main thread 和 worker 的 `fetch()` 收到沒有 body 的 status 時不登記串流（兩條：頁面看不出來，`dom_api` 照 status 把 body 設成 null，拿掉時串流表裡留一筆沒人讀的），記進 `docs/test-gaps.md`。3b 的「beacon 改成串流」頁面也看不出來（串流的回應沒有人讀，Response 丟掉時取消載入，額度在那時還；看得出來的只有伺服器和 DevTools），`loader.rs` 的 `beacon_fetch_resource_request_disables_streaming` 抓到。
- **3c**：`bench.py ipc` 加 `cookie-round-trip-while-loading`，頁面的 `finish()`（不計時）問 iframe 載入了幾個、要它停在一個載入的結尾，所以瀏覽器關掉時沒有載到一半的；`ipc_test.py` 加 iframe 的 script 不在、iframe 準備好之後沒有再載入完的是錯誤（18 個測試）。

### `test.py boundary`

`ci` profile。

| 什麼時候 | 結果 |
| --- | --- |
| 1b（`script image sync-xhr worker`） | `script-over-a-message`、`script-gzip`、`script-stalled`、`script-left-behind`、`image-over-a-message`、`image-removed`、`images-at-once`、`worker-sync-xhr-over-a-message` 從 `browser-memory`（或結束 renderer）變成通過；`images-at-once` 原本時有時無地結束 renderer（佇列滿），連跑 4 次都通過，renderer 約 1,060 MiB；新的 `image-past-the-renderers-limit` 通過（Chrome for Testing 152 也是） |
| 1c | 整套 66 個，`long-window-name` 以外都照預期：它非預期地通過（Browser 長了 122 MiB，上限 128 MiB），和 RFC 0211 從第 2a 段起記的一樣，不是這裡改的；`--explore 20` 20 個都照預期 |
| 2a | `sync-xhr-over-a-message` 通過（Browser 長了 19 MiB，原本到 128 MiB 就失敗） |
| 2b | 整套 66 個，`long-window-name` 以外都照預期；`worker-scripts-stalled` 通過（Browser 長了 34 MiB）；新的 `worker-script-over-a-message` 通過（Browser 長了 16 MiB，renderer 最多 702 MiB；Chrome for Testing 152 也通過，長了 32 MiB） |
| 3a（`blob object`） | 都照預期；`blob-fetch-over-a-message` 照放回去的預期（登記送不出去），每一個 renderer 的 `blobs` 最多 0 |
| 3c | 整套 67 個，`long-window-name` 以外都照預期（它照舊非預期地通過，Browser 長了 122 MiB）；200 MiB 的 `<script>`、同步 XHR、worker 的主 script 的 Browser 長 14 到 21 MiB，`images-at-once` 72 MiB（renderer 1,056 MiB），`image-past-the-renderers-limit` 的 renderer 1,121 MiB；`blob-fetch-over-a-message` 照預期失敗；每一個 renderer 的 `blobs` 最多 0 |

每一段的 renderer 的 body 預算最多 0（1b 讀滿門檻的開頭還記在上面時是 0.5 MiB，`images-at-once` 2.3 MiB；3a 拿掉這一項）。

### `bench.py ipc`

AMD Ryzen AI 9 HX 370，接電源，每邊 5 次輪流，每次 10 個值；中位數（95% 區間）。

1c 量門檻：`--against 0215-threshold-0`（`9f603133`，1b 的 commit 上只把 `net` 的門檻改成 0、一律開 pipe 的暫時 commit，只在本機，量完刪掉）。照第 9 條的規則（一律開 pipe 在任一個 case 比較慢、而且區間不重疊才留門檻），兩個新的 case 的區間都重疊，改成一律開 pipe（它和目標 5 原本的「訊息數和複製次數不比今天多」衝突，問了使用者，確認照規則）。

| case | 單位 | 一律開 pipe（門檻 0） | 留門檻（512 KiB） | 留門檻的時間 ÷ 一律開 pipe 的 |
| --- | --- | --- | --- | --- |
| `fetch-body` | MiB/s | 2782.6（2644.6–2909.1） | 2819.4（2689.1–2963.0） | 0.99 |
| `script` | MiB/s | 1045.8（1012.7–1066.7） | 1059.6（1025.6–1066.7） | 0.99 |
| `small-scripts` | µs | 177.0（175.0–180.5） | 181.7（174.5–192.5） | 1.03 |
| `medium-scripts` | MiB/s | 912.6（888.9–944.9） | 1000.0（930.2–1025.6） | 0.91 |
| `frame-round-trip` | µs | 31.2（30.8–31.8） | 30.7（30.0–31.4） | 0.98 |
| `cookie-round-trip` | µs | 12.1（11.9–12.2） | 12.3（12.0–12.6） | 1.02 |
| `post-message` | MiB/s | 1608.0（1584.2–1624.4） | 1596.0（1576.4–1616.2） | 1.01 |

3c 和改之前比：`--against 506a95fc`（`main`，只有這份 RFC 的草稿；`../machopo-against`，build 在 `target/against`）。

| case | 單位 | 改之前（`506a95fc`） | 這份 | 這份的時間 ÷ 改之前的 |
| --- | --- | --- | --- | --- |
| `fetch-body` | MiB/s | 2909.1（2711.9–3047.6） | 2831.9（2666.7–2935.8） | 1.03 |
| `script` | MiB/s | 952.4（919.5–987.7） | 1081.1（1039.0–1095.9） | 0.88 |
| `small-scripts` | µs | 177.2（174.0–179.5） | 177.0（175.5–179.0） | 1.00 |
| `medium-scripts` | MiB/s | 1030.1（1000.0–1052.6） | 944.9（923.1–960.0） | 1.09 |
| `frame-round-trip` | µs | 30.1（29.6–31.0） | 30.6（30.0–31.0） | 1.02 |
| `cookie-round-trip` | µs | 12.1（11.9–12.4） | 12.2（12.0–12.6） | 1.00 |
| `cookie-round-trip-while-loading` | µs | 15.0（13.5–16.7） | 15.5（14.2–16.8） | 1.03 |
| `post-message` | MiB/s | 1561.0（1553.4–1584.2） | 1584.2（1576.4–1600.0） | 0.99 |

吞吐量的三個再跑一次（每邊 5 次）：`medium-scripts` 1034.5（1000.0–1052.6）對 983.6（960.0–991.7），1.05；`script` 975.6（941.2–1000.0）對 1059.6（1025.6–1081.1），0.92；`fetch-body` 2831.9（2758.6–2882.9）對 2612.3（2539.7–2782.6），1.08。

- **判斷**（第 4 條的規則）：`medium-scripts`（48 個 256 KiB 的 script）兩次都比改之前慢、區間不重疊（中位數 9%、5%）。`script`（8 MiB）兩次都比改之前快、區間不重疊。`fetch-body` 走的路這份沒有改，區間重疊（同一個版本每次之間就差很多，RFC 0211 記過）。兩個分頁的 `cookie-round-trip-while-loading` 和改之前重疊：別的網站的 iframe 下載時，cookie 的來回兩個版本都多約 3 µs。
- **取樣**（`perf`，user space 的 cycles，`medium-scripts` 每次 52 個 iteration，兩個版本各兩次；腳本只在本機，沒有進 repo）：Browser 的 IO thread 從約 39M 到約 260M cycles，renderer 的 IO thread 從約 110M 到約 270M，多的大部分是 memmove：Browser 把 pipe 的位元組複製進送出去的 frame（`Endpoint::feed_pipes`），renderer 把收到的 frame 複製進這一側的 pipe（`Producer::try_write`）。這兩次是 data pipe 自己的複製，共用記憶體的 ring 拿掉的就是它們。network service 的 thread 兩個版本一樣。renderer 的 main thread 多約 7.6%（約 1,570M 到 1,690M），分散在 UTF-8 的檢查、算行尾、memmove、配置這些地方，沒有單一的來源，原因沒有查到。V8 的 scanner 的 `CopyChars<unsigned char, unsigned short>` 兩個版本都有（把 one-byte 的原始碼讀進它自己的 buffer），不是這份造成的。
- **決定**：照規則，吞吐量變差時先拿掉從 frame 讀出來的那次複製再量。2026-12-15 使用者確認接受這個差，不在這份做，和 ring 在另一份一起考慮（`README.md` 第 4 條）。

同一個 1c 之前先對 Chrome for Testing 152 跑了一次（`--runs 1`，`medium-scripts` 還是一次 16 個）：`small-scripts` machopo 每個 script 204.8 µs、Chrome 612.0 µs；`medium-scripts` 778.5 MiB/s、Chrome 277.1 MiB/s；`script`（8 MiB）846.6 MiB/s、Chrome 544.2 MiB/s。

### WPT

| 什麼時候 | 目錄 | 結果 |
| --- | --- | --- |
| 1c | `fetch/`、`xhr/`、`workers/`、`html/semantics/scripting-1/`、`css/css-fonts/`（1,847 個測試、18,240 個子測試） | 非預期地通過 7 個，再跑 3 次都一樣，照跑到的改了 `.ini`（拿掉 5 個檔案、2 個檔案各拿掉一個子測試）：`html/semantics/scripting-1/` 的 `module/instantiation-error-8.html`、`moving-between-documents-during-evaluation.html`、`template-for/template-for-reverse.html`；`workers/semantics/` 的 `encodings/003.html`、`xhr/005.html`、`structured-clone/dedicated.html` 和 `shared.html` 的一個子測試 |
| 2a | `xhr/`（434 個測試） | 照預期（下面的 `send-content-type-string.htm` 除外） |
| 2b | `workers/`、`xhr/`（770 個測試） | 照預期（同上） |
| 3a | `FileAPI/`、`fetch/api/basic/`、`fetch/range/blob.any.js`、`fetch/orb/`、`fetch/corb/`、`html/cross-origin-opener-policy/`、`html/cross-origin-embedder-policy/`、`html/browsers/browsing-the-web/navigating-across-documents/`、`workers/`、`eventsource/`（1,104 個測試、5,725 個子測試） | 非預期地通過 4 個子測試，再跑 3 次都一樣，拿掉三個 `.ini`：`FileAPI/url/url-lifetime.html`（「Terminating worker revokes its URLs」「Removing an iframe revokes its URLs」）、`navigating-across-documents/abort-document-load.html`、`redirect-to-unparseable-url.html` |
| 3b | `beacon/`（16 個測試、96 個子測試） | 照預期 |

非預期地通過的都沒有確認是不是這份造成的：WPT 從 2026-12-11 起不在每天的 CI 上，那些 `.ini` 是 11 月或 12-10 寫的，之間別的 RFC 可能已經讓它們通過；要確認得在這份之前的版本上建一份再跑，沒有做。`url-lifetime` 的兩個和 `blob:` 的載入有關，可能是 3a。每一次都有的：`xhr/send-content-type-string.htm` 的「Content-Type 1」非預期地通過、「Content-Type 2」非預期地失敗（RFC 0211 的 `progress.md` 記過，兩個 iframe 哪一個先 `load` 決定子測試的編號，在這份之前的 `f7daec02` 上也一樣，沒有改 `.ini`）。`fetch/api/cors/cors-keepalive.any.html`、`replace-before-load/iframe-src.html`、`workers/baseurl/alpha/xhr-in-moduleworker.html` 是 `.ini` 列著的 known intermittent。

### 不穩定的測試

- `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（1c）和 `browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`（3a）各失敗一次：`open profile: InUse`，`docs/test-gaps.md` 記著的同一個原因（結尾等 renderer 的 `wait_for_shutdown`，這份沒有改）；再跑都通過。
- `shell` 的 `hot_paths::a_large_script`，merge 前 rebase 到 `main`（`f50296eb`）之後跑整個 workspace 時失敗一次：1 MiB 的 script 的三種複製量到 1023 KiB，不是 1024 KiB。原因是這份造成的：測試只算 1 KiB 以上的單次複製（排除每則訊息自己幾十 bytes 的 frame），而 1c 之後這個 body 走 data pipe，一段多大照網路讀到的，機器忙時有一段不到 1 KiB，不算進去，就差一格。改成和 `a_streamed_body` 一樣用 MiB 數：要守的（三次複製、沒有一段走 region、沒有多複製一次）照舊看得到。1 KiB 的 `small-script` 沒有這個問題：測試伺服器一次寫出開頭和 body，loopback 上 body 是一整段到的。改了之後整個 `shell` 的整合測試（1,062 個）連跑三次都通過。

### 每個階段結束的檢查

每一步都跑了改到的 crate 的測試、clippy（`-D warnings`）、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check`、`test.py tla --crate protocol`；改了壓力測試的工具時 `boundary_test.py`（39 個），改了 `bench.py ipc` 時 `ipc_test.py`。每個階段做完時跑整個 workspace（`cargo test --workspace --no-fail-fast`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`），都通過：

| 階段 | `cargo test --workspace` |
| --- | --- |
| 1 | 70 個測試 binary，7,659 個通過、2 個 ignored |
| 2 | 70 個，7,668 個通過、2 個 ignored |
| 3 | 70 個，7,672 個通過、2 個 ignored |
| merge 前（rebase 到 `main` 的 `f50296eb` 之後） | 70 個，7,703 個通過、1 個失敗（上面的 `hot_paths::a_large_script`，改了之後 `shell` 的整合測試都通過）、2 個 ignored；clippy、fmt、`sanity.py` 和 `protocol_overview.py --check` 都通過 |
