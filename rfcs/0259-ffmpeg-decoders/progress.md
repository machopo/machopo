# RFC 0259 的進度：FFmpeg 的解碼器

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-22

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a fork 的內容在本機寫好，Windows 上跑過 | ✅ | 2026-12-22 |
| 1b 推到 `machopo/grempreg`，CI 編四份，第一個 release | ✅（`machopo-v9.1-1`） | 2026-12-22 |
| 2 crate | 還沒開始，在 macOS 上做（下面的「接著做」） | |
| 3 fuzz 和升級 | 還沒開始 | |

## 接著做：第 2 步，在 macOS 上

2026-12-22 在 Windows 上寫的。`build.py` 在 CI 的 macOS 上跑過；下面其他的 macOS 指令都還沒有試過。

**準備**：machopo 換到 `0259` branch。FFmpeg 用 release `machopo-v9.1-1` 的，不用自己編。

要改綁定的函式或編譯的設定時才需要 fork：`git clone -b machopo git@github.com:machopo/grempreg.git ../third_party/grempreg`（約 455 MB；只要編的話加 `--depth 1`）、Xcode 的 command line tools、Python 3.10 以上、`cargo install bindgen-cli --version 0.73.2 --locked`，再跑 `python3 machopo/build.py`。用環境變數指到 `machopo/out/grempreg-aarch64-apple-darwin/` 試，確定了再推新的 tag（`machopo-v9.1-2`）。

**寫 `crates/media_ffmpeg`**：`README.md` 的「machopo 的 crate」、「測試」和第 8 到 13 條。雜湊用下面 1b 的表。

- 怎麼呼叫 FFmpeg，看 `grempreg` 的 `machopo/smoke.rs`（建立、送封包、收畫面、釋放）；綁定的 `GREMPREG_` 開頭的常數是錯誤碼和版本號。
- 整張的 pixel 上限交給 FFmpeg 的 `max_pixels`，它在配置之前檢查；每一邊的上限它不管，要自己看。
- 聲音的 sample rate、聲道數、一段有幾個 sample，每一段都重新讀（HE-AAC 是一般 AAC 的兩倍）。
- HE-AAC 的測試檔：`afconvert -f mp4f -d aach`（第 1 版）和 `-d aacp`（第 2 版）。拆成一包一包的做法看 `grempreg` 的 `machopo/make_samples.py`。

**之後**

- 回 Windows：在 renderer 的 sandbox 裡真的解一張（`bcrypt.dll` 載入得了嗎），跑 crate 的測試。Linux 由 CI 跑。
- 做 `<audio>` 的人要知道的：聲音包含開頭多出來的 sample，要自己丟（第 11 條）；`canPlayType` 只能對試過的格式說「可以」。

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 從原始碼到一個平台的壓縮檔，一個指令 | 在 `grempreg` 跑 `python machopo/build.py`（Windows 上約 1 分半） |
| 編出來的只有四個解碼器，LGPL 2.1，有組合語言 | `build.py` 的 `check_configuration`，不符就停下來 |
| 壓縮檔裡的函式庫和綁定連得進 Rust，四種格式和 `ffmpeg` 9.0.1 的輸出相同（影像逐位元組，1 條和 4 條執行緒；聲音差不到 16 bit 的一階） | `build.py` 最後跑的 `smoke.rs` |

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
