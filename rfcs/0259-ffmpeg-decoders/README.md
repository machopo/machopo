# RFC 0259：FFmpeg 的解碼器（fork、預先編好的函式庫和包它的 crate）

- 開始日期：2026-12-22
- 狀態：✅ 已完成：2026-12-22
- 細節：`details.md`；進度和驗收：`progress.md`

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 F。範圍、格式、為什麼用 FFmpeg、軟體解碼放在 renderer，都在那份決定了，這裡不重複。

## 摘要

machopo 要解 H.264、VP9、AAC、Opus。這份做了三樣東西：(1) FFmpeg 的 fork `machopo/grempreg`，它的 CI 把裁剪過的 FFmpeg 編成三個平台的靜態函式庫，連同 Rust 的綁定放上 release；(2) machopo 裡一個新的 crate `media_ffmpeg`，編譯時下載並驗證它，包成安全的「給一包壓縮資料，拿回一張畫面或一段聲音」；(3) 對這個 crate 的 fuzz 和跟著 FFmpeg 升級的做法。

網頁上還看不到差別，因為還沒有人用它。`<audio>`（路線圖的 A）的最後一段和 `<video>`（V）接上去之後才播得出來。

## 動機

- 開始時 machopo 沒有任何影音的解碼器，路線圖的 A 最後一段和 V 都要等這份。
- FFmpeg 是 C，解析的是網頁給的資料。誰編的、哪一版、怎麼包、怎麼測，要在有人用它之前定好，不能等播放流程寫到一半時才補。

目標：

1. 開發的人不用裝任何東西：`cargo build` 自己下載編好的函式庫，雜湊不符就停下來。
2. 用這個 crate 的程式不可能造成 undefined behavior（假設 FFmpeg 本身沒有錯；它有錯時靠 renderer 的 sandbox）。做到了，除了第 14 條的那一種。
3. 四個解碼器的輸出和 `ffmpeg` 相同。
4. 出安全更新時，machopo 換一個版本只要跑一個指令、看測試。

**不在範圍內**：

- 拆容器、播放流程、`canPlayType`、影音對時：A、V、S。
- 把畫面直接解到要交給 Viz 的共用記憶體（FFmpeg 的 `get_buffer2`）：V 或 L1 開始時看要不要，這份的介面不擋它。
- 硬體解碼：H。
- 解碼器的介面（軟體和硬體共用的那一個）：V 定；這份的 crate 是它底下的一種實作。

要解決的 `docs/limitations.md` 裡的限制：無。

## 設計概要

用這個 crate 的程式（A、V）看到的是這樣：

```rust
let mut decoder = VideoDecoder::new(VideoCodec::H264, &extradata, limits, threads)?;
decoder.send(&packet, timestamp)?;
while let Some(frame) = decoder.receive()? {
    // frame.y()、u()、v()：每一列的位元組；frame.width()、frame.timestamp()……
}
decoder.flush(); // 拖曳之後
```

聲音是另一個型別 `AudioDecoder`，方法一樣，拿到每個聲道的 `f32`。原本打算只有一個 `Decoder`：它給的東西會是「畫面或聲音」，每個用的人都要處理不會發生的那一種；長寬的上限和執行緒數也只有影像有。

開發 machopo 的人：和現在一樣 `cargo build`。第一次會多下載約 3 MB，之後不用網路。

升級 FFmpeg 的人：

1. 在 `grempreg` 把 `machopo` 分支移到新的修正版，推 `machopo-v9.1.1-1` 這樣的 tag，等 CI（每個平台幾分鐘）。
2. 在 machopo 跑 `python3 scripts/ci.py ffmpeg machopo-v9.1.1-1`，它下載新的 release、算好雜湊、改好設定。
3. 跑這個 crate 的測試和 fuzzer，照它的 `soundness.md` 重看一次假設。

整個步驟在 `docs/README.md` 的「升級 FFmpeg」。

## 詳細設計

### fork：`machopo/grempreg`

- `machopo` 分支從 FFmpeg 的 tag `n9.1` 開始。FFmpeg 的原始碼沒有改；之後要改時照其他 fork 的規則（`machopo:` 註解、記在 `README.machopo.md`）。
- 我們的東西都在 `machopo/` 底下：裁剪的設定、編譯的腳本、給 `bindgen` 的標頭檔和要留下的函式清單。加上一個 workflow。這樣換到新的 FFmpeg 時不會衝突。
- repo 改了名字，但 `README.machopo.md` 和 repo 的描述寫明它是 FFmpeg 的 fork，授權和版權的檔案原樣留著；函式庫照舊叫 `avcodec`、`avutil`、`swresample`。

**裁剪**：只編 `h264`、`vp9`、`aac`、`opus` 四個解碼器，和它們要的三個函式庫；不編拆容器、編碼、濾鏡、網路、硬體解碼，不開 GPL 和「version 3」的部分。完整的設定在 `details.md` 的「試編」。

**一個 release 裡有什麼**，每個平台一個壓縮檔：

- 三個靜態函式庫。
- `bindgen` 從同一份標頭檔產生的綁定，只留用得到的函式和型別。每個平台一份：C 的 enum 在 Windows 上是有號的、其他平台不一定，不能共用。
- FFmpeg 的授權檔案，和一份紀錄：FFmpeg 的 commit、完整的設定、編譯器的版本。
- 要連結哪些系統的函式庫（Windows 上是 `ole32`、`user32`、`bcrypt`）。

四份都編得過、都解得出和 `ffmpeg` 一樣的結果，才一次做出 release；做出來之後不再換檔案，因為 machopo 記著它們的雜湊，要改就推新的 tag。

| 平台 | 編譯器 | runner |
| --- | --- | --- |
| Windows x86-64 | `clang-cl`，動態的 C runtime（和 Rust 一致） | `windows-2022` |
| macOS arm64 | Xcode 的 clang | `macos-15` |
| Linux x86-64 | clang | `ubuntu-22.04` |
| Linux x86-64，找錯用 | clang，加上 AddressSanitizer 和 fuzz 的標記 | `ubuntu-22.04` |

### machopo 的 crate：`media_ffmpeg`

**下載**（`build.rs`）：

- 用哪個 tag、每個平台的 SHA-256 寫在 crate 裡的 `grempreg.txt`。下載到 cargo 的資料夾底下，驗證過才解開；已經有驗證過的就不再下載。
- 環境變數 `GREMPREG_DIR` 指到本機的資料夾時改用那一份，不下載也不驗證：改 fork、或在沒有編好的平台上用。
- 沒有對應的平台、下載失敗、雜湊不符：停下來說明原因，不換成別的版本。
- 編 fuzzer 時連結找錯用的那一份；沒有那一份的平台用平常的，印出警告。

**安全的那一層**是 machopo 裡第四個可以寫 `unsafe` 的 crate（其他的是 `bindings`、`ipc`、`viz_platform`）。它守住的，論證在它的 `soundness.md`：

| 要注意的 | 怎麼守 |
| --- | --- |
| FFmpeg 會讀到壓縮資料的結尾之後 | 複製到自己的 buffer，後面補它要求的 64 個零 |
| 行寬（`linesize`）可以是負的，也比畫面寬 | 照每一列交出去，算位置時檢查，負的和太短的當成錯誤 |
| 解析度、格式、聲道數在中途會變 | 每一張都重新讀，不記上一張的 |
| 畫面的記憶體是 FFmpeg 的，解碼器還拿它當參考 | 交出去的只能讀，並且拿著它的參考計數 |
| 解碼器在 thread 之間移動 | 可以交給別的 thread，不能同時用 |
| 惡意的檔案說自己非常大 | 開解碼器時給上限：整張的在 FFmpeg 配置之前檢查，每一邊的在拿到畫面時檢查 |
| 函式庫和綁定對不上 | 兩個在同一個壓縮檔裡；測試比對版本號 |
| FFmpeg 的 log 寫到 stderr | 關掉 |

它只做解碼：不知道檔案格式、網頁、畫面怎麼顯示，不依賴 machopo 的其他 crate（`base` 除外）。

支援的像素格式只有 8 bit 的 4:2:0（路線圖第 2 條的格式和 L1 收的）；其他的（10 bit、4:4:4）回報「不支援」，不交出去。

### 測試

- **正確性**：每種格式自己做的小檔案放在 crate 裡（另外有 HE-AAC 兩版、裁切的和交錯的 H.264），影像的雜湊、聲音的 PCM 和 `ffmpeg` 的輸出比。檔案是拆好的一包一包，因為這個 crate 不認得容器。
- **壞資料**：固定的幾組改壞的封包，不能當掉，要回報錯誤或照樣解。
- **安全的那一層**：負的行寬、中途換解析度、拿著畫面時關掉解碼器、`flush` 之後再解。
- **授權**：測試檢查 `avcodec_license()` 是 LGPL 2.1，不小心打開 GPL 的部分時會失敗。
- **下載**：雜湊不符、沒有這個平台時停下來。
- **sandbox**：在三個平台的 renderer 的 sandbox 裡真的解一張（FFmpeg 會開 thread、問 CPU 支援什麼，在 Windows 上多用一個系統的 DLL）。
- **fuzz**：每天的 CI 用找錯用的那一份跑 20 分鐘，四個解碼器各一個 target，和 `browser` 的 fuzzer 同一種做法。輸入的格式就是測試的樣本，所以從樣本開始；中間穿插用的人會做的事（`flush`、先不收、留著之前的畫面、1 到 4 條執行緒），檢查和 `cargo test` 的共用。跑完把找到的輸入再用平常的那一份跑一次。
- **升級的指令**：用假的 release 和 FFmpeg 的 repo 測，不連網路。

### 分階段

1. **fork 和 CI**：建 `machopo/grempreg`，三個平台和找錯用的那一份，第一個 release。
2. **crate**：下載和驗證、安全的那一層、測試、`soundness.md`；`sanity.py unsafe` 的清單、`docs/architecture.md`、`CLAUDE.md` 的 `unsafe` 那一條。
3. **fuzz 和升級**：每天的 CI、更新雜湊的指令、FFmpeg 出新的修正版時提醒；`docs/README.md` 的「升級 FFmpeg」。

A 的最後一段和 V 可以開始用了；用的時候要知道的在 `crates/media_ffmpeg/README.md` 的「用法」。

## 缺點

- **多一個 fork 要跟**：9.0 發布後四個月出了三個修正版；之後大約每一到兩個月要升一次，還要有人留意安全的公告。
- **C 的記憶體錯誤擋不住，只關得住**：安全的那一層只保證我們用它的方式是對的，FFmpeg 自己的錯靠 renderer 的 sandbox。
- **組合語言測不到**：找錯用的工具看不到手寫的組合語言裡的錯誤。
- **執行檔大約多 4.3 MB**（Windows 上量的）。
- **第一次編譯要網路**，和 V8 一樣。
- **改 fork 的人在 Windows 上要多裝**：Visual Studio 的 clang、`nasm`、`make`。

## 理由和其他做法

- **用現成的 crate**（`ffmpeg-next`、`ffmpeg-sys-next`、`rusty_ffmpeg`）：第 3 條，比較在 `details.md` 的「現成的 crate」。
- **微軟的 `cl`**：第 2 條。
- **把函式庫放進 machopo 的 git**：第 6 條。
- **像 Chromium 那樣不用 FFmpeg 的 `configure`，把每個平台的設定產生好、用自己的建置系統編**：不用 `make` 和 `sh`，但是要自己維護每個平台的檔案清單，每次升級都要重做；我們只在 CI 編一次，省不到什麼。
- **不做**：沒有 H.264 和 AAC，大部分的影片都播不了。

## 先例

- **rusty_v8 的 fork**：照做的是「fork 的 CI 編好、連同綁定放上 release、編譯時下載」。不照做的是它沒有釘住雜湊。
- **Chromium**：照做的是只編用得到的解碼器、Windows 用 `clang-cl`。不照做的是跟著 `master`、每個平台產生好設定檔。
- **Firefox**：自己帶一份裁剪過的 FFmpeg（`media/ffvpx`），用自己的建置系統編。

## 已決定的事項

2026-12-22 確認：

1. **用 FFmpeg 9.1 的 release branch**。每出一個修正版就升；嚴重、又影響到我們四個解碼器的漏洞不等修正版，先從 release branch 拿那個修正；大版本大約一年換一次，或 9.1 不再維護時換。不選 `master`（Chromium 的做法）：新功能我們用不到，新的程式碼卻要自己把關，沒有那個人力。不選 9.0：比較穩一點，但是更早要換大版本。
2. **三個平台都用 clang 編，Windows 是 `clang-cl`**，CI 寫明編譯器的版本並記在 release 裡；Linux 在 `ubuntu-22.04` 編，新舊的系統都連結得了。不選微軟的 `cl`：H.264 慢約 15%（它不支援寫在 C 裡的組合語言）。
3. **綁定由 fork 的 CI 用 `bindgen` 產生，安全的那一層自己寫，是 machopo 裡一個新的 crate，只做解碼**。不選 `ffmpeg-sys-next`：每台機器都要裝 `libclang`。不選 `ffmpeg-next`：安全的函式直接相信 FFmpeg 給的行寬，而且只在維護。不把安全的那一層放在 fork：machopo 的 `sanity.py`、mutation test 和安全文件管不到。
4. **fork 是 `machopo/grempreg`**，在組織裡、用自己的名字；其他的 fork 之後慢慢搬過去。不選 `wusyong/FFmpeg`。
5. **平台和編好的 V8 相同**（Windows x86-64、macOS arm64、Linux x86-64），**再加一份找錯用的 Linux x86-64**，只給每天的 CI。不選更多平台：那些平台本來就要自己編 V8，可以用同一個腳本自己編 FFmpeg。不選只有三份：沒有標記時，fuzz 只看得到當掉，看不到偷偷讀寫到範圍外。
6. **編譯時自動下載，SHA-256 寫在 machopo，不符就停下來**；可以用環境變數改用自己編的；雜湊由指令更新，不手抄。不選不驗證（現在的 V8）：這份函式庫解析網頁的資料，release 被換掉時沒有別的地方會發現。不選放進 git：每次升級多約 8 MB，永遠留在歷史裡。

開始第 1 步時（2026-12-22）：

7. **找錯用的那一份關掉組合語言**：組合語言沒有標記，裡面的越界看不到，也不知道 fuzz 走到了哪裡；關掉時走的是做同樣事情的 C 版本，都看得到。正式的那一份另外用同樣的輸入跑，只看會不會當掉。不選不關：測的和平常跑的一樣，但是看不到的正好是最容易出錯的部分。

開始第 2 步時（2026-12-22）：

8. **crate 叫 `media_ffmpeg`**，對應 Chromium 的 `//media/ffmpeg`，和 `viz`、`viz_platform` 同一種取法。不選 `ffmpeg`：會和 FFmpeg 本身、同類的 crate 搞混。不選放進 `media`：整個播放流程都會變成可以寫 `unsafe` 的地方，也會和做 `<audio>` 的人改到同一個 crate。
9. **開幾條執行緒由用的人指定，預設 1**。只有播放流程知道畫面大小、同時有幾個影片、分頁是不是在背景。不選 crate 自己照畫面大小算（Chromium 的做法：H.264 的 1080p 開 3 條、4K 開 12 條，最少 2、最多 16）：它看不到別的影片。不選固定 1 條：4K 和慢的電腦可能來不及。
10. **長寬的上限由用的人傳進來：每邊最多 8192，整張最多 8192×4352 個 pixel**，超過就在配置記憶體之前回報「不支援」。每邊是 Viz 的 `MAX_TEXTURE_SIZE`，更大的畫不出來；整張是 H.264 和 VP9 最高等級的上限，8K 收得下。不選只限每邊：最壞多用約 7 成記憶體，只多收幾乎沒有人用的大小。不選 Chromium 的（每邊 32767，整張約 5.4 億個 pixel）：超過 8192 的我們顯示不了。
11. **聲音開頭多出來的 sample 由播放流程丟，FFmpeg 都不丟**（`AV_CODEC_FLAG2_SKIP_MANUAL`）：`media_ffmpeg` 給的聲音包含它們。Opus 的寫在自己的檔頭，AAC 的寫在容器裡，由同一個地方看才有同一套規則；拖曳時本來就要能丟掉前面幾個 sample。不選照 FFmpeg 的預設（它丟 Opus 的，不知道 AAC 的）：MP4 裡的 Opus，容器也會寫要丟多少，容易丟兩次。Chromium 用的是預設，只有 MSE 的 MP4 裡的 AAC 不讓它丟；但它的 `<video src>` 連拆容器也用 FFmpeg，容器裡寫的 FFmpeg 都知道，我們不是。
12. **`build.rs` 呼叫系統的 `curl` 下載，在 Rust 裡用 `sha2`、`flate2`、`tar` 驗證和解開**（`tar` 是新的，只在編譯時用）。Windows 11 和 macOS 內建 `curl`，Linux 上安裝 Rust 的官方指令就是用它。和 rusty_v8 同一種做法，但不像它依序試 `deno`、`python`、`curl`：每台電腦走同一條路，出錯時好查。不選在 `build.rs` 裡用 `reqwest`：每個人都要先多編一套網路和 TLS。不選系統的 `tar`：Windows 上可能是 Git 附的那個，它把 `C:\` 當成遠端主機。
13. **第 2 步在 macOS 上做；HE-AAC 兩版都在那裡用系統附的 `afconvert` 做出測試檔，試過的才寫「支援」**。macOS 是主要的驗收平台，在那裡編也不用等 GitHub 的機器。第 1 版在 Windows 上已經用系統的編碼器做出檔案、解對了（`details.md` 的「HE-AAC」）；第 2 版（連立體聲也省掉）Windows 做不出來。
14. **H.264 交出去的畫面又被寫：當成已知的問題，不修，等 FFmpeg 更新**（2026-12-22，`details.md` 的「交出去的畫面又被寫」）。後果只是畫面的一半變了，不會越界，一般的影片碰不到；fork 繼續不改 FFmpeg 的原始碼。代價是 `media_ffmpeg` 的「safe 的程式不會有 undefined behavior」少了這一種，寫在它的 `soundness.md`。有一個測試確認 bug 還在，升級到修好的版本時會失敗。不選在 fork 修（每次升級要重看一個自己的修正），不選複製一份（每張多花時間，多條執行緒時還擋不完全）。

開始第 3 步的後半時（2026-12-22）：

15. **每天的 CI 比對 FFmpeg 的 tag，同一系列有新的修正版就失敗**：`nightly.yml` 的 `ffmpeg-release` 跑 `ci.py ffmpeg --check`，幾秒；升級之前每天都是紅的。9.2 這種新的系列只印出來：它帶來的是新功能，舊的系列還會繼續出修正版。看的是 FFmpeg 在 GitHub 的鏡像，和 fork 的上游同一個。不選只寫進文件：這份函式庫解析網頁的資料，9.0 出來後不到四個月有三個修正版、第一個只隔 9 天，靠人記容易漏。Chromium 沒有對應的做法，它跟著 `master` 定期合併。

## 待決定

沒有。

## 之後的可能

- 解到共用記憶體，省一次複製（V、L1）。
- VP8、AV1：VP8 只要改裁剪的設定；AV1 要另外的解碼器（路線圖的「之後的可能」）。
- rusty_v8 的 prebuilt 也釘雜湊。
