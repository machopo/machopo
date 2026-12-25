# RFC 0265 的進度：硬體解碼，共用的部分和 Windows 的 H.264

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a Viz 取樣 NV12：device 多開 `TEXTURE_FORMAT_NV12`，換成 RGB 的算法和三個 plane 的共用 | ✅ | 2026-12-24 |
| 1b 把 D3D12 的 NV12 texture 包成 wgpu 的；Viz 讀完才還 | ✅ | 2026-12-24 |
| 1c 新的訊息 `CreateDecodedImage` 和張數的上限；假播放器交已經在 GPU 上的畫面（和真的播放流程一樣先排 4 張） | ✅ | 2026-12-24 |
| 2a GPU process 裡的解碼器：一個一條 thread、訊息、代、上限、壞訊息、卡住、device 沒了；解碼的是假的 | ✅ | 2026-12-24 |
| 2b renderer 那一側：送封包、拿畫面、數 10 秒；GPU process 在解碼時結束過就不再解；假播放器改成送封包 | ✅ | 2026-12-24 |
| 2c 擋驅動的清單、`--disable-accelerated-video-decode` | ✅ | 2026-12-24 |
| 2d 真的解碼器：`grempreg` 帶 D3D12VA 的 release、`media_ffmpeg` 的硬體解碼器；最多兩張同時在解（`README.md` 的第 12 條）。macOS 和 Linux 上還沒有驗證新的 FFmpeg | ✅ | 2026-12-25 |
| 3a 自動測試不用顯示卡解碼：函式庫預設不解，`machopo` 才打開；測試啟動 `machopo` 時都帶 `--disable-accelerated-video-decode`（`README.md` 的第 15 條） | ✅ | 2026-12-25 |
| 3b `<video>` 先試 GPU process 的解碼器，不行就換軟體的 | ✅ | 2026-12-25 |
| 3c 向 GPU process 要一張回來，給 `drawImage` 這些用（`README.md` 的第 14 條） | ✅ | 2026-12-25 |
| 3d 在顯示卡上播真的 `<video>`、量 | ✅ | 2026-12-25 |
| 3e RFC 0264 的第 4 段進 `main` 後 rebase，由它的 `PictureOnGpu::copy` 去要那一張；網頁留著很多張時影片不停住 | ✅ | 2026-12-25 |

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

### 第 2 段：解碼器放進 GPU process

2a 到 2c 的解碼器是假的：FFmpeg 在 CPU 上解 H.264，把畫面寫進和 D3D12 的解碼器一樣的 texture（`viz` 的 `test_decoder`），其他都是真的。測上限和出錯時換成更假的，照封包裡寫的做（交幾張、等著不回來、失敗、弄掉 device）。

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 一整條路 | renderer 和 GPU process 各是自己的 process：renderer 送 H.264 的封包，Viz 畫出解好的那一張，顏色對；GPU process 沒了，renderer 的解碼器就是 `Lost` | `cargo test -p browser --test it video_decoder::` |
| 播放流程 | 假播放器送封包、照時鐘顯示：30 張每張都看得到、顏色對，解碼器最多只多拿 8 張；放掉之後全部還回來 | `cargo test -p shell --test it videos::` |
| | main thread 和 compositor thread 停住時照樣播；GPU 沒了之後，已經說過的畫面先給完再說不行，換成記憶體裡的接著看得到 | 同上 |
| 什麼順序都對 | 三部影片同時各做 3,000 件隨機的事（送、拿、拖曳、結束、放掉畫面、丟掉解碼器、會失敗的封包）：每張畫面剛好來一次、剛好還一次、順序對，最後什麼都不剩 | `cargo test -p shell --test it video_decoders::` |
| GPU process 那一側 | 時間跟著封包；滿 8 張時等；清空之後什麼舊的都不來；沒有了之後交出留著的；不行了只說一次；Browser 知道有沒有在解 | `cargo test -p viz --lib video_decoders` |
| | 等一張時下一張已經交給顯示卡，不會有第三張；沒有下一包就馬上等；一包的畫面都給了才說它做完了；清空、關掉時還在解的丟掉，出錯時之前的照樣給 | 同上，和 `cargo test -p media_ffmpeg --lib d3d12::` |
| | 32 個、清單說的 1 個和 0 個；驅動 5 秒沒回來時不收新的；device 沒了、renderer 走了，什麼都不留；驅動弄掉 device 之後不再解 | 同上 |
| | 超過 4 包或 16 MiB、沒有了之後又送、同一個編號：告訴 Browser，結束那個 renderer | 同上，和 `cargo test -p viz --lib viz_main` |
| | renderer 的通道在 device 建好、進了 sandbox 之後才讀；Browser 說不解就不解 | `cargo test -p viz --lib viz_main` |
| renderer 那一側 | 放不下就晚一點送；每張都還；拖曳前的不給；GPU process 換過之後，舊的解碼器和畫面都不算數；說不通的回答不會讓它卡住 | `cargo test -p renderer --lib video_decoder` |
| | 連續 10 次沒有回答才算不行，手上滿 8 張時不數；沒有人要看時，看的那條 thread 自己結束 | 同上 |
| 出過事 | GPU process 在解碼時結束過一次，這次執行之後的都不解；解完才結束的不算 | `cargo test -p browser --lib gpu_host`、`cargo test -p browser --test it gpu_process::` |
| 清單和開關 | 33 種顯示卡和驅動；`--disable-accelerated-video-decode` 傳得到 GPU process | `cargo test -p viz --lib gpu_driver`、`cargo test -p shell --lib decode_videos`、`cargo test -p shell --bin machopo` |
| 被攻破的一邊 | 第四個 fuzzer 的 renderer、第五個的 GPU process 也說解碼器的訊息；第五個還看每張畫面剛好還一次 | `python3 scripts/test.py browser fuzz` |

### 第 3 段：接上 `<video>`

自動測試裡的解碼器都是假的（第 2 段的 `test_decoder`，或不管封包是什麼都給白色的），所以看得出來是誰解的。

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 誰用顯示卡解 | `machopo` 預設用，`--disable-accelerated-video-decode` 關掉；測試裡起的瀏覽器都不用 | `cargo test -p shell --test it a_gpu_may_decode`、`cargo test -p browser --lib gpu_host` |
| `<video>` | H.264、夠大的給 GPU process 解；GPU process 不解、或只有它不收的（VP9），renderer 自己解，照樣看得到 | `cargo test -p browser --test it video_element::`、`cargo test -p renderer --lib video` |
| | 播到一半 GPU process 沒了：同一部影片換軟體，停著時那一張也再出現，接著播到最後 | 同上 |
| | 播放流程要的（拖曳、結束、要不要封包、一次最多幾張、像素的長寬比、範圍）都傳得到 | `cargo test -p renderer --lib video` |
| | 一張只做一次 image，停下來再播也一樣；player 不要了、Viz 還可能在顯示時不還給解碼器 | 同上 |
| 讀一張回來 | 每個樣本都對：畫面在 texture 裡的什麼位置、長寬是奇數、已經做成 image 的 | `cargo test -p viz --lib decoded` |
| | 只讀得到自己的；一次一張，多的是壞訊息；讀的時候解碼器照樣解，那一張讀完才還；IO thread 不等 | `cargo test -p viz --lib video_decoders` |
| | 畫面不在了、device 沒了、renderer 走了：都有回答或什麼都不留，GPU process 不結束 | 同上 |
| | renderer 等到有回答；GPU process 沒了馬上知道，沒有回答最多等 10 秒，之後不再要；好幾條 thread 同時要時排隊，每條都拿得到 | `cargo test -p renderer --lib video_decoder` |
| | 真的兩個 process：做 image 之前和之後都讀，每個樣本都對 | `cargo test -p browser --test it video_decoder::` |
| | 和其他隨機的事一起做（三部影片、三個 thread） | `cargo test -p shell --test it video_decoders::` |
| script 畫影片 | 同一張只抄一次，大小說不通的不用；抄完那張圖片就不再拿著 GPU 上的畫面，畫面馬上還給解碼器 | `cargo test -p media --lib video_image`、`cargo test -p renderer --lib script_has_its_pixels` |
| | 網頁每一張都留著，或拖到 16 個地方各留一張：影片照播，先抄最舊的，每張的像素都對；只留 3 張時一張都不先抄 | `cargo test -p media --test it script_may_keep` |
| | 真的兩個 process：拖到 20 個地方，`drawImage`、`createPattern`、`willReadFrequently`、`createImageBitmap` 都是 GPU process 解的那一張 | `cargo test -p browser --test it script_keeps_the_pictures` |
| 在顯示卡上 | `machopo` 自己播：畫面和 CPU 解的一樣，張數一樣，CPU 比較低；GPU process 沒了換軟體接著播 | 手動：`python3 scripts/bench.py video --window --files 影片.mp4`，和加上 `--on-cpu` 的比 |
| 被攻破的一邊 | 兩個 fuzzer 也說讀一張的訊息 | `cargo test -p browser --test it fuzz`、`python3 scripts/test.py browser fuzz` |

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

### 第 2 段（2a 到 2c）

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 另外用 cargo 跑） | 9,895 個通過、0 個失敗、4 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`cargo clippy --target`；`protocol`、`compositor`、`viz_platform`、`viz`，連測試） | 都過；`renderer`、`browser`、`shell` 要那個平台的編譯器，沒有查 |
| 和順序有關的測試重複跑：`viz` 的 `video_decoders`、`renderer` 的 `video_decoder`、`browser` 的端到端各 40 次；`shell` 的 `videos::` 16 次、換成 WARP 再跑；`video_decoders::` 換 960 組 seed | 都過 |
| `python3 scripts/test.py browser fuzz --side-by-side`（五個，各 5 分鐘） | 沒有失敗：`renderer_message` 70,110 次、`compromised_renderer` 25,431 次、`gpu_message` 113,220 次、`renderer_to_gpu` 119,952 次、`gpu_to_renderer` 85,726 次（最後兩個也說解碼器的訊息） |
| `python3 scripts/test.py media_ffmpeg fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗：`h264` 115,050 次、`vp9` 240,739 次、`aac` 52,529 次、`opus` 124,380 次；留下的輸入再用 machopo 連結的那一份跑一次，也都過。Windows 上的 FFmpeg 沒有帶檢查，只看得到當掉 |
| `python3 scripts/test.py boundary`、再 `--explore 20` | 84 個情境都符合預期；20 個新的 seed 都過 |
| `python3 scripts/test.py scenarios --window` | 124 個都過，另外 1 個（`caret`）照設計跳過；pipe 和視窗像素的檢查都過 |

沒有跑過的：macOS 和 Linux 上的測試；NVIDIA 和 Intel 的顯示卡。在顯示卡上真的解的，在下面的「2d 的草稿在顯示卡上試」。

**量測**（`python3 scripts/bench.py video --runs 3`，做法和第 1 段的一樣；「在 GPU 上」這一種現在是送封包給 GPU process 那一側的解碼器，再一張一張拿回來，不含解碼：不管封包是什麼都交同一張灰的）

| 影片 | 頁面 | 畫面 | 沒人看到 | 晚了 | CPU：複製進 GPU（排 10 張） | CPU：在 GPU 上（排 4 張） |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1080p 60 fps | 不動 | 300 | 0 (0) | 0 (0) | 14.4% | 6.6% |
| 1080p 60 fps | 捲 | 300 | 0 (0) | 0 (0) | 9.1% | 3.1% |
| 4K 30 fps | 不動 | 150 | 0 (0) | 0 (0) | 17.8% | 4.7% |
| 4K 30 fps | 捲 | 150 | 0 (0) | 0 (0) | 15.3% | 2.8% |

- 多了來回的訊息和一條解碼的 thread，CPU 和第 1 段的比沒有多：差的都在三次之間的差以內（在 GPU 上的那幾種，三次之間最多差 6 個百分點）。
- 真的解碼器連起來要多少，等接上 `<video>` 再量；只有解碼的在 `details.md` 的「4. 誰等一張做完」。

**找到、改掉的**

- **renderer 的第一部影片可能以為沒有顯示卡**：macOS、`--no-sandbox` 和測試裡，GPU process 在 device 建好之前就開始讀 renderer 的通道，早到的 `Create` 找不到 device 就說不行。改成每個平台都等 device 建好才讀（`README.md` 的「訊息和上限」）。
- 測試的替身有五個沒有上限的 channel，`sanity.py boundary` 找到的，改成有上限的。
- 測試自己的錯：隨機順序的測試一開始會失敗，三處都是測試想的和規則不一樣，程式沒有錯。`Lost` 之前說過的畫面會先給完；會失敗的封包之後再說「沒有了」，不會交出留到最後的畫面；拖曳之前失敗過，和拖曳之後又送了會失敗的，要分開記。

**不穩定的測試**

- `shell` 的 `automation_pipe::discovery_tells_of_the_tabs` 在早一次的整個 workspace 裡失敗過一次（`killed` 和 `crashed` 對不上），單獨跑 30 次都過，這次整個 workspace 也過。和這份無關：Windows 上 CPU 滿載時，等分頁結束的 200 ms 不夠，之前的幾份 RFC 也記過。

**mutation test**

121 條（`mutations-2.toml`）。第一次跑抓到 119 條，漏了 2 條，補了測試之後也抓到了。抓到的裡面有 4 條是測試卡到時限（180 秒）：解碼器或它的 client 走了卻留著東西，測試在等它們結束。

| 弄壞的 | 條數 | 漏了、之後補了測試的 |
| --- | ---: | --- |
| 誰能有解碼器、Browser 知不知道有沒有在解（`viz` 的 `video_decoders.rs`、`decoded_pictures.rs`） | 15 | |
| client 能送多少、清空、結束（同上） | 17 | 1 條：清空了一次、解碼的 thread 還在忙，又清空一次時，中間丟掉的包要等下一包才說 |
| 畫面是誰的、解碼器怎麼走（同上，和 `wgpu_renderer.rs`） | 18 | 1 條：已經關掉的解碼器失敗了，還說它不行了，而那個編號可能已經是下一個的 |
| 每次叫驅動都有人看著（同上） | 5 | |
| 擋驅動的清單（`viz` 的 `gpu_driver_bug_list.rs`） | 13 | |
| GPU process 的通道（`viz` 的 `viz_main.rs`） | 4 | |
| renderer 那一側（`renderer` 的 `video_decoder.rs`） | 39 | |
| 多小的不解、訊息交給誰、誰先還（`protocol`、`compositor`、`renderer` 的 `child_process.rs`） | 5 | |
| Browser 記得出過事、開關（`browser` 的 `gpu_host.rs`、`viz` 的 `viz_main.rs`、`shell` 的 `lib.rs`） | 5 | |

### 2d 的草稿在顯示卡上試

2026-12-25，同一台電腦，在 repo 和 fork 的暫存副本上，發 release 之前先試。兩個測試平常不跑（`#[ignore]`），一次跑一個；每次跑完看 Windows 的錯誤報告，從頭到尾沒有新的。

| 試什麼 | 結果 |
| --- | --- |
| 一個解碼器，和 CPU 解的比：`h264_grays`；640 × 368 的 `h264_large`（四個 slice、B-frame、裁切）從頭，和從第 10 包的 key frame 開始（像拖曳之後）。一張一張畫，和留著 8 張再畫 | 每張由 Viz 畫出來的每個 byte 都一樣，時間、大小、色彩也是；跑了 3 次 |
| 32 個解碼器同時解 `h264_large`，各自一條 thread | 第一次有 7 個、第二次有 31 個建不起來，剩下的都解完；改好之後 32 個都解完，每個的最後一張和 CPU 的一樣 |

- **找到的**：好幾個解碼器同時建時，有的會說沒有硬體解碼（`details.md` 的「真的解碼器要接上的」）。草稿已經改成一次建一個，並加了一個平常就會跑、不解碼的測試：拿掉鎖時 10 次都失敗，有鎖時 10 次都過。
- 草稿的 mutation test：17 條都抓到（`media_ffmpeg` 的 `d3d12.rs` 16 條，其中 1 條是卡到時限；一次建一個的 1 條）。只有顯示卡解的時候才看得出來的（交給 FFmpeg 的設定，例如 texture 可以同時存取）沒有放進去。
- fork 的試編（[51628659858](https://github.com/machopo/grempreg/actions/runs/51628659858)）：Windows、macOS、Linux、fuzzer 用的四份都過。Linux 的 `link.txt` 不再有 `atomic`。同一天發了 `machopo-v9.1-2`（[51666701957](https://github.com/machopo/grempreg/actions/runs/51666701957)），四份也都過。
- 沒有試的：GPU process 的 sandbox 裡（原型試過）、比 640 × 368 大的、`<video>` 的整條路。

### 2d：換到 `machopo-v9.1-2`，接上真的解碼器

2026-12-25，同一台電腦。程式和上一節在顯示卡上試過的草稿一樣，FFmpeg 換成發出來的 release。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 9,902 個通過（比 2a 到 2c 時多 7 個，都是真的解碼器的）、0 個失敗、6 個照設計跳過（2 個是要在顯示卡上解的）；doc test 8 個通過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過。clippy 第一次停在 `rustc` 自己當掉（編第三方的 `thiserror-impl` 時），重跑就過；Windows 從 11 月底起記過 4 次，和這份無關 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`cargo clippy --target`；`media_ffmpeg`、`protocol`、`compositor`、`viz_platform`、`viz`，連測試） | 都過 |
| `python3 scripts/test.py media_ffmpeg fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗：`h264` 110,208 次、`vp9` 297,126 次、`aac` 57,365 次、`opus` 128,597 次；留下的輸入再跑一次也都過 |
| `python3 scripts/test.py browser fuzz --side-by-side`（五個，各 1 分鐘：Browser 和訊息沒有改，看它編得起來） | 沒有失敗：`renderer_message` 8,635 次、`compromised_renderer` 3,775 次、`gpu_message` 19,804 次、`renderer_to_gpu` 17,734 次、`gpu_to_renderer` 14,519 次 |
| `python3 scripts/test.py scenarios --window` | 124 個都過，另外 1 個（`caret`）照設計跳過；pipe 和視窗像素的檢查都過 |

- **安全論證**（`crates/media_ffmpeg/soundness.md` 的「升級時」）：對著兩個 release 的差別看過。用到的標頭檔、`libavutil/buffer.c`、`get_buffer.c`、`pthread_frame.c` 一行都沒改；`h264_slice.c` 多告訴別的 thread 做到哪裡，「已經交出去、不能再畫」的判斷沒變，已知的例外還在；VP9 沒有多出重用畫面的地方。
- 沒有再跑 `boundary`：2d 沒有動 Browser 和 renderer 之間的東西。
- **在顯示卡上**（RX 7900 XTX，驅動 32.0.32031.5009，一次跑一個）：上一節的兩個測試用這個 release 各跑一次，都過：一個解碼器從頭和從中間解，每張和 CPU 解的一樣（0.73 秒）；32 個同時解，每個的最後一張也一樣（0.75 秒）。另外量了「先交下一張」，1080p 和 4K 各兩部，全速解了 84 次，張數都對，沒有比像素（`details.md` 的「4. 誰等一張做完」）。每次跑完看 Windows 的事件，沒有顯示卡的錯誤。
- 還沒有的：macOS 和 Linux 上跑 `docs/README.md` 的「升級 FFmpeg」第 4 步。

### 2d：最多兩張同時在解

2026-12-25，同一台電腦（`README.md` 的第 12 條）。動到的是解碼的 thread（`viz` 的 `video_decoders.rs`）和 `media_ffmpeg` 的 `d3d12.rs`：`receive` 不等，`wait` 才等。訊息沒有改。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 9,875 個通過、1 個失敗（下面的 `browser` 那個，單獨跑都過）、6 個照設計跳過；另外的 38 個通過 |
| `viz` 的 `video_decoders`，12 份同時、重複跑 | 132 次都過 |
| mutation test（`mutations-2.toml`，共 151 條；這次改到的 `video_decoders.rs` 和 `d3d12.rs` 重跑，連同新加的 13 條） | 66 條都抓到，其中 9 條是測試卡到時限 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（同上一節） | 都過 |
| `python3 scripts/test.py scenarios --window` | 124 個都過；pipe 和視窗像素的檢查都過 |
| `python3 scripts/test.py media_ffmpeg fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗：`h264` 86,796 次、`vp9` 244,231 次、`aac` 41,934 次、`opus` 112,954 次；留下的輸入再跑一次也都過 |
| `python3 scripts/test.py browser fuzz --side-by-side`（五個，各 1 分鐘） | 沒有失敗：`renderer_message` 6,571 次、`compromised_renderer` 3,141 次、`gpu_message` 17,271 次、`renderer_to_gpu` 18,574 次、`gpu_to_renderer` 7,288 次 |

- **在顯示卡上**（RX 7900 XTX，驅動 32.0.32031.5009，一次跑一個）：兩個測試改成和 thread 一樣，留一張沒等的、先送下一包，各跑一次都過：每張和 CPU 解的一樣（1.31 秒）；32 個同時解，每個的最後一張也一樣（1.31 秒）。全速解 48 次，張數都對，沒有比像素；沒有 B-frame 的影片，兩張同時比一次一張快 15%（4K）到 26%（1080p）（`details.md` 的「4. 誰等一張做完」）。每次跑完看 Windows 的事件，沒有顯示卡的錯誤。
- **`viz` 的 `a_driver_that_loses_the_device_is_given_nothing_more` 時過時不過**：好幾個執行檔同時跑時，2 次沒過。它把 device 弄掉，最後看新的建不建得在顯示卡上，而舊的還有人拿著時建不出來。找到三個原因，都在測試裡，都改了：
  - `viz_main` 的兩個測試結束時沒有叫替身的 IO thread 停，那條 thread 一直拿著解碼器和 device（2a 就有；正式的 GPU process 結束時會停）。輪到它們先跑，後面就不行。改了之後，每個測試開始時 device 都只剩自己的一份參考。
  - 解碼的 thread 說結束了，過一下才放掉手上的最後一份。改成等到拿得到顯示卡。
  - 建不在顯示卡上時退到 CPU 的，而那一個之後一直是這個 process 的，後面的測試都變慢。改成再試之前先放掉。
  - 改完 12 份同時跑 132 次都過（同名的執行檔超過 10 個時 AMD 的驅動也會不給，`docs/limitations.md` 的「Viz、GPU 和記憶體」，現在等得到）。
- **`media_ffmpeg` 的 `a_device_that_decodes_no_video_is_an_error` 約 5% 沒過**（2d 就有）：它數 device 的參考，而同一個 process 裡 CPU 的 device 只有一個，別的測試同時在用。改成輪流用，400 次都過。
- **`browser` 的 `viz_in_a_gpu_process_draws_a_clients_frames` 只在 `shell`、`dom_js` 同時跑時沒過**，那樣跑每次都是：它要 GPU process 在 2 秒內結束。量了一次 3.4 秒，其中我們的部分 0.6 ms，其餘是 Windows 和驅動在收那個 process；`shell` 跑完之後同一個測試是 62 ms，單獨跑 59 ms。那個測試沒有解碼器，也不是這次的程式，沒有改；一次跑一個執行檔（`cargo test`）碰不到。
- 一連跑好幾輪整個 `shell` 和 `browser` 時，要網路的測試會等不到而失敗：剛關掉的連線兩分鐘內還佔著 port，Windows 只有 16,384 個，一輪就用完（量到 16,722 條）。隔幾分鐘再跑就好，和程式無關。

### rebase 到有 `<video>` 的 `main`

2026-12-25，同一台電腦：前兩段 rebase 到 `main` 的 `fa79724f`（RFC 0264 的第 1 到 3 段）。程式的衝突都是兩邊各加了一行，沒有衝突但編不過的一處：軟體的解碼器（`media` 的 `ffmpeg_video_decoder`）要認得 `media_ffmpeg` 新的錯誤 `DeviceLost`。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,144 個通過、3 個失敗（下面）、6 個照設計跳過；另外的 38 個通過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（這次多查 `media`） | 都過 |
| `python3 scripts/test.py scenarios --window` | 126 個都過；pipe 和視窗像素的檢查都過 |

顯示卡上的兩個測試和 fuzz 沒有再跑：rebase 沒有動到這份的解碼的程式和訊息。

失敗的 3 個都和這份的程式無關，沒有改：

- `browser` 的 `viz_in_a_gpu_process_draws_a_clients_frames`：和上一節的一樣。單獨跑 20 次都過，`browser` 整套單獨跑也過。
- `browser` 的 `a_long_file_is_asked_for_again_as_it_is_played`：只要有別的測試同時跑就會時過時不過（只和上一個一起跑，30 次有 2 次；`browser` 整套單獨跑的那一次也沒過），完全單獨跑 20 次都過。它要播放器剛好向伺服器要 2 次；RFC 0264 的 1b 之後先下載的是 10 秒，這個檔案第 2 次很快就下載到，播放器播了約半秒就要第 3 次，關掉瀏覽器比那慢時就多一次。
- `shell` 的 `a_session_with_a_hung_page_ends_in_time`：要在 4 秒內結束，三個執行檔同時跑時花了 4.45 秒；單獨跑 6 次都過。

### 3a 到 3c：接上 `<video>`，讀一張回來

2026-12-25，同一台電腦。這裡的解碼器都是假的，沒有用到顯示卡的解碼；畫和讀回來是真的顯示卡。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,161 個通過、1 個失敗（`browser` 的 `a_long_file_is_asked_for_again_as_it_is_played`，原因在上一節；單獨跑 5 次都過）、7 個照設計跳過；另外的 38 個通過 |
| `browser` 的 `video_element::`，重複跑 | 12 次都過 |
| mutation test（`mutations-3.toml` 的 48 條，和 `mutations.toml` 裡程式有改的 4 條、新加的 1 條） | 53 條都抓到，其中 5 條是測試卡到時限 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`protocol`、`compositor`、`viz_platform`、`viz`、`media`，連測試） | 都過 |
| `python3 scripts/test.py scenarios --window` | 126 個都過；pipe 和視窗像素的檢查都過 |
| `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements/`（動到 wptrunner 啟動 `machopo` 的參數） | 126 個測試、493 個 subtest，都和預期一樣 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 84 個都和預期一樣；20 個新的 seed 都過 |
| `python3 scripts/test.py browser fuzz --side-by-side`（五個，各 1 分鐘） | 沒有失敗：`renderer_message` 3,960 次、`compromised_renderer` 2,843 次、`gpu_message` 9,889 次、`renderer_to_gpu` 11,057 次、`gpu_to_renderer` 8,771 次 |

- **讀一張要多久**：`browser` 的 `how_long_a_picture_takes_to_read`（要手動跑，`perf` profile，真的兩個 process，各 120 次），1080p 中位數 5 到 6 ms，4K 15 到 21 ms。原型量到的 1080p 約 3 ms 只到 GPU process 拿到為止，多的是經過 pipe 傳回來（`details.md` 的「script 要一張畫面」）。
- **寫的時候找到、改掉的**：
  - 停下來再播，同一張會向 Viz 要第二次 image，而第二次沒有，畫面就不見了。改成 player 拿著那張時一直留著它的 image。
  - device 沒了之後，wgpu 對接著的呼叫報 validation error，而那原本會讓 GPU process panic。改成 device 沒了之後的不算。
- **mutation test 一開始漏掉 6 條**。4 條補了測試：還一張畫面時不能拿著鎖、GPU process 沒了要馬上知道、renderer 聽到之前名額要先空出來、同一張要了第二次 image 之後照樣讀得到。另外 2 條是問 device 在不在，從清單拿掉了：讀完之後再問的那一次是多餘的（wgpu 自己就不讓沒了的 device 讀），程式也拿掉；等的時候問的那一次在 D3D12 上看不出差別，留著，寫在 `docs/test-gaps.md`。
- **`shell` 的 `whatever_a_renderer_does_…` 時過時不過**（這次新加的檢查）：它要三個 thread 一共讀到超過 50 張，而三個共用一個名額，讀到幾張靠運氣（那次 45 張）。改成至少一張，之後 5 次都過。

### 3d：在顯示卡上播真的 `<video>`

2026-12-25，同一台電腦（RX 7900 XTX，驅動 32.0.32031.5009，螢幕 3840 × 2160、60 Hz）。`machopo` 是 `perf` profile，GPU process 在 sandbox 裡，解碼器是真的。影片是 `ffmpeg` 的 `testsrc2`，H.264、60 fps、15 秒、有 B-frame：1080p 12 Mbps，4K 40 Mbps。一次播一部，每次之後看 Windows 的事件，沒有顯示卡的錯誤。

「出現」是 900 張裡 Viz 畫出來的，「停住」是一張停得比該停的久一半以上的次數；都是中位數，括號裡是最多的一次。CPU 以一個核心計，是所有 process 的。

| 影片 | 誰解 | 視窗裡（顯示卡 3 次、CPU 2 次）：出現 | 停住 | CPU | headless（3 次）：出現 | 停住 | CPU |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1080p60 | 顯示卡 | 899 | 0（0） | 18% | 899 | 23（126） | 15% |
| 1080p60 | CPU | 899 | 0（0） | 39% | 899 | 24（26） | 50% |
| 4K60 | 顯示卡 | 899 | 0（0） | 19% | 899 | 103（118） | 17% |
| 4K60 | CPU | 898.5 | 0.5（1） | 75% | 900 | 18（29） | 73% |

- **畫面**：開頭、跳到 3.01 秒、跳到 9.51 秒、播完，四個地方停下來的截圖，兩部影片都和 CPU 解的一樣，每個像素都是。trace 裡 GPU process 各解了 544 包。
- **headless 停住的比較多**：最久 33.7 ms，沒有少掉畫面。視窗裡一次都沒有。headless 沒有螢幕的更新可以對，看起來是這個原因，沒有再查。
- **播到一半結束 GPU process**（視窗裡，1080p，一次）：停了 0.25 秒，新的 GPU process 起來，renderer 改用軟體接著播到最後；之後的畫面和從頭就用 CPU 解的一樣。Browser 記得它走的時候在解碼，新的那個不解。
- 看 trace 時看到、和這份無關的：GPU process 重開之後，Viz 回給 renderer 的訊息（畫面出現了、該畫下一張了）改成經過 Browser，不走直接的通道，因為每個 sink 重新登記時 renderer 的新通道還沒到（`viz` 的 `viz_main.rs`）。`main` 上就是這樣，多一次轉送，沒有改。

### 3e：`drawImage` 向 GPU process 要那一張

2026-12-25，同一台電腦：整份 rebase 到 `main` 的 `5684c6cc`（RFC 0264 四段都在裡面）；檢查做完之後又 rebase 到 `6184d841`，中間只有文件，程式沒有變。這張表裡的解碼器都是假的，沒有用到顯示卡的解碼；用到的在最後。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,206 個都過、7 個照設計跳過；另外的 38 個通過 |
| `browser` 的 `script_keeps_the_pictures_…`，六個同時、各 5 次 | 30 次都過 |
| mutation test：新的 9 條（在 `mutations-3.toml` 最後），和 renderer 這一側原本的 20 條 | 29 條都抓到，其中 4 條是測試卡到時限 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`protocol`、`compositor`、`viz_platform`、`viz`、`media`，連測試） | 都過 |
| `python3 scripts/test.py scenarios --window` | 126 個都過；pipe 和視窗像素的檢查都過 |
| `python3 scripts/test.py wpt`，影片和 canvas 的六個目錄（`media-elements/`、`the-video-element/`、`video-rvfc`、`media-playback-quality`、`html/canvas/element/video`、`html/canvas/element/manual/imagebitmap`） | 161 個測試、618 個 subtest：第一次有一個和預期不一樣（下面），之後兩次都和預期一樣 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 84 個都和預期一樣；20 個新的 seed 都過 |

- fuzz 沒有再跑：GPU process 那一側和訊息都沒有改。
- **從 `mutations-3.toml` 拿掉 3 條**：它們弄壞的程式（renderer 自己記著讀回來的那一張、分成三個 plane）沒有了，現在由 `media` 做，有 `video_image` 的測試。
- **WPT 的 `resize-during-playback.html` 有一次沒過**：影片播完了才發中途的 `resize`。那一次旁邊有別的在編譯，又有二十幾個 GPU process 同時在結束，驅動停了約 2 秒，而影片只有 1.96 秒。【推論】影像的 thread 要等 Viz 空出一塊共用記憶體才交得出下一張（`compositor` 的 `SharedImages::create_video`），等的時候不會說大小變了；沒有聲音的影片時間照走，`ended` 就先到。只讓 CPU 滿載重現不了（3 次都過）。`main` 上就是這樣，和這一步無關，沒有改。

**在顯示卡上**：`perf` profile 的 `machopo`，視窗裡，影片是 3d 的那兩部（900 張），從本機的 HTTP server 給。顯示卡解和 CPU 解各一次，一次播一部；每次之後看 Windows 的事件，沒有顯示卡的錯誤。

| 影片 | 誰解 | 停在 4 個時間，畫到 canvas 再讀出來 | 拖到 30 個地方、各留一張圖案，最後才畫 | 邊播邊把每張畫到 canvas：畫到幾張 |
| --- | --- | --- | --- | ---: |
| 1080p60 | 顯示卡 | 和 CPU 解的每個像素一樣 | 30 張都不同，合起來的雜湊和 CPU 解的一樣；1.57 秒 | 891 |
| 1080p60 | CPU | | 1.13 秒 | 898 |
| 4K60 | 顯示卡 | 和 CPU 解的每個像素一樣 | 同上；3.72 秒 | 357 |
| 4K60 | CPU | | 2.34 秒 | 302 |

- **讀一張回來**（trace 裡的 `GpuVideoDecoders::Read`）：邊播邊畫時在 canvas 的 thread 上，1080p 中位數 3.2 ms、90% 3.5 ms、最多 28 ms（894 次）；4K 是 7.4、8.2、36 ms（360 次）。比單獨量的（1080p 5 到 6 ms、4K 15 到 21 ms）快，原因沒有查。
- **網頁的 main thread 不等**：播的時候 `drawImage` 一次最多 0.1 ms，等的是 canvas 自己的 thread。
- **留著 30 張圖案時**，影像的 thread 先抄了 26 張，影片沒有停住：30 張減掉可以留著的 3 張和正在顯示的 1 張。
- 4K 兩種解法都畫不滿 900 張：canvas 在 CPU 上畫，3840 × 2160 的來不及。
