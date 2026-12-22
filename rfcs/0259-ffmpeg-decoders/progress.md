# RFC 0259 的進度：FFmpeg 的解碼器

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-22

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a fork 的內容在本機寫好，Windows 上跑過 | ✅ | 2026-12-22 |
| 1b 推到 `machopo/grempreg`，CI 編四份，第一個 release | ✅（`machopo-v9.1-1`） | 2026-12-22 |
| 2 crate | ✅（三個平台都過） | 2026-12-22 |
| 3a fuzz | ✅ | 2026-12-22 |
| 3b 升級 | 寫好了；`ffmpeg-release` 還沒在 CI 上跑過 | |

## 接著做

下一個 `grempreg` 的 release（升級 FFmpeg 時）一起改的：

- `link.txt` 不列 Linux 用不到的 `atomic`（下面 1b 的最後）；之後 `build/prebuilt.rs` 可以拿掉略過它的那一段。
- `bindings.h` 加 `AV_CODEC_FLAG_UNALIGNED`（它是帶轉型的巨集，`bindgen` 不產生）；之後拿掉 `src/ffi.rs` 自己寫的。
- 看新版有沒有 `a08f7b803e`（H.264 多條執行緒會卡死的修正，9.1 沒有；我們碰不碰得到還沒試），和 `ffmpeg_still_draws_into_a_field_given_out_alone` 有沒有開始失敗（第 14 條的 bug 修好了）。

做 `<audio>` 的人要知道的：聲音包含開頭多出來的 sample，要自己丟（第 11 條）；`canPlayType` 只能對試過的格式說「可以」；MP4 的 Opus 的 `dOps` 要先轉成 `OpusHead`。

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 從原始碼到一個平台的壓縮檔，一個指令 | 在 `grempreg` 跑 `python machopo/build.py`（Windows 上約 1 分半） |
| 編出來的只有四個解碼器，LGPL 2.1，有組合語言 | `build.py` 的 `check_configuration`，不符就停下來 |
| 壓縮檔裡的函式庫和綁定連得進 Rust，四種格式和 `ffmpeg` 9.0.1 的輸出相同（影像逐位元組，1 條和 4 條執行緒；聲音差不到 16 bit 的一階） | `build.py` 最後跑的 `smoke.rs` |

| `cargo build` 自己下載、驗證、連結 FFmpeg；雜湊不符、沒有這個平台時停下來 | `cargo test -p media_ffmpeg --test it release::` |
| 四種格式和 HE-AAC 兩版的輸出和 `ffmpeg` 相同（影像逐位元組，1 條和 4 條執行緒；聲音差在 16 bit 的 2 階以內） | `cargo test -p media_ffmpeg --test it decode::` |
| 上限、不支援的格式、`flush`、關掉解碼器之後的畫面 | `cargo test -p media_ffmpeg --test it use_of_it::` |
| 交出去的畫面不會再變，除了已知的那一種（第 14 條） | `cargo test -p media_ffmpeg --test it h264_fields::` |
| 改壞的封包 | `cargo test -p media_ffmpeg --test it bad_data::` |
| 怪的 `AVFrame`、授權是 LGPL 2.1、版本號和綁定一致 | `cargo test -p media_ffmpeg --lib` |
| 在 renderer 的 sandbox 裡真的解一段 | `cargo test -p shell --test it renderer_sandbox` 的 `a_video_is_decoded_in_the_sandbox`（三個平台都過了） |
| 四個 fuzzer 跑得起來、抓得到放進去的 bug；每天的 CI 跑 | `python3 scripts/test.py media_ffmpeg fuzz`；`nightly.yml` 的 `media-fuzz` |
| 更新雜湊只要一個指令；FFmpeg 出了新的修正版時會知道 | `python3 scripts/ci_ffmpeg_test.py`；`python3 scripts/ci.py ffmpeg --check`（`nightly.yml` 的 `ffmpeg-release`） |

## 做過的檢查

### 1a（2026-12-22，Windows 11、i9-13900K、`clang-cl` 19.1.5、NASM 3.02）

- 從頭編一次、打包、解碼檢查都過；壓縮檔 2.7 MB。
- 弄壞 12 處，每一處都停下來：多一個解碼器、少一個解碼器、授權變成 GPL、沒有 `nasm`、找錯用的那一份帶著組合語言、改掉影像封包的一個位元組、改掉聲音的一個 sample、少算一張、把行尾的 padding 算進去、編譯器換了版本、在 Windows 上用 `--fuzz`、原始碼是 CRLF。
- 找到、改掉的：
  - `bindgen` 不產生帶參數或轉型的巨集（`AVERROR_EOF`、`AVERROR(EAGAIN)`、`AV_NOPTS_VALUE`、版本號），改成在 `bindings.h` 裡寫成常數，由每個平台的 C 編譯器算。
  - 這台有兩份 Visual Studio，比較新的那份沒有 `clang-cl`：先找兩樣都有的。
  - FFmpeg 沒有規定換行，Windows 的 runner 會把 `configure` 轉成 CRLF：workflow 在 checkout 之前關掉轉換，`build.py` 也會檢查。
- 沒有試過的：macOS、Linux、找錯用的那一份和 workflow 本身，見 1b。

### 1b（2026-12-22，GitHub Actions）

- 第一次手動跑（https://github.com/machopo/grempreg/actions/runs/51041580841）：

  | 平台 | 編譯器 | 壓縮檔 | 解碼檢查 |
  | --- | --- | --- | --- |
  | Windows x86-64 | `clang-cl` 19.1.5、NASM 3.02 | 2.7 MB | 過 |
  | Linux x86-64 | clang 15.0.7、NASM 2.15.05 | 2.2 MB | 過 |
  | Linux x86-64，找錯用 | clang 15.0.7，沒有組合語言 | 13.9 MB | 過 |
  | macOS arm64 | | | 沒有跑：GitHub 的機器不夠，15 分鐘沒排到就取消了（第三次才過，見下面） |

- 第二次（https://github.com/machopo/grempreg/actions/runs/51044769598）：前三份一樣通過；macOS 還是沒排到，取消了。
- 同一次重跑 macOS（Xcode 16.4，Apple clang 17.0.0）：`configure`、組合語言的檢查和 `make` 都過，停在打包。`configure` 只要 SDK 有 `CoreFoundation`、`CoreMedia`、`CoreVideo` 就叫 `libavutil` 連結它們，`build.py` 不認得 framework，照設計停下來。只有硬體解碼的檔案用得到，那些沒有編進去，所以改成略過這三個；解碼檢查連結時不帶它們，真的有東西用到就會失敗。Windows 上重新打包、檢查過。
- 第三次，帶著這個修正（https://github.com/machopo/grempreg/actions/runs/51052394454，`3ac2f082e0`）：四份都過，收集四份、算雜湊的那一步也過。macOS 的壓縮檔 1.9 MB，解碼檢查和其他平台一樣（影像相同，聲音差 0.5 階以內），要連結的只有 `pthread` 和 `m`。

- 第一次推送帶著 FFmpeg 的整個歷史（約 12.8 萬個 commit），GitHub 沒有登記 workflow，再推一個 commit 才出現。
- 第二次的 Windows 那一份下載下來，用試編時的程式（1080p、240 張；20 秒的聲音）連同它的綁定連起來：H.264、VP9 的 MD5 和 AAC、Opus 的每個 sample 都和試編時相同；輪流量的速度也一樣（H.264 單執行緒約 346 fps，VP9 約 295 fps）。
- 第一個 release：https://github.com/machopo/grempreg/releases/tag/machopo-v9.1-1（`3ac2f082e0`）。用 `curl` 從公開的網址下載四份，雜湊和 CI 算的相同，內容齊全（函式庫、綁定、授權、編譯的紀錄）；Windows 那一份在這台上再解一次，過。

  | 檔案 | SHA-256 |
  | --- | --- |
  | `grempreg-x86_64-pc-windows-msvc.tar.gz` | `b6fb9d51cb6d29cbb3fd898ca323f976f4aa954985a89d26aa44e222935dba39` |
  | `grempreg-aarch64-apple-darwin.tar.gz` | `0b716692f1b1b351329cce4ee0d27638fef19d0340bdc382f287bb923ef05e1c` |
  | `grempreg-x86_64-unknown-linux-gnu.tar.gz` | `ff2ab2637c7abc676eab574aeb84f6213488cdd4b8f92f2e772537d42281281f` |
  | `grempreg-x86_64-unknown-linux-gnu-fuzz.tar.gz` | `49893288efef4fa25fa871788a6727819fe04d36b0ace60b6f2b80645fb6bc6f` |

- 找到、還沒改的：Linux 的兩份在 `link.txt` 列了 `atomic`，但是沒有東西用到它（函式庫裡沒有 `__atomic_` 的符號，`configure` 找得到就列）。沒有裝 `libatomic` 的 Linux 會連結失敗。下一個 release 在 `build.py` 裡和沒用到的 framework 一樣略過；在那之前 `build.rs` 不要連結它。

### 2（2026-12-22，macOS arm64、Apple clang 編的 release `machopo-v9.1-1`）

- 測試：`cargo test --workspace` 9026 個通過，失敗的 2 個是下一條的 bug；照第 14 條改了那兩個測試之後，`media_ffmpeg` 自己 48 個全部通過（只改了測試，沒有再跑整個 workspace）。`cargo fmt --check`、clippy 和 `sanity.py` 的八項都過。
- **找到 FFmpeg 的一個 bug**，當成已知的問題（第 14 條，`details.md` 的「交出去的畫面又被寫」）：H.264 的 field 分開送時，交出去的畫面又被寫。`ffmpeg_still_draws_into_a_field_given_out_alone` 確認它還在；`a_picture_given_out_stays_as_it_was` 只放過這一種（單數行或雙數行其中一種變了），臨時改成三萬組、換一個 seed 跑過一次，也沒有別種。
- 找到、改掉的：
  - 畫面超過 `max_pixels` 時，VP9 說「不支援」，H.264 只說「資料壞了」（`h264_decode_frame` 把裡面的錯誤都換成同一個）。`VideoDecoder` 自己比對串流說的大小，第 10 條要的「不支援」才成立。
  - 綁定沒有 `AV_CODEC_FLAG_UNALIGNED`；沒有設它時，從左邊裁掉的寬度會被取整，畫面偏掉。
- Linux：CI 在 `47022d2d` 上跑 `cargo test --workspace`，9031 個全部通過，包含 `a_video_is_decoded_in_the_sandbox`。
- Windows 11（i9-13900K，debug，`eda1f8a7`）：`cargo test -p media_ffmpeg` 57 個、`cargo test -p shell --test it renderer_sandbox` 14 個，全部通過；沒有跑整個 workspace。`machopo.exe` 靜態地匯入 `bcrypt.dll`（看過它的匯入表），`a_video_is_decoded_in_the_sandbox` 過了：renderer 的 sandbox 載入得了它。
- 裁切的樣本另外驗證：同一段不裁切、解出來之後用手裁，雜湊相同。
- HE-AAC 的兩版用 `afconvert` 做得出來，`ffmpeg` 和 `media_ffmpeg` 都當成 48 kHz、兩聲道。
- mutation test（`mutants.toml`，用 release 的 FFmpeg）：60 條，59 條抓到、1 條卡住（開不成的解碼器照樣當成解碼器：等不到「沒有了」，60 秒後結束，算抓到）。第一輪 61 條有 9 條沒抓到：5 條補了測試（執行緒數的上下限、封包送完才發現超過上限、剛好在上限的壞封包、壞掉的 frame、FFmpeg 不能印東西）；3 條把程式改簡單就沒有了（多看一次 full range 的格式、每一包之後要記得放掉封包、只關一次 log）；1 條是等價的（`finish` 送空的封包和送 null 對 FFmpeg 一樣），改成「`finish` 什麼都不做」，抓到。

### 3a（2026-12-22，macOS arm64；帶檢查的 FFmpeg 是同一個 tag、Homebrew clang 23.1.2 在本機編的）

- 四個 fuzzer 跑得起來，每秒約 370（H.264）、300（VP9）、1,100（AAC）、2,500（Opus）次。
- **確認抓得到**：在 FFmpeg 的副本裡每個解碼器拿掉一個檢查，四個都抓到。AAC 6 秒、VP9 10 秒、Opus 1 秒；H.264 三個 seed 裡兩個在 12 秒內抓到，一個 75 秒沒有。抓到的輸入在沒有動過的 FFmpeg 上都不會當掉。
  - 一開始 H.264 和 Opus 沒抓到。拿掉的檢查裡，有兩個拿掉之後不會越過一塊記憶體（只在同一個 struct 或封包後面的 64 個零裡面），換了別的；H.264 換了之後還是沒有，因為樣本每張只有一個 slice。
  - 所以加了樣本 `h264_interlaced`（交錯、兩個 slice、CAVLC），走到的地方也從 6,804 變成 7,836。
- **跑了 8 分鐘，沒有找到問題**：H.264 196,800 次、VP9 123,511 次、AAC 505,902 次、Opus 324,987 次。留下的 7,338 個輸入用平常連結的那一份（有組合語言）全部跑過，也沒有。
- mutation test（`mutants.toml` 裡 `fuzz` 開頭的，和 `Release::build` 的三條）：16 條全部抓到。
- CI（Linux x86-64，release 的帶檢查的那一份；https://github.com/machopo/machopo/actions/runs/51070725660 ，`0fad6b15`）：連結得起來，clang 15 編的 C 和 Rust 的 nightly 的 AddressSanitizer 接得上。跑了 30 分鐘，沒有找到問題：H.264 206,232 次、VP9 308,011 次、AAC 452,700 次、Opus 580,941 次；留下的 6,897 個輸入在平常連結的那一份上也過。整個 job 33 分半，編譯只要 23 秒。
- 每天的從 30 分鐘改成 20 分鐘（使用者要求）：語料每天接著用。

### 3b（2026-12-22，macOS arm64）

- `ci.py ffmpeg --check` 對真的 FFmpeg 的 tag：9.1 是這個系列最新的，半秒。
- `ci.py ffmpeg machopo-v9.1-1`（現在釘住的那一個）：重新下載四份、算雜湊，寫出來的 `grempreg.txt` 和原本逐位元組相同，18 秒。真的換到另一個 release 還沒有做過，要等 fork 有下一個。
- mutation test（`mutants.toml` 裡 `newer`、`tried`、`link` 開頭的）：20 條全部抓到。
- 整個第 3 步做完之後：`cargo test --workspace` 9037 個全部通過，`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check` 和 `sanity.py` 八項都過。
