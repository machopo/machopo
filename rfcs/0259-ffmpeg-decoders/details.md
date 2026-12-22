# RFC 0259 的細節：FFmpeg 的試編、量測和現成的 crate

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

都是 2026-12-22 做的，在 Windows 11、i9-13900K 上：FFmpeg 9.1（官方的簽章驗證過）、Visual Studio 2022 的 `cl` 和它附的 `clang-cl` 19.1.5、NASM 3.02、GNU Make 4.4.1。原型的程式不在 repo 裡。

## 試編

用的設定：

```
./configure --toolchain=msvc --cc=clang-cl \
  --disable-everything --disable-all --disable-autodetect \
  --enable-avcodec --enable-avutil --enable-swresample \
  --enable-decoder=h264,vp9,aac,opus \
  --enable-static --disable-shared --disable-network --disable-doc \
  --disable-debug --disable-iamf --disable-checkasm --extra-cflags=-MD
```

`cl` 的那一份少 `--cc=clang-cl`。`configure` 自己多開的只有 VP9 要的 `vp9` parser 和 `vp9_superframe_split`；授權回報 LGPL 2.1 or later。

| | `clang-cl` | `cl` |
| --- | --- | --- |
| 三個函式庫的大小 | 8.8 MB（壓縮後 2.7 MB） | 10.4 MB |
| 連進 Rust 的執行檔多出來的 | 4.3 MB | 4.0 MB |
| 寫在 C 裡的組合語言 | 有 | 沒有（MSVC 不支援） |
| 編譯的警告 | 0 | 32 |
| 時間（兩份同時編，各 12 個工作） | `configure` 約 1 分鐘，`make` 約 1 分鐘 | 一樣 |

碰到的：

- 原生 Windows 的 `make` 看不懂 Git Bash 的路徑（`/c/...`、`/tmp/...`），在原始碼的資料夾裡編就沒事。
- `make install` 失敗（指令的引號被切斷），直接從編的資料夾拿 `.lib` 和標頭檔。CI 上用 runner 附的 MSYS2，應該沒有這兩個問題，沒有試過。
- `--extra-cflags=-MD` 之後 C runtime 和 Rust 一致，連結時沒有 `LNK4098`。

- 執行檔多了一個系統的 DLL：`bcrypt.dll`，FFmpeg 的亂數（`av_random_seed`）用的，解碼用不到，`configure` 沒有關掉它的選項。它是 Microsoft 簽章的，renderer 的 sandbox 應該載入得了，第 2 步在 sandbox 裡確認；載入不了時改產生出來的 `config.h`。

## 正確性

片源和 `../0258-media-roadmap/details.md` 的「解碼的速度」一樣（1080p、240 張）；聲音是 20 秒的雙聲道掃頻加雜訊，用 `ffmpeg` 的 `aac` 和 `libopus` 編。比的對象是另一個編好的 `ffmpeg` 9.0.1。

| | 結果 |
| --- | --- |
| H.264 | 240 張的 MD5 相同 |
| VP9 | 240 張的 MD5 相同 |
| AAC | 每個 sample 都相同（我們的多開頭 1024 個，`ffmpeg` 照容器寫的跳過它） |
| Opus | 每個 sample 都相同 |

- H.264 一開始不同：參考用的 MP4 是從沒有時間的 `.h264` 直接包起來的，`ffmpeg` 照時間丟了 2 張。改讀原始的 `.h264`、不丟不補（`-fps_mode passthrough`）就相同。寫測試時參考的輸出要這樣產生。
- AAC 開頭多出來的要由播放流程丟掉（容器或 `skip_samples` 說多少），A 要處理。

## HE-AAC

2026-12-22，Windows 11 內建的編碼器（`ffmpeg -c:a aac_mf -profile:a 4 -b:a 48k`，`ffmpeg` 自己的編碼器做不出來），2 秒的雙聲道掃頻加雜訊，用 CI 編的 Windows 那一份解：

- 檔頭（`2b 11 88 00`）寫的是核心 24 kHz、輸出 48 kHz；每包解出 2048 個 sample（LC 是 1024）。
- 每個 sample 都和 `ffmpeg` 9.0.1 相同。
- 核心只存得下 12 kHz 以下的聲音，更高的由解碼器重建：13.5 kHz 以上的平均音量，原始的是 −27.5 dB，解出來的是 −28.0 dB，把原始的砍到核心存得下的範圍則是 −52.9 dB。
- `-profile:a 28`（第 2 版）做出來的還是第 1 版。

有的檔案檔頭只寫核心的 sample rate（隱含的 SBR），輸出是它的兩倍，沒有試過；所以 sample rate 和聲道數要看解出來的每一段，不能看檔頭。

## 速度

1080p，取三次裡最好的，解一張丟一張：

| | `clang-cl`，1 條 | `cl`，1 條 | `clang-cl`，4 條 | `cl`，4 條 |
| --- | --- | --- | --- | --- |
| H.264 | 340 fps，最慢的一張 28 ms | 287 fps，34 ms | 999 fps | 854 fps |
| VP9 | 287 fps，24 ms | 286 fps，24 ms | 609 fps | 604 fps |

AAC 每秒解約 17 萬包、Opus 約 5 萬包，可以忽略（一秒的聲音大約 50 包）。

## 改壞的封包

每次拿前 12 包，隨機改 1 到 20 個位元組、偶爾截斷或改 extradata，用 1 到 4 條執行緒解。兩份編譯各跑 25 秒：四種格式都沒有當掉（H.264、VP9 各約 2,000 次，AAC 約 24 萬次，Opus 約 17 萬次）。

這只看得到當掉，看不到沒有當掉的越界；也沒有回饋，不知道走到哪裡。所以要第 5 條的找錯用的那一份。

## 交出去的畫面又被寫

2026-12-22 在 macOS 上做第 2 步時，讀 `h264_slice.c` 找到、用自己寫的小串流確認的。

**怎麼發生**：H.264 可以把一張畫面拆成兩半（field：單數行一半、雙數行一半），各自一包。

1. 連續少了另一半的 field 之後（`missing_fields > 1`），`h264_field_start` 不再等第二個 field，第一個 field 一開始就選它輸出。
2. 那一張馬上交出去時，`h264_select_output_frame` 清掉它的 `DELAYED_PIC_REF`。
3. 下一包如果是同一張的另一半，`h264_field_start` 看 `DELAYED_PIC_REF` 判斷「已經交出去、不能再畫」，沒有看到，就畫進同一塊記憶體。

結果：用的人拿著的畫面從 `[90, 90]`（第一行、第二行的灰度）變成 `[90, 100]`，而且同一張又交出來一次。field 和整張隨機混在一起的 600 個小串流裡，45 個發生（1 條和 2 條執行緒都有）。

**確認過是 FFmpeg 的，不是我們用錯**（2026-12-22）：

- 一個只用公開 API 的 C 程式（送封包、收畫面、留著、最後再看一次），串流另外用 Python 照規範寫一份，不經過 machopo 的任何程式：Homebrew 的 FFmpeg 9.0.2 和當天的 `master`（`43ba638`）都重現，第二張從 90/90 變成 90/100。`ffmpeg` 指令解這個檔沒有任何警告。
- FFmpeg 自己的規則是不能這樣寫：`libavutil/buffer.h` 說只剩一個參考時才可以寫，而那張畫面這時 `av_frame_is_writable` 是 0；`h264_field_start` 裡就有一段「This frame was already output, we cannot draw into it anymore」，是 2018-01 為了 OSS-Fuzz 找到的當掉加的（`476665d4de`），只看 `DELAYED_PIC_REF`，漏了這一種。

同一段在 2026-11-28 又修了一個（`a08f7b803e`：畫面已經交出去、另一半不解時，沒有回報進度，多條執行緒會卡死）。它在 `master`，2026-12-22 時還不在 `release/9.1`，我們的 release 也沒有。我們有沒有碰得到，還沒試。

一般的 MP4 把兩半放在同一包，碰不到；惡意的檔案做得出來。只有一條執行緒時是「畫面自己變了」；用的人在別的 thread 讀、或解碼器開多條執行緒時是 data race，違反「用這個 crate 的程式不可能造成 undefined behavior」。

**選項**（選了丙，`README.md` 的第 14 條）：

| | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| 甲 | 在 fork 修：畫面記住自己已經由前面的包交出去，之後的 field 就另開一張（十幾行，試過） | 從根本解決，不多花時間；兩半在同一包時和原本一樣 | fork 從此改了 FFmpeg 的原始碼，每次升級要重看；要發新的 release |
| 乙 | `receive` 時把畫面複製一份 | 不改 FFmpeg | 每張 1080p 多複製 3 MB（在這台 Mac 上約 0.07 ms）；開多條執行緒時不完整：下一包的 thread 可能在複製的同時就在畫 |
| 丙 | 不處理，寫進 `soundness.md`，等上游 | fork 不用改 FFmpeg 的原始碼 | 上面的保證少了這一種；2026-12-22 時沒有找到有人向上游回報（只搜了 GitHub 的 commit 和 issue），沒有人回報就不一定會修 |

Chromium 也是直接用 FFmpeg 畫的畫面，不複製（沒有查它知不知道這個問題）。

**試過甲**（`h264-given-out.patch`，對著 `machopo-v9.1-1`；改過的 FFmpeg 在本機編，全部的測試通過；留著，之後要修或回報時用）：600 個隨機的串流都不再變；少了 field 之後，兩半在同一包的照樣是完整的一張。

## FFmpeg 的版本和修正

| 版本 | 日期 |
| --- | --- |
| 9.0 | 2026-08-03 |
| 9.0.1 | 2026-08-12 |
| 9.0.2 | 2026-09-17 |
| 9.0.3 | 2026-11-28 |
| 9.1 | 2026-11-20 |

- `n9.0` 到 `n9.0.3` 有 1,116 個 commit；照標題粗略地挑，約 89 個碰到我們會編進去的部分（四個解碼器、共用的解碼流程、`libavutil`、`libswresample`），裡面有的其實用不到（編碼器、硬體）。
- `release/9.1` 在 9.1 之後到這一天有 55 個 commit，標題看得出相關的 3 個。
- 舊的 release branch 維護很久：2022 年的 5.1 在 2026-12-04 還出了 5.1.11。
- Chromium 的 FFmpeg 跟著 `master`，上一次合併是 2026-10-02。

## 現成的 crate

| | 是什麼 | 接得上裁剪過的函式庫嗎 | 要 `libclang` 嗎 | 其他 |
| --- | --- | --- | --- | --- |
| `ffmpeg-sys-next` 9.1.1 | 原始的綁定 | 可以（`FFMPEG_DIR`，用 feature 選函式庫） | 要，每次編譯現場產生 | 最多人用；WTFPL |
| `rusty_ffmpeg` 0.17.0 | 原始的綁定 | 不能直接用：從資料夾連結時固定連七個函式庫 | 可以不用（`FFMPEG_BINDING_PATH`） | 到 FFmpeg 8.1；MIT |
| `ffmpeg-next` 9.1.0 | `ffmpeg-sys-next` 上的安全層 | 可以 | 要 | 作者寫明只做維護；WTFPL |
| `rsmpeg` 0.18.0 | `rusty_ffmpeg` 上的安全層 | 同 `rusty_ffmpeg` | 同 `rusty_ffmpeg` | 到 FFmpeg 8.0；MIT |
| `ffmpeg-the-third` 6.0.0 | `ffmpeg-next` 的分支 | 沒有細看 | 沒有細看 | FFmpeg 9.0；WTFPL |

`ffmpeg-next` 的 `Video::data` 和 `Video::plane` 是安全的函式，長度用 `linesize[index] as usize` 算；`linesize` 是有號的，FFmpeg 允許它是負的，那時算出來的是非常大的 slice。`Packet` 也直接實作 `Send` 和 `Sync`。

原型用 `bindgen` 只留 17 個函式，就解得出四種格式。

## 找錯用的那一份要注意的

在 CI 上編得過，也解得出一樣的結果（`progress.md` 的 1b）。拿來 fuzz 過，CI 的和 macOS 上自己編的都是（`progress.md` 的 3a；關掉組合語言：`README.md` 的第 7 條）：

- 那次連結的是 clang 自己的 AddressSanitizer 的 runtime。fuzz 時由 Rust 的 nightly 提供，C 的部分是 runner 上的 clang 編的，兩邊的 LLVM 版本不同。它們的介面很少變，CI 上 clang 15 編的接得起來。macOS 上是 Homebrew 的 clang 23 編的，接得起來；蘋果自己的 clang 沒有試（它的 AddressSanitizer 用自己的版本號，接不上 Rust 的【推論】）。
- 手寫的組合語言沒有標記：裡面的越界看不到，走到哪裡也不會回報。關掉組合語言（`--disable-asm`）時走 C 的版本，檢查得到，但是慢很多。
- 只找得到我們的四個解碼器裡的錯；上游自己的 fuzz（OSS-Fuzz）本來就在找同樣的東西，我們的主要在找「我們用它的方式」的錯，和確認裁剪過的設定沒有特別的問題。

## 參考資料

- FFmpeg：[下載和簽章](https://ffmpeg.org/download.html)、[安全公告](https://ffmpeg.org/security.html)、[授權的指引](https://ffmpeg.org/legal.html)
- Chromium 的 FFmpeg：[README.chromium](https://chromium.googlesource.com/chromium/third_party/ffmpeg/+/refs/heads/master/README.chromium)、[build_ffmpeg.py](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/ffmpeg/scripts/build_ffmpeg.py)
- crate：[ffmpeg-sys-next](https://crates.io/crates/ffmpeg-sys-next)、[ffmpeg-next](https://crates.io/crates/ffmpeg-next)、[rusty_ffmpeg](https://crates.io/crates/rusty_ffmpeg)、[rsmpeg](https://crates.io/crates/rsmpeg)、[ffmpeg-the-third](https://crates.io/crates/ffmpeg-the-third)
