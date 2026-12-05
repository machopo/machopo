# RFC 0159 的進度：V8 低優先權的 foreground task 排在其他工作之後

開始日期：2026-12-05。
完成日期：2026-12-05（Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain，fork 用它自己釘的 1.91.0）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 優先權從 rusty_v8 傳到 `base::sequence_manager`；main thread 和 worker 的低優先權 platform task 排在其他到期的 task 之後 | 完成（fork 是 `aa4bd6e`，release `machopo-v152.2.0-35`，見「做過的檢查」的「release」） | 2026-12-05 |

## 驗收

實作和 mutation test 時連結的是從 fork 的 checkout 編的 V8（`python3 scripts/ci.py v8 --profile release`，`export RUSTY_V8_ARCHIVE=$PWD/../third_party/rusty_v8_artifacts`）；`machopo-v152.2.0-35` 起 prebuilt 的 V8 有傳優先權的 C++，更早的 prebuilt 上 `bindings` 和 `dom_js` 的這幾個測試會失敗。

| 項目 | 怎麼驗證 |
| --- | --- |
| fork 的 platform 把 task runner 的優先權傳給 embedder：V8 預先做的 scavenge 是 `UserVisible`、不可巢狀、不延後，`Atomics.waitAsync` 的通知是 `UserBlocking`；覆寫了新 method 時原本的四個不被呼叫 | `cargo test --manifest-path ../third_party/rusty_v8/Cargo.toml --features v8_enable_pointer_compression --test test_custom_platform_priority` |
| 新 method 的預設實作把每個 task 交給 upstream 原本對應的那一個 `post_*`；優先權照 V8 的值讀，不認得的當最急的 | `cargo test --manifest-path ../third_party/rusty_v8/Cargo.toml --features v8_enable_pointer_compression --lib platform::`（沒覆寫新 method 的 embedder 照舊：同一個指令加 `--test test_custom_platform`） |
| 低優先權的 queue 讓給其他 queue 的 task（比它晚 post 的也是），自己裡面照 post 的順序；只要它時取得到；還沒到期的延後 task 不擋它，到期的擋；延後的低優先權 task 到期後還是低優先權 | `cargo test -p base sequence_manager` |
| V8 預先做的 scavenge 的 task 在低的那一級等，抽一般的那一級不跑它；`FinalizationRegistry` 的 cleanup 在一般的那一級，抽低的那一級不跑它；waker 帶著對的優先權（設 waker 之前就在等的、之後才貼的） | `cargo test -p bindings --test it platform_tasks` |
| host 的優先權和 V8 那一側的對應，兩個方向 | `cargo test -p dom_js --test it platform_tasks_through_the_engine_by_priority` |
| main thread：低優先權的 platform task 排在其他到期的 task 之後（DOM 的 task、到期的 timer、一般的 platform task），script 停在斷點時不取；每一級「同時只排一個」各自算；延後的照它的優先權 | `cargo test -p renderer --lib lower_priority_platform_tasks_wait_for_the_other_tasks` |
| worker：同上 | `cargo test -p renderer --lib a_workers_lower_priority_platform_tasks_wait_for_its_other_tasks` |
| 一般那一級的整條路沒壞：頁面和 worker 裡 `FinalizationRegistry` 的 callback 在 GC 之後跑 | `cargo test -p shell --test it a_finalization_registrys_callback_runs_after_a_gc` |
| Speedometer：計時區間裡 task 觸發的 scavenge 變成 0 次，取樣的 GC 43 → 33 ms，合計 −2.2%（「做過的檢查」的「Speedometer」） | `python3 scripts/bench.py speedometer`、`--sample`、`--trace`，照 `details.md` 的方法數 trace 裡的 `MinorGC`；`python3 scripts/bench.py speedometer --against main --runs 5` |

## 做過的檢查

只有一步，都在 2026-12-05、上面寫的平台上做。

**新的測試**：上面驗收表的每一列（fork 3 個、`base` 2 個、`bindings` 2 個、`dom_js` 1 個、`renderer` 2 個）。

**mutation test**（`test.py mutate` 的三份 spec，在 `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` 底下跑；35 條都抓到。spec 在 RFC 完成時刪掉了，要看的話在 git 的歷史裡）：

- `base`（3 條，`sequence_manager` 的測試）：不看優先權；低的先取；同一級裡不看 post 的順序。
- `bindings`（6 條，`platform_tasks`）：`kUserVisible` 當成一般的；`kUserBlocking` 當成低的；task 都放進一般的那一級；抽的時候拿另一級的；叫醒時一律說一般的；設 waker 時不通知已經在等的低優先權 task。
- `dom_js`（4 條，`platform_tasks_through_the_engine_by_priority`）：兩個方向的對應各寫錯一邊。
- `renderer` 的 main thread（7 條，`lower_priority_platform_tasks_wait_for_the_other_tasks`）：低的貼到 `Internal`；那個 queue 的優先權是一般；`Spec::priority` 一律回一般；event loop 不取那個 queue；兩級共用一個「排了沒」；每次都貼；延後的低優先權 task 貼到 `Internal`。
- `renderer` 的 worker（3 條，`a_workers_lower_priority_platform_tasks_wait_for_its_other_tasks`）：低的貼到 `Internal`；queue 的優先權是一般；每次都貼。
- fork 的 Rust（9 條）：`kUserVisible` 讀成最急的、不延後的 task 說成延後的（`test_custom_platform_priority`）；預設實作的四個分支各換成別的 `post_*` 或丟掉、`kBestEffort` 讀成 `kUserVisible`、不認得的優先權當成最不急的（`platform::` 的單元測試）。
- fork 的 C++（3 條，每條重編 V8）：runner 一律說最急的優先權、platform 建 runner 時一律給預設的優先權（`bindings` 的 `platform_tasks`）；不可巢狀的 task 說成可以（`test_custom_platform_priority`）。這三條另外手動確認過是「編得過、測試失敗」：測試指令把重編和測試串在一起，編不過也會被算成抓到。
- 第一輪有一條沒抓到：預設實作丟掉不延後的 task。fork 原本的 `test_custom_platform` 只數「有收到 task」，V8 貼的大多是不可巢狀的那一種，少一種看不出來。補了 `platform::tests::the_default_hands_each_task_to_its_post_method`（不經過 V8，直接呼叫預設實作，看四種各到了哪一個），再跑抓到。
- 沒有列成 mutant、記在 `docs/test-gaps.md` 的：`EmbedderPlatform` 原本的四個 `post_*`（新的 platform 不呼叫，「只靠審查」）；renderer 的 loop 拿到低優先權的 task 時重設「排了沒」、照那一級去抽，和延後的 platform task（「能補、還沒補的測試空缺」）。

**從頭到尾確認一次**（trace，手動；不是 Speedometer）：一個頁面跑 200 次「animation frame 裡配置三萬個小陣列、再設 0 ms 的 timer」，`MACHOPO_TRACE` 的 trace 裡 renderer main thread 的 `MinorGC` 照 slice 的先後分。改之前的 binary（同一天的 `main`）：配置觸發的 61 次都在 animation frame 裡，task 觸發的 40 次**都在 animation frame 和它的 timer 之間**；改之後：配置觸發的 61 次一樣，task 觸發的 40 次**都在 timer 之後**。腳本是臨時的，沒有放進 repo。

**不穩定的測試**：`bindings` 和 `dom_js` 的新測試要 V8 真的貼出預先做 scavenge 的 task，它什麼時候貼是 V8 決定的（新生代用到 80%），所以測試一直配置到它出現為止（上限 400 萬個小物件），不假設新生代多大。兩個 binary 各重複跑 150 次沒有失敗；`test.py matrix` 的每一組 V8 旗標（`--minor-ms`、`--single-threaded-gc`、`--no-memory-reducer`、`--stress-compaction`、`--gc-interval=200`……13 組）各跑 5 次通過。V8 照自己的時間 GC 的那幾組（`v8_gcs_at_its_own_times`）測試直接跳過：scavenge 在 task 之前就做了。`cargo test --workspace` 第一次跑時 `shell` 的 `script::an_idle_deadline_is_the_callbacks` 失敗一次（parent 的 callback 的 `timeRemaining()` 不在 (0, 50]），單獨跑 40 次、整個 `shell` 的 binary 跑一次、整套再跑一次都過：是先前幾份 RFC 的 `progress.md` 記過的那一項（機器忙時 idle callback 的期限用完），這份 RFC 沒有改 idle callback 什麼時候跑。

**Speedometer**（2026-12-05，使用者要求；Linux x86_64，AC 電源，`perf` profile，連結本機編的 V8；Chrome for Testing 152.0.7977.82）：

- **和改之前的版本輪流**（`--against`，`main` 的 `d9c1c0a` 對工作目錄，各 5 次、每次 10 個 iteration）：20 個 suite 的中位數合計 944.2 → 923.8 ms（−20.4 ms，−2.2%），幾何平均 −2.3%，19 個 suite 變快（TodoMVC-React-Redux +0.2%）；變最多的是 Charts-observable-plot −4.9%、Editor-CodeMirror −4.6%、Charts-chartjs −4.6%、TodoMVC-Vue −4.0%、NewsSite-Nuxt −3.8%。記憶體的高峰每個 suite −5.5% 到 +1.3%。兩個版本的 `third_party.toml` 只差 rusty_v8 的 `rev`，`--against` 的檢查不讓跑，所以用臨時的腳本跳過那個檢查：舊版本對著 fork 的新 commit 編，新 method 的預設實作把 task 交回它覆寫的那四個，行為和原本一樣。
- **取樣**（`--sample`，計時區間裡 renderer main thread 的樣本照類別分，每個 iteration、20 個 suite 合計）：GC 43.2 → 32.7 ms（Chrome 16.0）。照 stack 再分：platform task 底下的 10.5 → 0.2 ms（scavenge 9.2 → 0）；配置觸發的 11.8 → 11.9 ms（scavenge 8.6 → 8.5）；stack 裡有 DOM heap（elise）的（配置、barrier、sweep）15.5 → 14.1 ms（其中 9.4 ms 在 TodoMVC-jQuery）。和 Chrome 的比（幾何平均）這一次是 1.324，改之前同一天的是 1.380；兩次不是輪流跑的，Chrome 自己的合計差 1.2%，所以整體的效果以上一項為準。
- **trace**（`--trace`，renderer main thread 的 `MinorGC` 照 runner 的 mark 切的計時區間分，每個 iteration、20 個 suite 合計；用修好的讀取器重算，見下面「找到的問題」）：

  | | 配置觸發、區間裡 | task 觸發、區間裡 | task 觸發、兩個 test 之間 |
  | --- | --- | --- | --- |
  | machopo，改之前 | 16.2 次、11.3 ms | 9.1 次、14.4 ms | 6.0 次、8.7 ms |
  | machopo，改之後 | 16.6 次、10.5 ms | 0 次 | 11.2 次、18.3 ms |
  | Chrome | 21.8 次、11.4 ms | 0 次 | 21.5 次、17.1 ms |

  改之後和 Chrome 一樣，task 觸發的沒有一次落在計時區間裡。取樣少的 10.5 ms 比 trace 的 14.4 ms 少，兩個量的不是同一件事：取樣只算 main thread 在 CPU 上的時間，trace 的 slice 是整段的牆上時間（scavenge 有在別的 thread 平行做、main thread 在等的部分）；差的是不是都在這裡沒有另外確認。
- 分析的腳本是臨時的，沒有放進 repo。

**找到的問題**（不是這份 RFC 造成的）：

- **量測工具讀 trace 時把 slice 解得太早**（修了，`scripts/bench/common.py` 的 `perfetto_track_packets`）：先前記的「User Timing 的 mark 比做它的 slice 晚約 0.9 ms」不是瀏覽器的問題。Perfetto 把一個 sequence 的每個封包都寫成「離上一個封包多久」，只帶 track descriptor 的封包也是（`TrackEventInternal::NewTracePacket`）；讀取器只在有 track event 的封包才往前推時鐘，所以每個 descriptor 帶的那一段時間被丟掉，它之後的 slice 都早了那麼多。mark 用的是絕對時間，不受影響，看起來就像 mark 晚了。machopo 的 main thread 是 thread 的 descriptor 那一次（process 起來到第一個事件之後約 0.8 ms，同一次執行裡固定）；別的 thread 可以差到 28 ms；Chrome 的 main thread 每個新的 track 累積一點，一個 suite 到最後約 4 ms。修了之後 mark 落在做它的 slice 裡（離 slice 開頭的中位數 0.06 ms，在 `performance.now()` 的 100 µs 以內）。新的單元測試 `test_a_packet_without_an_event_moves_the_incremental_clock`（拿掉修正會失敗）；`speedometer_test.py`、`blink_perf_test.py`、`gc_bench_test.py`、`census_test.py` 通過。影響到的舊數字：`details.md` 的「實測」裡 Chrome 計時區間裡 task 觸發的 1.4 次其實是 0 次，machopo 的 9.6 次是 9.1 次（上面的表是重算過的）；`--trace` 的 `phases.md` 各階段的合計在兩次錄的起伏以內（改之後的 binary，舊讀取器和新讀取器各錄一次：script 492.6 和 496.6 ms，GC 13.2 和 13.0 ms）。`--sample` 的區間是照 mark 切的、樣本用自己的時鐘，不受影響。
- **`scripts/bench/raster/raster_test.py` 有兩個測試失敗**（`test_a_page_scrolled_and_resized`、`test_a_renderer_in_a_process_of_its_own`），讀取器修正之前就失敗，沒有修：前一個在修正之前是某個數量是 0，修正之後走到 `raster_threads` 是 3、預期 2；後一個是 Browser 的 `SharedImage::StageTexture` 在 scroll 的階段是 0 次。這份 RFC 沒有動到 raster 和 Browser 的這些地方；有沒有在 `main` 上失敗沒有另外確認。

**release**（2026-12-05）：fork 的 `aa4bd6e`（含 `src/machopo.rs`、`src/scope.rs` 的排版）打成 `machopo-v152.2.0-35`；`RUSTY_V8_MIRROR_TAG` 換過去，`third_party.toml` 的 `rev` 拿掉，`python3 scripts/ci.py third-party` 通過。不設 `RUSTY_V8_ARCHIVE`、對著下載的 Linux release 的 prebuilt：`cargo test -p base -p bindings -p dom_js -p renderer -p shell` 通過（1983 個通過、1 個 ignored），驗收表裡對著 `-34` 會失敗的那三個測試在裡面。換 tag 的時候只有 Linux release 的 job 編好了，沒有等另外四個；收尾時 macOS release 也好了，Linux debug、macOS debug 和 Windows release 還在編：在那幾個平台上要等檔案上傳了才抓得到。

**跑過的檢查**：實作做完時（連結本機編的 V8）和換到 `machopo-v152.2.0-35` 之後（對著下載的 prebuilt）各跑一次，結果一樣：`cargo test --workspace`（63 個 binary，6118 個通過、1 個 ignored）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`，都通過；fork 的 `cargo test --features v8_enable_pointer_compression --lib platform:: --test test_custom_platform --test test_custom_platform_priority`（4 個）通過。`test.py matrix` 和 `fuzz` 整套由 CI 跑（merge 之後手動開始一次 `gc.yml`）。
