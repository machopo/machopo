# RFC 0250 的進度：GPU process

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 GPU process 起得來（沒有平台視窗；renderer 的 frame 經過 Browser） | ✅ | 2026-12-20 |
| 2a 授權變成訊息，檢查搬到 Viz（frame 照舊經過 Browser） | ✅ | 2026-12-20 |
| 2b renderer 直連 | | |
| 2c 收尾：拿掉第 1 階段的複製、fuzzer、量測 | | |
| 3 macOS 的視窗：交畫面和 VSync | | |
| 4 macOS 的 sandbox | | |
| 5 當掉、卡住、重開；macOS 的預設換過來 | | |
| 6 Linux | | |
| 7 Windows | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Browser 啟動真的 GPU process（測試把自己的執行檔再跑一次）：登記 sink、送 frame 和 shared image（像素放進通道的 region）、讀回截圖看像素；client 收到 Viz 對它說的（`BeginFrame`、像素還回來）；sink 的 client 的一端註冊時留著、invalidate 和沒送出去時放掉；machopo 結束時 GPU process 自己結束、不算失敗 | `cargo test -p browser --test it gpu_process::` |
| GPU process 不在了、送了不是 Viz 的訊息、hit test 超過上限時是 Viz 畫不了（`GpuFailed` 一次），GPU process 當場 kill、不等 | 同上的 `a_gpu_process_gone_or_bad_is_viz_failing` |
| 沒有平台視窗的瀏覽器用 GPU process（`machopo --type=gpu`）畫：點得到網頁的元素（hit test 從 GPU process 來）、截圖是畫出來的；給錯執行檔時啟動失敗；不給時沒有 GPU process | `cargo test -p shell --test it windowless::viz_in_a_gpu_process_draws_the_window` |
| 開關：`--gpu-process`、`--in-process-gpu`、`--single-process` 的組合，互相衝突的是錯誤；有平台視窗時 `--gpu-process` 以 2 結束 | `cargo test -p shell --bin machopo where_viz_runs` |
| Viz 告訴 Browser 的（hit test 4,096 個 region、字串 1 KiB、截圖 `MAX_COPY_OUTPUT_BYTES`）和 Browser 告訴 GPU process 的（shared image 一塊 tile）有上限，超過的建不出來也讀不出來；每個 variant 過得去 | `cargo test -p protocol --test it boundary::`、`cargo test -p protocol --lib bounded::` |
| GPU process 送給 Browser 的任何訊息（照型別產生、名字大多是 Browser 告訴 Viz 的，或原樣的位元組）都不讓 Browser panic；Viz 失敗、壞訊息結束 GPU process，之後它送的沒有人收 | `cargo test -p browser --test it gpu_message_fuzz::`；`python3 scripts/test.py browser fuzz` |
| 情境、reftest、WPT 用 `--gpu-process` 跑，結果和 thread 一樣 | `python3 scripts/test.py scenarios --gpu-process`、`python3 scripts/test.py reftest --gpu-process`、`python3 scripts/test.py wpt --gpu-process <目錄>` |
| renderer process 送給 Viz 的照 Browser 告訴 Viz 的授權查（兩種模式都是）：sink 是那個 process 的才收；嵌的 surface（quad、hit test、等著的）要是給過的 token，撤銷之後還在路上的照收、frame 說聽到了才放掉；退休的 sink 的訊息丟掉，process 回 ack 之後再送的是壞訊息；Viz 查到的告訴 Browser、Browser 結束那個 renderer、Viz 之後丟掉它送的；process 的兩端都結束了 Viz 才忘掉它的授權 | `cargo test -p viz --lib -- sink_auth:: thread::`、`cargo test -p browser --test it renderer_process::`、`cargo test -p browser --lib -- render_process_host:: web_contents::` |
| GPU 是 process 時 renderer 的 frame 不經過 Browser 的 IO thread：第 1 階段的複製拿掉了，renderer 從控制通道送 frame 給 Browser 是壞訊息（已決定的事項第 8 條） | 第 2 階段 |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 階段（2026-12-20，macOS 26、Apple M4）

**新的測試**：`browser` 的 `gpu_process::`（測試把自己再跑一次當 GPU process：真的 Viz 畫 frame 和 shared image、讀回像素、client 收到 `BeginFrame` 和還回來的像素、結束時 GPU process 自己以 0 結束；不是 Viz 的訊息、超過上限的 hit test、一啟動就結束的三種是 `GpuFailed`、當場 kill；client 的一端留著和放掉）；`shell` 的 `windowless::viz_in_a_gpu_process_draws_the_window`（`machopo --type=gpu`、點到網頁的元素、截圖的藍色正好是那個元素的像素數；給錯執行檔時啟動失敗；不給時沒有 GPU process）；`machopo` 的 `where_viz_runs`（開關的組合）；`protocol` 的 `boundary::what_viz_tells_the_browser_past_its_limits_isnt_read`、`what_the_browser_tells_a_gpu_process_is_its_message`、`viz::tests::the_longest_hit_test_list_is_as_long_as_its_bound`、`bounded::tests::bounded_shared_buffer_enforces_limits`；`browser` 的第三個 fuzzer `gpu_message`（`crates/browser/fuzz/fuzz_targets/gpu_message.rs`）和它的 harness `gpu_message_fuzz::`：GPU process 的另一端沒有東西（`GpuLauncher::Detached`，`GpuHost::deliver_from_gpu_process` 照通道讀的那樣解碼），harness 的測試是每一步做了它說的、Viz 失敗或壞訊息之後送的沒人收、照型別產生的訊息叫得出分頁的 sink（100 個 seed 有 59 個結束了分頁的 renderer）。

**mutation test**：41 條，抓到 40 條（spec 在 `mutants-stage1.toml`）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| `VizSender` 不留 client、invalidate 不放、送不出去的註冊不放；`FrameSinkClients` 不轉給 client；`ToGpu` 不帶 client | `gpu_process::`（`BeginFrame` 沒到、`Arc` 的計數） |
| hit test 的上限（建構、讀；從 GPU process 來的也是）、GPU 的字串不截、`BoundedSharedBuffer` 的上限（建構、讀） | `protocol` 的 `boundary::`、`bounded::`；`gpu_process::a_gpu_process_gone_or_bad_is_viz_failing` |
| GPU process：給 client 的和給 Browser 的目的地對調、通道結束時不叫 Viz 結束、給 Viz 的不轉 | `gpu_process::`（壞訊息、結束等不到、畫不出來） |
| `GpuHost`：結束時不關通道、當場 kill、不等、不 kill；失敗時等、不結束；Browser 自己關的算失敗、GPU process 的結束不算失敗；給 client 的、給 Browser 的丟掉 | `gpu_process::`（結束的時間、寫下的結束方式、`GpuFailed`）；「不 kill」的等到 GPU process 自己 90 秒後結束才失敗（94 秒） |
| `relay_to_viz` 不轉 | `renderer_process::` |
| `shell`：GPU process 不是用 `--type=gpu` 起的、`windowless` 和 `run` 不用給的執行檔、`--type=gpu` 不分派 | `windowless::viz_in_a_gpu_process_draws_the_window` |
| 開關：`--gpu-process` 和 `--single-process`、`--in-process-gpu` 一起收下、`--single-process` 不算 thread、視窗收下 `--gpu-process` | `where_viz_runs` |
| GPU process 的另一端沒有東西時：Viz 的訊息不給 client、交進來的不讀、壞訊息之後和 Viz 失敗之後留著、結束不說；通道讀到的不照目的地讀 | `gpu_message_fuzz::`；最後一條 `gpu_process::` |

- 沒抓到的一條：GPU process 收第二則 `INIT`（`take` 改成 `clone`）。Browser 只送一次，GPU process 信任 Browser；要測得有假的 Browser 拿著通道的另一端（`ipc` 成對建通道的方法各平台不同），記進 `docs/test-gaps.md` 的「只靠審查」。
- 沒排的：通道的設定（`gpu_channel::config` 的 `may_attach`、`peer_region_limit`）。放不進 region 的退回放在訊息裡，測試的訊息都小，只影響複製幾次；`MAX_COPY_OUTPUT_BYTES` 附近的截圖要 128 MiB 的輸出。`wgpu_renderer` 的輸出超過上限時不讀回（拿掉時讀回之後 `CopyOutputResult::new` 一樣給 `None`，只多花讀回的時間）。
- fuzzer 的入口把 `GpuChannelHost` 讀訊息的那一段分出來（通道的和交進來的共用），前面兩條的 `from` 跟著改了，那兩條（「失敗時等」「失敗時不結束」）重跑一次，都抓到。
- 測試因此補的：`rogue` 的 GPU process 原本在通道結束時自己結束，「不 kill」看不出來，改成一直留著；`viz_in_a_gpu_process_draws_the_window` 原本只跑情境，GPU process 被忽略時一樣過，加上給錯執行檔時啟動失敗、`gpu_process_id`。

**用 `--gpu-process` 跑**（`debug`，和 thread 的結果比）：

| 跑什麼 | 結果 |
| --- | --- |
| `python3 scripts/test.py scenarios --gpu-process` | 153 次，0 失敗（`gpu-crash` 在 GPU process 裡換新的 device） |
| `python3 scripts/test.py reftest --gpu-process` | 168 個，都和預期一樣 |
| `python3 scripts/test.py wpt --gpu-process css/css-transforms uievents pointerevents html/semantics/embedded-content/the-iframe-element` | 1,047 個測試、7,389 項；17 項非預期，都在 `the-iframe-element` 的 sandbox 的彈出視窗和下載（13 項非預期的通過、4 項逾時），同一個 build 用 thread 跑那個目錄也一樣（多一個逾時的 `iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html`）：和 GPU process 無關 |
| 手動：`machopo --remote-debugging-pipe --headless --gpu-process`，pipe 關掉 | GPU process 啟動、Viz 開始；machopo 結束時 GPU process 以 0 結束 |

**process 的邊界**：`python3 scripts/test.py boundary`（`ci`）84 個，1 個非預期：`canvases-past-the-regions-every-frame` 的 Browser 長了 141 MiB（預期 64 MiB 以內）。上一個 commit（`7398dde5`，這個階段之前）在 `../machopo-against` 編 `ci`、輪流各跑 3 次：上一個 commit 長 153、388、147 MiB，這個 branch 150、156、384 MiB，一樣失敗，不是這個階段造成的（引入它的這一份的量測是 28 到 34 MiB，之後的哪一個改動還沒找）。`python3 scripts/test.py browser fuzz`（各 5 分鐘，加了 `gpu_message` 之後）：`renderer_message` 162,271 次、`compromised_renderer` 127,339 次、`gpu_message` 380,321 次，沒有找到東西。

**檢查**：`cargo test --workspace` 8,667 個通過、0 失敗、2 個略過；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs、tla；`protocol_overview.py --check`；`sanity_boundary_test.py`。

### 第 2a 段（2026-12-20，macOS 26、Apple M4）

**新的測試**：`viz` 的 `sink_auth::`（7 個：sink 是 process 的才收；嵌入照 token 和撤銷的號碼，quad、hit test、等著的 surface 都查；退休的 sink 丟到 process 回 ack、ack 之後是壞訊息、epoch 0 不能放；process 的兩端都結束了才忘掉；退休的 sink 的嵌入跟著放掉、沒有的 sink 的嵌入不記；已撤銷的清單滿時給回來的 token 讓出位置；超過上限是壞訊息、只說一次）；`viz` 的 `thread::the_thread_takes_a_renderer_process_s_messages_as_it_was_let`（叫醒 thread 的那則和排在後面的都查）；`browser` 的 `render_process_host::tests::what_cant_be_right_is_refused_as_it_is_read`（IO thread 只做第一層）、`the_browser_numbers_what_it_tells_viz_a_process_s_sinks_may_embed`（Browser 編號、號碼用完時）；`renderer_process::` 的 worker-only 的測試加上 Viz 聽到 process 的兩端、別的都沒有；`gpu_message_fuzz::made_messages_name_the_tabs_renderer`（改名：Viz 的回報帶 process，100 個 seed 有 75 個結束了分頁的 renderer）；`protocol` 的 `boundary::` 加上三種理由、`FrameSinkFrom`、每種 `SinkGrant` 的來回。測試裡的假 Viz 也照 Viz 查：`browser` 的測試用 `checked_by_viz`（假的 Viz 本來就是自己的 thread，和 Viz 一樣），`shell` 的測試用 `CheckedByViz`（harness 自己 pump Viz，取訊息時同步查：多一條 thread 時 viz 和 host 兩條 channel 之間原本的先後變了，in-process 的兩個測試失敗）。

**mutation test**：49 條，第一輪沒抓到 3 條，補了測試之後都抓到（spec 在 `mutants-stage2a.toml`；最後 26 條用 `--keep-going` 一次跑完）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| Viz 的 sink：給的不記、退休時拒絕而不是丟、ack 別的時忘掉退休到底的、ack 之後還留著、epoch 0 照樣放、退休時留著它的嵌入、沒有的 sink 的嵌入也記 | `sink_auth::` |
| Viz 的嵌入：換 token 不撤銷舊的、給回來的還留在撤銷的清單、撤銷不留給路上的（一個、全部）、號碼不記（一個、全部）、frame 可以說聽到沒發生的撤銷、聽到了還放撤銷的、沒有嵌入的 sink 說聽到、任何 token 都放、撤銷的不放、hit test 和等著的 surface 不查、超過上限放行（一個、全部、之後的 frame） | `sink_auth::` |
| Viz 的拒絕：再說一次、之後還收、超過上限的授權再說一次；process 的兩端只等一則、永遠不忘 | `sink_auth::` |
| Viz 的 thread：叫醒的那則、排在後面的不查；拒絕不告訴 Browser；shared image 超過上限的回報帶 Browser 自己的 process | `thread::`、`viz` 的 `--lib` |
| Browser：local root 的 sink 不告訴 Viz；退休時自己還留著嵌入；號碼（換 token 不編、給回來也編、撤銷沒給的也編、全撤銷沒有的也編、號碼繞回）；不送 `HostGone`；renderer 的訊息當成 Browser 信任的轉給 Viz；說不通的也轉 | `render_process_host::` |
| Browser 的 IO thread 不送 `ChannelGone` | `renderer_process::`（worker-only 的那個） |
| Viz 的回報：Browser 自己的 process 也結束 renderer、理由換成別的；fuzzer 的 harness 丟掉 Viz 的回報 | `web_contents::tests::what_viz_tells…`、`gpu_message_fuzz::` |
| GPU process 的通道：renderer 的 shared image 當成 Browser 信任的寫出去、讀進來 | `protocol` 的 `boundary::` |
| headless（reftest、testharness 的 driver）不查 | `shell` 的 `site_per_process::`（87 秒） |

- 第一輪沒抓到的三條：
  - Viz 退休 sink 時不放掉它的嵌入：ack 時另外整理一次表，看不出來（舊的 `SinkAuth` 退休時是撤銷嵌入、ack 時整理；現在退休的 sink 的訊息在看嵌入之前就丟掉，整理變成重複的）。改成 Viz 只為 process 現有的 sink 記嵌入、拿掉 ack 時的整理，補 `what_a_sink_may_embed_goes_with_the_sink`（看表），多一條「沒有的 sink 的嵌入也記」。
  - 給回來的 token 不從撤銷的清單拿掉：`RetiredSet` 對同一個 key 再撤銷時換成新的號碼，所以只差在它佔著一格直到 ack，清單滿時守規矩的 process 會被當成超過上限；補 `a_token_let_again_gives_up_its_place_among_the_revoked`。
  - 被拒絕過的 process 超過上限的授權再告訴 Browser 一次：`past_the_revocations_kept_the_process_is_refused` 加上「只說一次」。

**用 `--gpu-process` 跑**（`debug`）：

| 跑什麼 | 結果 |
| --- | --- |
| `python3 scripts/test.py scenarios --gpu-process` | 153 次，0 失敗 |
| `python3 scripts/test.py reftest --gpu-process` | 168 個，都和預期一樣 |
| `python3 scripts/test.py wpt --gpu-process css/css-transforms uievents pointerevents html/semantics/embedded-content/the-iframe-element` | 1,047 個測試、7,389 項；17 項非預期，都在 `the-iframe-element` 的 sandbox 的彈出視窗和下載（15 項非預期的通過、2 項逾時），和第 1 階段記的是同一批 |

**不穩定的測試**：`shell` 的 `webdriver::frames_of_another_site_are_worked_in` 在整個 `webdriver::` 平行跑時失敗（點跨網站 iframe 裡的按鈕時回 `element not interactable`，「the element isn't in view」），連跑三次都是；單獨跑、`--test-threads=1` 都過，整個 `cargo test -p shell` 的三次兩次失敗。第 1 階段的 commit（`4053774d`）和這份 RFC 之前（`7398dde5`）用同樣的方式跑也失敗：不是這份 RFC 造成的，原因還沒查。比對時在另一個 worktree 共用這裡的 `target/` 編舊的 commit，回來之後這棵樹的 workspace 的 crate 被當成已經編好（path 的 crate 的 metadata 不含 checkout 的路徑，fingerprint 看修改時間），`touch` 原始碼重編才對；要比對舊的 commit 時用自己的 target 目錄（第 1 階段的 `../machopo-against` 就是）。

**檢查**：`cargo test -p protocol -p viz -p browser -p shell`：`protocol` 115 + 25 + 8 個（doctest）、`viz` 191 個、`browser` 348 + 455 個、`shell` 128 + 17 + 1,122 個，都通過，但上面那個不穩的 `webdriver::` 在最後一次失敗（1,121 個通過）；`cargo fmt --check`；`cargo clippy -p protocol -p viz -p browser -p shell --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、tla、docs；`protocol_overview.py --check`。整個 workspace 的檢查在 2c 做完時跑。
