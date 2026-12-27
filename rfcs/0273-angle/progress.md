# RFC 0273 的進度：ANGLE，和它畫的圖怎麼給 Viz

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26
完成日期：2026-12-27（Linux：Radeon 890M，和 CI 的 lavapipe；macOS 26：M4；Windows 11：RX 7900 XTX 和 WARP。最後一段動到的共用程式沒有在 macOS 上重跑，見「沒有試的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a fork 的腳本，Linux 編得出來 | ✅ | 2026-12-26 |
| 1b fork 的 CI，三個平台都編得出來、畫得對，和 V8 沒有同名 | ✅ | 2026-12-27 |
| 1c 第一個 release（`machopo-v8195-1`） | ✅ | 2026-12-27 |
| 2 crate `gl_angle`，和下載用的 `prebuilt` | ✅ | 2026-12-27 |
| 3a `gl_angle`：畫進別人配的 dmabuf，給「畫好了」的記號，指定顯示卡 | ✅ | 2026-12-27 |
| 3b `viz_platform`：配兩邊都用的圖，Viz 等記號、還回去 | ✅ | 2026-12-27 |
| 3c WebGL 的 thread，GPU process 啟動時打開 ANGLE | ✅ | 2026-12-27 |
| 3d Viz 不複製就畫，在 sandbox 裡 | ✅ | 2026-12-27 |
| 3e 啟動的代價，文件，整段的檢查 | ✅ | 2026-12-27 |
| 4 macOS | ✅ | 2026-12-27 |
| 5 Windows | ✅ | 2026-12-27 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| ANGLE 的 fork | 從一份全新的 clone 編得出來，不用裝 `depot_tools` | fork 的 `python machopo/build.py` |
| | 連結進 Rust 的程式，在兩條 thread 上各畫一個三角形，每個像素都對；WebGL 的規則是開著的（拿程式的記憶體當頂點會被拒絕） | 同一支腳本最後跑的 `machopo/smoke.rs` |
| | EGL、OpenGL ES 的函式以外，沒有一個名字沒加前綴 | 同一支腳本，有漏的就停 |
| | 每天的 CI 說得出 ANGLE 舊了 | `python3 scripts/ci_angle_test.py`；對真的伺服器跑 `python3 scripts/ci.py angle --check` |
| `gl_angle` | 從 release 下載、驗證、連結，在畫面外畫得出三角形 | `cargo test -p gl_angle`，不設 `MANGLE_DIR` |
| | 同時拿兩個 context、丟掉正在用的、拿到別的 thread：編譯不過 | 同上，文件測試 |
| | 讀過緩衝區的結尾看不到別的 context 的；出錯的那個 context 失效時，別的照樣能畫 | 同上，`a_draw_beyond_the_buffers_end_sees_nothing_of_anothers` |
| 圖給 Viz | ANGLE 畫的，Viz 不複製就顯示，每個像素都對：Linux 上每種排法，macOS，Windows | `cargo test -p viz webgl`；加 `MACHOPO_GPU_ADAPTER=cpu` 再跑一次，Linux 上是 lavapipe（CI 走的那條），Windows 上是 WARP |
| | Viz 的 GPU 等 ANGLE 的記號 | `cargo test -p viz_platform shared_texture` |
| | 新的圖是透明的 | Linux、Windows：`cargo test -p viz webgl`；macOS：`cargo test -p viz_platform shared_texture` |
| sandbox | 在 GPU process 的 sandbox 裡建 context、編 shader、配圖、畫、顯示；macOS 上連打開 ANGLE 也在裡面 | Linux、macOS：`cargo test -p shell --test it webgl::` |
| | 同上，Windows：device 先開好，ANGLE 在沒有權限的那條 thread 上打開 | `cargo test -p shell --test webgl_sandbox_windows`（顯示卡和 WARP 各一次） |
| 打開驅動 | 打開時 GPU process 不見了，下一個不開；第一次用到才打開的也是 | `cargo test -p browser --lib gpu_host::` |
| | `--webgl` 時一整個 `machopo` 開得起來，截得到畫面；沒有它就不打開 | `cargo test -p shell --test it webgls_driver_is_opened_if_a_switch_says_so` |

## 做過的檢查

2026-12-26 到 12-27。Linux 是 Framework 筆電（Radeon 890M，Mesa 的 RADV，Fedora 45），macOS 是 M4（macOS 26），Windows 是 Windows 11（RX 7900 XTX）。

**測試**

| 平台 | 跑了什麼 | 結果 |
| --- | --- | --- |
| Linux，第 3 段做完時 | `cargo test --workspace` | 10,627 個通過、0 個失敗、14 個跳過 |
| macOS，第 4 段做完時 | 同上 | 10,604 個通過、0 個失敗、12 個跳過 |
| Windows，最後的程式（`ccede512`） | 同上，略過用顯示卡解影片的 | 10,600 個通過、0 個失敗、5 個跳過 |
| Linux 的 CI（lavapipe），最後的程式（`ccede512`） | `cargo test --workspace`，加上 lint 的全部 | 10,633 個通過、0 個失敗、13 個跳過 |
| 三個平台，各在自己那一段 | clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| Linux 和 macOS 的型別，在 Windows 上查的（`gl_angle`、`viz_platform`、`viz`，連測試） | `cargo clippy --target` | 沒有錯誤 |
| Linux | `test.py browser fuzz`，五支各 2 分鐘 | 沒有找到東西 |

**重複跑**，都沒有失敗：Linux 上 `viz` 的 `webgl` 836 次；macOS 上 `viz` 的 `webgl` 和 `gl_angle` 的 `metal` 各 321 次、`viz_platform` 的 `shared_texture` 94 次；Windows 上 `gl_angle` 的 `d3d11` 30 次、`viz` 的 `webgl` 20 次、sandbox 裡的 10 次、`shared_texture` 8 次。

**fork 編好的**：三個平台最後的程式都畫得對（Linux 用 lavapipe，Windows 用 WARP，macOS 用 runner 的虛擬 GPU）。和 machopo 連結的 V8 同名的，改名之前在 Linux 上有 3,624 個，之後三個平台都是 0 個。綁定的函式三個平台一樣，819 個。

**Viz 真的有等**，每個平台的查法不同：

- Linux：對方的工作在另一條只算不畫的 queue 上（約 165 ms），兩邊同時進行。不等的話 Viz 1.6 ms 就做完，等的話一定在它之後。這項測試要自己一個 process：同一個 process 裡別的測試放掉顯示記憶體時，核心會讓之後的工作等之前的全部做完，忘了等也看不出來。
- macOS、Windows：記號由測試自己給，還沒給之前 Viz 的 queue 上什麼都做不完。macOS 上記號一直不來時，5.0 秒後放行，之後的工作照樣做。

**Vulkan 的 validation layer**（1.4.363，連同 synchronization，`viz` 和 `viz_platform` 的這些測試）。wgpu 會接走它的訊息，要設 `VK_KHRONOS_VALIDATION_DEBUG_ACTION=VK_DBG_LAYER_ACTION_LOG_MSG` 才看得到。我們的只有一條，改好了（下面的「找到的問題」）。留下的都不影響畫面：

- ANGLE 的：在 Linux 上把圖交給別的驅動時用了 `VK_QUEUE_FAMILY_FOREIGN_EXT`，但只有在 Android 上才打開 `VK_EXT_queue_family_foreign`；要了 `VK_KHR_incremental_present`，沒有要它相依的 `VK_KHR_swapchain`。
- wgpu 的 shader（naga）的一種寫法；測試裡故意做得慢的工作沒有同步、沒有收拾。

**mutation test**：272 條，抓到 250 條，一條是多餘的檢查，拿掉了；剩下的 21 條在表裡說明。

| 哪裡 | 條數 | 結果 |
| --- | ---: | --- |
| fork 的腳本：改名、授權、WebGL 的規則、畫錯、沒有畫 | 8 | 都抓到。「多留了一批不該留的名字」第一次漏掉：檢查照「要留的」清單比，清單本身寬了就看不出來。改成直接查「不是標頭檔宣告的函式就要有前綴」 |
| `gl_angle` 和 `prebuilt`：context 的屬性和放掉、每一個長度、不能換 thread、雜湊 | 44 | 都抓到。兩條第一次漏掉（EGL 說失敗時沒有人看），補了測試 |
| `ci.py angle` | 16 | 都抓到 |
| 3a，`gl_angle` 的 `dmabuf` | 30 | 抓到 26 條，兩條要到 3d 真的畫進去才抓得到。剩下的：畫完沒有 `glFlush`（ANGLE 建記號時已經送出，等價）；毀掉 EGLImage、記號拿不到檔案時的等待、第 31 個位元是 1 的 modifier（這兩個驅動上看不到） |
| 3b，`viz_platform` 的 Linux | 22 | 抓到 17 條，第一次漏了 10 條，補了測試。剩下的：換手的兩個方向弄反；紅藍對調（Viz 照自己說的格式讀，畫出來一樣）；semaphore 沒有說要匯出、沒有銷毀（RADV 不說也給） |
| 3c，WebGL 的 thread、`--webgl`、打開前後告訴 Browser | 33 | 抓到 31 條，第一次漏了 5 條，補了 3 條的測試。剩下的：`off` 時不先離開（等價，後面一樣不收）；不先問 Viz 的 device 共用得了圖嗎（這裡的驅動都可以） |
| 3d，`viz` 的圖 | 14 | 抓到 13 條。剩下的一條：記號沒有交給 Viz，這張卡上看不出來。另外重試了 3a、3b 留下的 5 條，抓到兩條，算在上面 |
| 4，macOS | 47 | 抓到 46 條，第一次漏了 7 條，補了 6 條的測試。剩下的一條是 ANGLE 說收不下時沒有看：macOS 上要有第二張顯示卡才會發生，同一段程式在 Linux 的 `dmabuf` 測試裡測得到 |
| 5，Windows | 58 | 抓到 49 條，第一次漏的補了 3 個測試。一條是多餘的檢查，拿掉了。剩下 8 條：等價的 4 條（ANGLE 給的 EGLDevice 是不是 null；沒有先看能不能畫；別的 device 的 fence；共用的權限只要讀），這台看不出來的 4 條（給 fence 之後沒有 `Flush`；沒有先載入編譯器；清單上的顯示卡也開；「正在開」說得比開 device 晚） |

剩下的都在 `docs/test-gaps.md`：補不了測試的在「只靠審查」，等價的在「等價、不用處理的 mutation」。

## 找到的問題

我們的程式：

- **圖在 Viz 還等著它時被丟掉，fence 原本永遠留著**（Windows；D3D12 的文件沒說 queue 會留著它）。fence 留著整個 D3D12 的 device，而壞掉的 device 還有人拿著時 Windows 不給新的，所以沒有 sandbox 的 GPU process 在 device 壞掉之後，Viz 只剩 CPU 可以畫（在 sandbox 裡的是整個 process 換掉）。解影片的一個測試和 WebGL 的一起跑時，12 次失敗 5 次。改成等 queue 過了那個等待就放，25 次都過。
- **排著隊的工作沒有丟掉**（ANGLE 打不開時）：crossbeam 的 channel 在沒有人收之後照樣留著裡面的東西，網頁交來的就一直佔著記憶體。改用標準函式庫的。
- **新的圖沒有清**：網頁什麼都沒畫時，Viz 顯示的是那塊記憶體原本的內容，兩種 Linux 的驅動上都看得到。改成匯入時就清，不靠呼叫的人記得。
- **配 linear 的 dmabuf 時 `VkSubresourceLayout::size` 要填 0**，填了實際的大小（validation layer 說的；Wayland 視窗的 buffer 有時也走這裡）。Mesa 不看它；不收的驅動會退回自己的排法。

fork 的腳本：

- **Windows 上改名漏了寫在連結器指示裡的名字**，連結時少一個函式（`details.md` 的「和 V8 撞名」）。
- **「WebGL 模式拒絕程式的記憶體」這項測試，之前會過是碰巧**：傳進去的位址沒有對齊，被另一條規則擋下。改用對齊的位址，並關掉 `EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE`。

以為錯了、其實可以的：

- **讀過緩衝區結尾的畫圖不是錯誤**：開了 robust access、驅動也做得到時，ANGLE 交給驅動，讀到 0 或同一個緩衝區裡的數字，WebGL 准這樣，Chromium 和 Firefox 也是。測試改成看不看得到別的 context 放的數字。
- **Windows 上第一個頂點的位移超過 32 位元時，那個 context 失效**：D3D11 的後端回報錯誤，ANGLE 故意這樣做。別的 context 照樣能畫，也建得了新的。
- **D3D11 放掉的圖，要到下一次 `Flush` 才在背景還記憶體**：handle 看起來一張多一個，不是漏掉的。平常 ANGLE 每張圖都 `Flush`。

測試和 CI：

- **CI 上第一次跑，WebGL 的 11 個測試失敗**：lavapipe 要打得開 `/dev/udmabuf` 才有 dmabuf、modifier 和 sync_file 的擴充。它屬於 `kvm` 群組，登入桌面的使用者有權限，CI 的 runner 沒有。把 CI 用的和較新的 Mesa 抓到筆電上跑，和版本無關。CI 準備環境時打開它的權限（`.github/actions/setup`），不改成打不開就跳過：那樣 CI 會永遠沒測到 WebGL，也沒有人知道。
- **`viz` 的一個測試在 Linux 上等自己**（`a_picture_that_the_gpu_is_to_read_yet_isnt_drawn_to`）：第 4 段讓它按住 queue 之後自己多送一次工作，因為 macOS 上把圖還回去不會送。Linux 上會送，而 Mesa 讓第二次的 `vkQueueSubmit` 等前一次做完，要放開 queue 的就是在等的那條 thread。CI 等到 2 小時的上限才停。改成 Linux 上不多送。
- **`gl_angle` 的測試失敗時看不到原因**：訊息算在開 ANGLE 那條 thread 的測試名下，那一個過了就不印。現在失敗的測試自己印。
- **`shell` 的 `hot_paths::a_large_message_to_another_sites_frame` 偶爾多數到訊息**，和 WebGL 無關：電腦很忙時，iframe 的大小拖到 mark 之後才處理。把那個順序做出來，原本的寫法 4 次都失敗；mark 之前多來回一次之後 4 次都過。
- **`ci_angle_test.py` 和 `ci_ffmpeg_test.py` 在機器忙的時候失敗**：它們換掉 `time.sleep` 來數重試了幾次，而 `subprocess` 等 `git` 結束時也用它。改成 `ci.py` 重試前的等待有自己的名字，各 160 輪都過。
- **原因還沒找到的一次**：`browser` 的 `audio_element::what_an_element_plays_is_heard_to_its_end` 聽到的聲音少約 8 ms，當時同時跑著 7 個 cargo。之後單獨 121 次、CPU 被佔滿時 99 次、整套 4 次都沒有重現。這份沒有動到聲音。

## 啟動的代價

release、headless、自己的 GPU process，從執行到截到第一個畫面；幾種輪流跑，寫中位數（最小到最大）。記憶體是 GPU process 的，兩個平台的量法不同，不能互相比。

**Linux**（各 12 次）

| | 時間 | `Private_Dirty` | Pss | thread |
| --- | --- | --- | --- | --- |
| 這份 RFC 之前（`87538cdb`） | 107 ms（97 到 116） | 40.4 MiB | 99.7 MiB | 18 |
| 預設（`--webgl=off`） | 104 ms（99 到 111） | 40.7 MiB | 100.6 MiB | 18 或 19 |
| `--webgl=gpu` | 144 ms（136 到 156） | 41.7 MiB | 103.1 MiB | 23 |

**Windows**（各 15 次）

| | 時間 | private bytes | working set |
| --- | --- | --- | --- |
| 預設（`--webgl=off`） | 219 ms（209 到 234） | 366 MiB | 206 MiB |
| `--webgl=gpu` | 269 ms（253 到 302） | 397 MiB | 234 MiB |

- **沒有打開它的人**，在 Linux 上時間分不出差別，多的 0.3 MiB 和執行檔裡可寫的資料多出來的一樣多。Windows 上沒有和這份之前的版本比。
- **打開它**：Linux 上第一個畫面晚約 40 ms，因為 GPU process 等它開好才進 sandbox、才開始畫。Windows 上晚約 50 ms、多約 31 MiB，幾乎都是 D3D11 的 device；和解影片的共用之後，有硬體解碼的人就不用多付（「已決定的事項」第 16 條）。
- **macOS** 上用到才打開，啟動時不付；打開要多久在 `details.md` 的「什麼時候打開 ANGLE」。
- **執行檔**（Linux，去掉符號）大 4.0 MiB（166.0 到 170.1），壓縮後大 1.3 MiB（44.8 到 46.1，zstd -19）。

## 沒有試的

- **第 5 段動到的共用程式沒有在 macOS 上重跑**：`gl_angle`、`viz_platform`、`viz` 只查了型別；`shell` 的 sandbox 測試把畫圖的部分搬到共用的檔案，在 macOS 上連編都還沒有編過。
- **第 4、5 段的程式沒有在 Linux 的顯示卡上重跑**，只有 CI 的 lavapipe，那時 ANGLE 在 CPU 上等，不走記號。Linux 專屬的程式在這兩段只搬了檔案，內容沒有改；三個平台共用的（`viz` 的 `webgl.rs` 和 `webgl/pictures.rs`）改過。
- 別家的顯示卡（Intel、NVIDIA），Intel 的 Mac，有兩張顯示卡的電腦。
- GPU 重置。
- 在視窗裡看：網頁還畫不了 WebGL，測試都是讀回來比。
- Windows 上用顯示卡解影片的測試（`viz` 的 `by_the_gpu` 和 `decoders_are_made_at_once`，`shell` 的 `accelerated_video`）：這份沒有動到解碼，在那台上要另外安排才跑。
