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

在 CI 上編得過，也解得出一樣的結果（`progress.md` 的 1b），還沒有拿來 fuzz（關掉組合語言：`README.md` 的第 7 條）：

- 那次連結的是 clang 自己的 AddressSanitizer 的 runtime。fuzz 時由 Rust 的 nightly 提供，C 的部分是 runner 上的 clang 編的，兩邊的 LLVM 版本不同。它們的介面很少變，但是要試了才知道。
- 手寫的組合語言沒有標記：裡面的越界看不到，走到哪裡也不會回報。關掉組合語言（`--disable-asm`）時走 C 的版本，檢查得到，但是慢很多。
- 只找得到我們的四個解碼器裡的錯；上游自己的 fuzz（OSS-Fuzz）本來就在找同樣的東西，我們的主要在找「我們用它的方式」的錯，和確認裁剪過的設定沒有特別的問題。

## 參考資料

- FFmpeg：[下載和簽章](https://ffmpeg.org/download.html)、[安全公告](https://ffmpeg.org/security.html)、[授權的指引](https://ffmpeg.org/legal.html)
- Chromium 的 FFmpeg：[README.chromium](https://chromium.googlesource.com/chromium/third_party/ffmpeg/+/refs/heads/master/README.chromium)、[build_ffmpeg.py](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/ffmpeg/scripts/build_ffmpeg.py)
- crate：[ffmpeg-sys-next](https://crates.io/crates/ffmpeg-sys-next)、[ffmpeg-next](https://crates.io/crates/ffmpeg-next)、[rusty_ffmpeg](https://crates.io/crates/rusty_ffmpeg)、[rsmpeg](https://crates.io/crates/rsmpeg)、[ffmpeg-the-third](https://crates.io/crates/ffmpeg-the-third)
