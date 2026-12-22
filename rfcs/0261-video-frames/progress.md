# RFC 0261 的進度：影片的畫面進得了 Viz

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 Viz 畫得出 YUV | 🚧 Windows 上做完，macOS、Linux 還沒跑 | |
| 2 照時間換畫面 | 還沒開始（要決定的都定了：`README.md` 的第 10 到 13 條） | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 共用記憶體 | 影片的大塊和其他的分開算：一種用滿時，另一種照樣要得到；放得進別的 region 的不佔大塊；兩端都守 | `cargo test -p ipc`（`region_fuzz`、`shared_buffer` 的 `large_regions_are_apart_from_the_rest`、`a_large_region_is_for_what_fits_no_other`） |
| | renderer 的兩條通道都是這樣 | `cargo test -p protocol --lib a_renderers_tiles_and_videos_leave_each_other_their_regions` |
| 邊界 | 每一種不合法的格式、大小、plane 的位置都是壞訊息；影片的 quad 有上限 | `cargo test -p protocol --lib` 的 `viz::` |
| | 真的 renderer process 送來時結束它 | `cargo test -p browser --test it renderer_process::` |
| | 影片和 tile 的額度分開算；超過額度或 stream 太多是壞訊息 | `cargo test -p viz --lib display::` |
| 顏色 | BT.601、BT.709 × full、limited，和 CPU 算的比，每個 channel 差 2 以內；奇數的長寬、有空白的行距、只取一部分時不混到外面的 | `cargo test -p viz --lib wgpu_renderer::drawing_tests::video`，三個平台各跑一次 |
| 合成 | 圓角、`opacity`、旋轉、縮放、`filter`、嵌在別的 surface 裡、`CopyOutput` | 同上 |
| 換畫面 | 不用新的 frame 就換；換了才重畫；畫面不在了就什麼都不顯示；每個 frame sink 的 stream 是自己的 | `cargo test -p viz --lib -- display:: surface_aggregator:: thread::` |
| | 經過真的 GPU process | `cargo test -p browser --test it gpu_process::` |
| 上傳的一方 | plane 複製得對、大小不對的不收、額度用完不交、放手之後還回來、池子照位元組丟最舊的 | `cargo test -p compositor --lib shared_image::` |

## 做過的檢查

### 第 1 步（2026-12-23，Windows 11）

**和草稿不同的地方**（`README.md` 的「詳細設計」已經照做完的寫）

- 影片的格式不放進 `ResourceFormat`，另外有 `SharedImageFormat`。
- stream 只記號碼，不讓畫面活著：播放流程先說下一張再放掉前一張。
- 控制通道（Viz 是 Browser 的 thread 時）也有影片的大塊。代價：renderer 送給 Browser 的內容超過 16 MiB 時不再用 region，改放在訊息裡；8 到 16 MiB 的和影片共用 3 塊。

**第 2 步要再看的**

- `MAX_VIDEO_STREAMS`（1,024）是第 1 步先給的數字；第 2 步照用（`README.md` 的第 11 條）。
- 影片的 texture 池和 tile 的分開，放完之後最多還留 32 MB，沒有閒置逾時。
- 還沒有人在 renderer 裡叫 `create_video`：`media_ffmpeg` 的畫面在 V 才接上。

**mutation test**

- `mutations.toml`（`protocol`、`viz`、`compositor`、`browser`）：96 條都抓得到。其中兩條（兩條通道各拿掉影片的大塊）是測試一直等、到時間才停，算抓到。第一次跑時漏了 6 條，都補了測試：
  - Y 或 U 超出給的位元組（原本的壞例子都是最後一個 plane 超出）。
  - 畫面太大，但三個 plane 的位置都合理（原本的例子三個 plane 互相重疊，先被那一項擋下）。
  - 影片用到 tile 的額度（兩個額度的數字太近，放得下的張數一樣）。
  - 超出 RGB 範圍的顏色沒有先夾回去就乘上不透明度。
  - 最後一行沒有補到 256 的倍數時，整張不見。
  - compositor 的緩衝池丟的不是最舊的。
- `mutations-ipc.toml`（`ipc` 的大塊）：29 條都抓得到，其中 2 條是測試一直等到時間到。第一次跑時漏了 5 條，都補了測試：
  - 比大塊還長的 region 照樣建、塊數是 0 時還是去等（`core::region` 的 `large_regions_are_counted_apart`）。
  - Browser 轉送時把短的內容放進大塊（`a_region_is_copied_to_one_of_another_pool_with_nothing_between` 的後半）。
  - 建 region 的一端自己也受大塊的規則限制（`large_regions_are_the_childs_alone`）。
  - 兩個 child 之間的通道拿到大塊（`a_writer_that_isnt_ours_gets_nothing_by_what_it_says` 的 host 改成有大塊）。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 9,054 個通過、0 個失敗、3 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| `python3 scripts/test.py ipc fuzz`（四個，各約 90 秒） | 沒有失敗。Windows 上要用 MSVC 的 `link.exe`（`docs/limitations.md` 的「平台和建置」） |
| `python3 scripts/test.py browser fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗：`renderer_message` 82,460 次、`compromised_renderer` 29,680 次、`gpu_message` 143,413 次、`renderer_to_gpu` 65,009 次 |
| `python3 scripts/test.py ipc miri` | 核心和端點的測試都過；跑起來之後才加或改的 4 個（`core::region` 2 個、`shared_buffer` 和 `lanes` 各 1 個）單獨補跑，也過 |
| `python3 scripts/test.py scenarios --window` | 123 個都過，另外 1 個照設計跳過；pipe 和視窗像素的檢查都過。`text-editing` 和 `page-selection-and-contenteditable` 第一次沒過：那時電腦鎖定著，別的程式也打不開剪貼簿（`OpenClipboard` 的錯誤 5）；解鎖後重跑就過 |
| `python3 scripts/test.py boundary`、再 `--explore 20` | 84 個情境都符合預期：82 個過，2 個（`filtered-elements`、`storage-events-near-the-quota`）本來就預期不過；20 個新的 seed 都過 |
