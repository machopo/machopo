# RFC 0267 的進度：硬體解碼，macOS 的 H.264 和 VP9

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 H.264 的解碼器：讀 SPS、呼叫 VideoToolbox、排順序、給 Viz 取樣 | ✅ | 2026-12-25 |
| 2 接上 `<video>`：sandbox、期限、預設打開；在真的 machopo 上確認；量；文件 | | |
| 3 VP9：訊息的格式、讀開頭、`vpcC` | | |

第 1 段做完時還沒有接上 `<video>`：`machopo` 在 macOS 上照樣用軟體解。

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 讀 SPS | 大小、裁切（4:2:0、4:2:2、4:4:4、沒有顏色、交錯）、寬的像素、色彩、範圍、scaling list、三種寫順序的方式、VUI 的每一段；截斷的、改掉幾個 byte 的 20 萬份不 panic | `cargo test -p media_base` |
| | 「要等幾張」：19 個 level 和大小、level 1b、只有 intra 的、寫得比上限多的 | 同上 |
| | 七部樣本的大小、像素、色彩、範圍和 FFmpeg 說的一樣；「要等幾張」不比實際需要的少；重新組的 `avcC` FFmpeg 照樣解 | `cargo test -p media_ffmpeg --test it h264_parser::` |
| | `media` 改用共用的之後，收不收一部影片沒有變 | `cargo test -p media --lib h264` |
| 照顯示的順序 | 等夠了才交；同時間的照先來後到；比上一張早的報錯；中途改「要等幾張」 | `cargo test -p viz --lib video_toolbox_output_queue` |
| 哪些封包不送、什麼時候重建 | 從 open GOP 的 key 開始，前面那幾張有時間、沒有時間都不送；只有編碼的大小或範圍變了才重建，各自單獨變；換了又換回來；`avcC` 裡沒有 SPS | `cargo test -p viz --lib h264_stream` |
| | 10 bit、交錯、太小、太大（看得到的和編碼的分開）、讀不懂、SPS 互相矛盾的都說不行 | 同上 |
| 畫面給 Viz | IOSurface 的兩個 plane 經過 wgpu 畫出來：畫面在裡面的什麼位置、放大、只取一部分、讀回來、和別的畫面在同一個 frame 裡 | `cargo test -p viz --lib decoded` |
| | 別的像素格式、比 device 的上限大的不收 | `cargo test -p viz_platform --lib macos::io_surface` |
| 出錯 | 沒有回答、報錯、包被丟掉各是一種錯；不對的 `avcC` 建不起來 | `cargo test -p viz_platform --lib macos::video_toolbox` |
| 真的硬體 | 三部影片（四邊都裁、B-frame、full range）從頭，一部從 open GOP 的 key：每個像素、時間、大小、色彩都和軟體解的一樣；拿著 8 張、解碼器先關掉也是 | 手動、一次一個：`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` |
| | 一條 stream 中途換三次：大小一樣換 SPS、換大小又換範圍、再換回來 | 同上 |
| | 前 7 張不顯示的照樣解；32 個同時解 | 同上 |
| | 24 個封包輪流弄壞一個，每次都報錯，不會卡住 | 手動：`cargo test -p viz --lib what_is_no_h264_is_an_error -- --ignored` |

## 做過的檢查

2026-12-25，MacBook Air（M4，24 GB，macOS 26.7.3）。

### 第 1 段

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,277 個通過、0 個失敗、9 個照設計跳過 |
| 跳過的裡面，真的硬體的 5 個手動跑 | 都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `viz` 拿掉只有 macOS 才編的部分再跑 clippy，像 Linux 那樣 | 過 |

**32 個同時解的記憶體**：先用 4 個、12 個試，再跑 32 個。測試的 process 最高 217、244、268 MB（640 × 368，每個留一張）；整台的可用記憶體沒有變。

**第一個解碼器要多久**：一般的資料夾裡 45 到 58 ms，和原型一樣。從 `target/debug/deps` 跑測試時是 0.7 秒：系統會看執行檔所在的資料夾，那裡有 15.8 萬個檔案。`machopo` 不受影響。

**關掉還在解的 session**：macOS 26.7.3 會等手上的解完，畫面都拿得到（1080p 和 4K，各 1、4、12 張）。文件沒有這樣寫，所以沒解完的畫面自己拿著 session，不靠這件事。

**找到的問題**

- 拿來比的 FFmpeg 不全對：影片沒寫色彩的矩陣、下一段寫了的，FFmpeg 交出前一段最後幾張時會填下一段的。測試改成每一段各自用軟體解，再接起來比。
- `media` 改用共用的 `Samples` 時，沒有顏色的影片（FFmpeg 解得出來）一度變成不收，`media` 原本的測試抓到，已改回。GPU 還是只收 4:2:0。

**mutation test**（`mutations-1a.toml` 59 條、`mutations-1b.toml` 41 條）：

- 讀 SPS 的 59 條全部抓到。第一次有一條沒抓到（不是 baseline 的 profile 也當成有 level 1b），補了測試。
- 解碼器的 41 條抓到 39 條，其中一條（等不到時一直等）是卡住。第一次有四條沒抓到：編碼的大小、看得到的大小、只變大小、只變範圍。原本的樣本兩件事一起變，看不出是哪一個，改用自己寫的 SPS 各自測。另一條沒抓到的是重建時先把手上的畫面交出來：不交也會照順序來，只是晚幾包，所以拿掉了那一行。
- 沒抓到的 2 條是等價的，寫在 `docs/test-gaps.md`：沒解完的畫面拿著 session；先看錯誤的號碼再看有沒有畫面。

**沒有試的**：Windows 上重跑改成共用的那幾個測試（`by_the_gpu.rs` 現在兩個平台共用，封包的時間改成照顯示的順序，多了兩個測試）；Intel 的 Mac、兩張顯示卡的 Mac。
