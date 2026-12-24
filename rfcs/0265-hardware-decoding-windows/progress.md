# RFC 0265 的進度：硬體解碼，共用的部分和 Windows 的 H.264

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24

## 步驟

第 2、3 段開始時再切成小步。

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a Viz 取樣 NV12：device 多開 `TEXTURE_FORMAT_NV12`，換成 RGB 的算法和三個 plane 的共用 | ✅ | 2026-12-24 |
| 1b 把 D3D12 的 NV12 texture 包成 wgpu 的；Viz 讀完才還 | ✅ | 2026-12-24 |
| 1c 新的訊息 `CreateDecodedImage` 和張數的上限；假播放器交已經在 GPU 上的畫面（和真的播放流程一樣先排 4 張） | ✅ | 2026-12-24 |
| 2 解碼器放進 GPU process | | |
| 3 接上 `<video>` | | |

## 驗收

### 第 1 段：Viz 收得下已經在 GPU 上的畫面

這一段沒有解碼：代替解碼器的，把圖寫進和解碼器一樣的 texture。測試都跑兩種 texture：Y 一張、U 和 V 交錯在另一張（每個平台都有），和 Windows 的一張 NV12。

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 顏色和位置 | 畫面在 texture 裡的什麼位置都對，左上角、長寬是奇數也對；原大小、放大兩倍、只取一部分，和 CPU 算的比，每個 channel 差 2 以內（內插的 4），不混到旁邊的；四種色彩 | `cargo test -p viz --lib wgpu_renderer::drawing_tests::video`、`cargo test -p viz --lib video::` |
| | 圓角、`opacity`、旋轉、縮放、`filter`、嵌在別的 surface 裡，和同樣顏色的 tile 一樣；同一個 frame 裡有上傳的，也有解碼器的 | 同上 |
| 包 D3D12 的 texture | 兩個 plane 的每個樣本都一樣，寫上新的再讀也是；D3D12 的 debug layer（有裝的話）沒有意見；真的顯示卡和 WARP 都跑 | `cargo test -p viz_platform --lib nv12` |
| | 不是「能取樣的一張 NV12」的、別的 device 的都不收 | 同上，和 `viz` 的 `what_is_no_picture_is_given_back_at_once` |
| 什麼時候還 | GPU 讀完才還，之後什麼都不畫也會還；影片還在顯示它時不還；沒畫過的馬上還；device 沒了時全部都還 | `cargo test -p viz --lib decoded`、`cargo test -p viz --lib thread::tests::the_gpu_is_looked_at` |
| 訊息和上限 | renderer 只拿得到自己的解碼器留下的，一張只能拿一次；拿不到的不是壞訊息，也不佔張數；張數超過是壞訊息；不佔位元組 | `cargo test -p viz --lib -- display:: thread::`、`cargo test -p compositor --lib shared_image::`、`cargo test -p protocol` |
| | 經過真的 GPU process：說一張不存在的，影片照舊、process 繼續 | `cargo test -p browser --test it gpu_process::` |
| 播放流程 | 只有 8 張 texture 的解碼器，17 張畫面每張都看得到、顏色對；放掉之後 8 張都還回來 | `cargo test -p shell --test it videos::` |
| | compositor thread 停住、main thread 在等時照樣播到最後一張；GPU 沒了之後換一個解碼器接著看得到 | 同上 |
| | 1080p 60 fps 和 4K 30 fps 不掉 frame | `python3 scripts/bench.py video` |

## 做過的檢查

都是 2026-12-24 在 Windows 11（i9-13900K、RX 7900 XTX）上做的。

### 第 1 段

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 9,856 個通過、0 個失敗、4 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`cargo clippy --target`；`protocol`、`compositor`、`viz_platform`、`viz`，連測試） | 都過 |
| `python3 scripts/test.py browser fuzz --side-by-side`（五個，各 5 分鐘） | 沒有失敗：`renderer_message` 87,804 次、`compromised_renderer` 31,058 次、`gpu_message` 141,782 次、`renderer_to_gpu`（新的訊息從這裡進去）188,903 次、`gpu_to_renderer` 144,480 次 |
| `python3 scripts/test.py boundary`、再 `--explore 20` | 84 個情境都符合預期；20 個新的 seed 都過 |
| `python3 scripts/test.py scenarios --window` | 124 個都過，另外 1 個（`caret`）照設計跳過；pipe 和視窗像素的檢查都過 |

沒有跑過的：macOS 和 Linux 上的測試（兩張分開的 texture 那一種，在那裡是 Metal 和 Vulkan 畫的）；NVIDIA 和 Intel 的顯示卡。

**量測**（`python3 scripts/bench.py video --runs 3`，`perf` profile；每個 case 5 秒，三次的中位數，括號裡是最多的一次；什麼都沒停）

| 影片 | 頁面 | 畫面 | 沒人看到 | 晚了 | CPU：複製進 GPU（排 10 張） | CPU：已經在 GPU 上（排 4 張） |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1080p 60 fps | 不動 | 300 | 0 (0) | 0 (0) | 14.7% | 9.1% |
| 1080p 60 fps | 捲 | 300 | 0 (0) | 0 (0) | 10.0% | 1.9% |
| 4K 30 fps | 不動 | 150 | 0 (0) | 0 (0) | 17.5% | 5.6% |
| 4K 30 fps | 捲 | 150 | 0 (0) | 0 (0) | 16.2% | 4.1% |

- CPU 是一個 CPU 的百分比，減掉同一頁放著暫停的小影片時的。三次之間，1080p 的差 3 到 11 個百分點，4K 的差約 4 以內。沒人看到和晚了的，兩種都是 0。
- 兩種只差在像素複不複製（和先排幾張）。剩下的應該是 Viz 一秒畫 60 或 30 次、播放流程一張一張交；捲的頁面本來就一直在畫，所以多的比較少（看程式得出的，沒有另外量）。
- 不含解碼：texture 的內容只寫一次。真的解碼器要多付的，原型量過（`details.md` 的「要多久」），第 2 段連起來再量。
- 只先排 4 張（真的播放流程也是），沒有掉。

**找到、改掉的**

- **暫停的影片，最後那幾張一直不還給解碼器**：wgpu 只在下一次 submit 或有人問的時候才看 GPU 做完了沒，畫面不動時兩件都不會發生，解碼器就少了那幾張 texture。改成還有東西等著還時，Viz 的 GPU thread 沒事就每 20 ms 看一次（`README.md` 的「畫面怎麼到 Viz」）。
- **放掉一張畫面時，可能和別的視窗重建 swapchain 撞在一起**：wgpu 的 `on_submitted_work_done` 會先把還沒送的寫入 submit 出去，而別的 thread 正在 `Surface::configure` 時 submit 會讓它失敗。放掉時也拿 Viz submit 用的那個鎖。看程式找到的，沒有測試（`docs/test-gaps.md`）。
- 測試自己的錯：
  - 「GPU 沒了」的測試弄掉的是整個 process 共用的 device，同時跑的別的測試畫面跟著變白。放進自己的 process 跑。
  - 「頁面停住照樣播」的 GPU 版在電腦很忙時失敗：測試自己訂的「最後一張過 1 秒就不等」太短。改成等到真的看到（最多 60 秒）；之後 6 份用 WARP 的和 4 份用顯示卡的同時跑，各 3 輪，30 次都過。

**mutation test**

54 條都抓到。其中兩條是測試卡到時限（180 秒）：在鎖裡把畫面還給解碼器，和把測試用的「擋住 queue」的工具弄壞，兩個都會自己等自己。

| 弄壞的 | 條數 | 寫的時候發現漏的，先補了測試 |
| --- | ---: | --- |
| 取樣（`viz` 的 `video.rs`）：plane 的順序、畫面在 texture 裡的位置、不混到旁邊的 | 11 | |
| 哪些 texture 收（`viz` 的 `decoded_pictures.rs`、`viz_platform` 的 `nv12.rs`） | 18 | 4 條：好幾層的、有較小的 mip 的、不是 2D 的、一個像素好幾個取樣的 |
| 什麼時候還、換了 device 的不畫（`viz` 的 `wgpu_renderer.rs`、`gpu_context.rs`、`decoded_pictures.rs`、`thread.rs`，和擋住 queue 的工具） | 13 | 1 條：在鎖裡還 |
| 誰的、額度、告訴誰（`viz` 的 `decoded_pictures.rs`、`display.rs`、`thread.rs`，`compositor` 的 `shared_image.rs`） | 12 | |
