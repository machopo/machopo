# RFC 0259 的進度：FFmpeg 的解碼器

<!-- 設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-22
完成日期：2026-12-22（macOS arm64、Windows 11、Linux x86-64 的 CI）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 fork 和 CI：`machopo/grempreg`，第一個 release `machopo-v9.1-1` | ✅ | 2026-12-22 |
| 2 crate：`media_ffmpeg` | ✅ | 2026-12-22 |
| 3 fuzz 和升級 | ✅ | 2026-12-22 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| fork | 從原始碼到一個平台的壓縮檔，一個指令 | 在 `grempreg` 跑 `python machopo/build.py`（Windows 上約 1 分半） |
| | 編出來的只有四個解碼器，LGPL 2.1，有組合語言 | `build.py` 的 `check_configuration`，不符就停下來 |
| | 壓縮檔裡的函式庫和綁定連得進 Rust，四種格式和 `ffmpeg` 9.0.1 的輸出相同（影像逐位元組，1 條和 4 條執行緒；聲音差不到 16 bit 的一階） | `build.py` 最後跑的 `smoke.rs`，CI 在每個平台都跑 |
| 下載 | `cargo build` 自己下載、驗證、連結 FFmpeg；雜湊不符、沒有這個平台時停下來 | `cargo test -p media_ffmpeg --test it release::` |
| 解碼 | 四種格式和 HE-AAC 兩版的輸出和 `ffmpeg` 相同（影像逐位元組，1 條和 4 條執行緒；聲音差在 16 bit 的 2 階以內） | `cargo test -p media_ffmpeg --test it decode::` |
| | 上限、不支援的格式、`flush`、關掉解碼器之後的畫面 | `cargo test -p media_ffmpeg --test it use_of_it::` |
| | 交出去的畫面不會再變，除了已知的那一種（第 14 條） | `cargo test -p media_ffmpeg --test it h264_fields::` |
| | 怪的 `AVFrame`、授權是 LGPL 2.1、版本號和綁定一致 | `cargo test -p media_ffmpeg --lib` |
| 壞資料 | 改壞的封包 | `cargo test -p media_ffmpeg --test it bad_data::` |
| | 四個 fuzzer 跑得起來、抓得到放進去的 bug；每天的 CI 跑 | `python3 scripts/test.py media_ffmpeg fuzz`；`nightly.yml` 的 `media-fuzz` |
| sandbox | 在 renderer 的 sandbox 裡真的解一段，三個平台 | `cargo test -p shell --test it renderer_sandbox` 的 `a_video_is_decoded_in_the_sandbox` |
| 升級 | 更新雜湊只要一個指令；FFmpeg 出了新的修正版時會知道 | `python3 scripts/ci_ffmpeg_test.py`；`python3 scripts/ci.py ffmpeg --check`（`nightly.yml` 的 `ffmpeg-release`） |

## 做過的檢查

都是 2026-12-22 做的。

**測試**

| 平台 | 跑了什麼 | 結果 |
| --- | --- | --- |
| macOS arm64 | `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 9037 個測試通過，其他也都過 |
| Linux x86-64（CI） | 第 2 步做完時（`47022d2d`）的 `cargo test --workspace` | 9031 個通過 |
| Windows 11（i9-13900K，debug，`eda1f8a7`） | `cargo test -p media_ffmpeg`、`cargo test -p shell --test it renderer_sandbox`；沒有跑整個 workspace | 57 個、14 個通過。`machopo.exe` 靜態地匯入 `bcrypt.dll`（看過它的匯入表），renderer 的 sandbox 載入得了 |

**fork 的 release**

- CI 編的四份（https://github.com/machopo/grempreg/actions/runs/51052394454 ，`3ac2f082e0`）都編得過、解得對：

  | 平台 | 編譯器 | 壓縮檔 |
  | --- | --- | --- |
  | Windows x86-64 | `clang-cl` 19.1.5、NASM 3.02 | 2.7 MB |
  | macOS arm64 | Xcode 16.4，Apple clang 17.0.0 | 1.9 MB |
  | Linux x86-64 | clang 15.0.7、NASM 2.15.05 | 2.2 MB |
  | Linux x86-64，找錯用 | clang 15.0.7，沒有組合語言 | 13.9 MB |

- 從公開的網址下載四份，雜湊和 CI 算的相同，內容齊全（函式庫、綁定、授權、編譯的紀錄）。Windows 那一份用試編時的程式（1080p、240 張；20 秒的聲音）再解一次：每張、每個 sample 都相同，速度也一樣（H.264 單執行緒約 346 fps，VP9 約 295 fps）。
- 弄壞 `build.py` 要擋的 12 處，每一處都停下來：多一個解碼器、少一個解碼器、授權變成 GPL、沒有 `nasm`、找錯用的那一份帶著組合語言、改掉影像封包的一個位元組、改掉聲音的一個 sample、少算一張、把行尾的 padding 算進去、編譯器換了版本、在 Windows 上用 `--fuzz`、原始碼是 CRLF。
- 找到、改掉的：
  - `bindgen` 不產生帶參數或轉型的巨集（`AVERROR_EOF`、`AVERROR(EAGAIN)`、`AV_NOPTS_VALUE`、版本號），改成在 `bindings.h` 裡寫成常數，由每個平台的 C 編譯器算。
  - 有兩份 Visual Studio 時，比較新的那份可能沒有 `clang-cl`：先找兩樣都有的。
  - FFmpeg 沒有規定換行，Windows 的 runner 會把 `configure` 轉成 CRLF：workflow 在 checkout 之前關掉轉換，`build.py` 也會檢查。
  - macOS 的 SDK 有 `CoreFoundation`、`CoreMedia`、`CoreVideo` 時，`configure` 就叫 `libavutil` 連結它們，只有硬體解碼用得到：略過這三個，解碼檢查連結時不帶它們，真的有東西用到就會失敗。
- 第一次推送帶著 FFmpeg 的整個歷史（約 12.8 萬個 commit）時，GitHub 沒有登記 workflow，再推一個 commit 才出現。

**crate**

- **找到 FFmpeg 的一個 bug**，當成已知的問題（第 14 條，`details.md` 的「交出去的畫面又被寫」）：H.264 的 field 分開送時，交出去的畫面又被寫。`ffmpeg_still_draws_into_a_field_given_out_alone` 確認它還在；`a_picture_given_out_stays_as_it_was` 只放過這一種（單數行或雙數行其中一種變了），臨時改成三萬組、換一個 seed 跑過一次，也沒有別種。
- 找到、改掉的：
  - 畫面超過 `max_pixels` 時，VP9 說「不支援」，H.264 只說「資料壞了」（`h264_decode_frame` 把裡面的錯誤都換成同一個）。`VideoDecoder` 自己比對串流說的大小，第 10 條要的「不支援」才成立。
  - 綁定沒有 `AV_CODEC_FLAG_UNALIGNED`；沒有設它時，從左邊裁掉的寬度會被取整，畫面偏掉。
- 裁切的樣本另外驗證：同一段不裁切、解出來之後用手裁，雜湊相同。
- HE-AAC 的兩版用 `afconvert` 做得出來，`ffmpeg` 和 `media_ffmpeg` 都當成 48 kHz、兩聲道。

**fuzz**

- **確認抓得到**：在 FFmpeg 的副本裡每個解碼器拿掉一個檢查，四個都抓到。AAC 6 秒、VP9 10 秒、Opus 1 秒；H.264 三個 seed 裡兩個在 12 秒內抓到，一個 75 秒沒有。抓到的輸入在沒有動過的 FFmpeg 上都不會當掉。
  - 一開始 H.264 和 Opus 沒抓到。拿掉的檢查裡，有兩個拿掉之後不會越過一塊記憶體（只在同一個 struct 或封包後面的 64 個零裡面），換了別的；H.264 換了之後還是沒有，因為樣本每張只有一個 slice。
  - 所以加了樣本 `h264_interlaced`（交錯、兩個 slice、CAVLC），走到的地方也從 6,804 變成 7,836。
- 正式跑的兩次都沒有找到問題，留下的輸入用平常連結的那一份（有組合語言）全部跑過，也沒有：

  | | H.264 | VP9 | AAC | Opus | 留下的輸入 |
  | --- | --- | --- | --- | --- | --- |
  | macOS，8 分鐘（FFmpeg 用 Homebrew clang 23.1.2 在本機編） | 196,800 次 | 123,511 次 | 505,902 次 | 324,987 次 | 7,338 個 |
  | CI，30 分鐘（release 的那一份；https://github.com/machopo/machopo/actions/runs/51070725660 ） | 206,232 次 | 308,011 次 | 452,700 次 | 580,941 次 | 6,897 個 |

- CI 的整個 job 33 分半，編譯只要 23 秒。之後每天跑 20 分鐘（使用者要求）：語料每天接著用。

**升級**

- `ci.py ffmpeg --check` 對真的 FFmpeg 的 tag：9.1 是這個系列最新的，半秒；`ffmpeg-release` 在 CI 上 11 秒，過（https://github.com/machopo/machopo/actions/runs/51078510070 ）。
- `ci.py ffmpeg machopo-v9.1-1`（釘住的那一個）：重新下載四份、算雜湊，寫出來的 `grempreg.txt` 和原本逐位元組相同，18 秒。真的換到另一個 release 還沒有做過，要等 fork 有下一個。

**mutation test**：96 條全部抓到。

| 範圍 | 條數 | |
| --- | --- | --- |
| `media_ffmpeg` 的程式和 `build/prebuilt.rs` | 60 | 其中 1 條是卡住（開不成的解碼器照樣當成解碼器：等不到「沒有了」，60 秒後結束） |
| fuzzer 的檢查、`Release::build`、`test.py media_ffmpeg fuzz` | 16 | |
| `ci.py ffmpeg` | 20 | |

第一輪有 9 條沒抓到：5 條補了測試（執行緒數的上下限、封包送完才發現超過上限、剛好在上限的壞封包、壞掉的 frame、FFmpeg 不能印東西）；3 條把程式改簡單就沒有了（多看一次 full range 的格式、每一包之後要記得放掉封包、只關一次 log）；1 條是等價的（`finish` 送空的封包和送 null 對 FFmpeg 一樣），改成「`finish` 什麼都不做」，抓到。
