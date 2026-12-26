# RFC 0274：H.264 和 AAC 用系統的解碼器

- 開始日期：2026-12-26
- 狀態：👍 已接受：2026-12-26
- 細節：`details.md`

## 摘要

machopo 不再自己帶解 H.264 像素的程式和 FFmpeg 的 AAC，改用作業系統和顯示卡的。macOS 用 VideoToolbox 和 AudioToolbox；AAC 在 Windows 用 Media Foundation，在 Linux 用 Symphonia（系統沒有固定的可以用）。先做 macOS；Windows 和 Linux 的 H.264 各自試過原型再定（「待決定」第 4 條）。自己編的和下載的是同一種。VP9、Opus 和其他格式不變。

## 動機

- **H.264 和 AAC 有專利**，發佈編好的解碼器的人要自己面對。`grempreg` 的 release 現在就公開放著編好的這兩種，RFC 0271 的下載檔原本也會帶。
- RFC 0271 決定下載檔先不帶，代價是大部分的 MP4 和 HLS 播不了。**X 的影片，看過的三則都只有 H.264 加 AAC-LC**（`details.md` 的「X 的影片」），所以播不了；而且自己編的和下載的會變成兩種，要一直顧兩份。
- Firefox 就是這樣做的：自己帶的 FFmpeg 沒有這兩種，macOS 和 Windows 用系統的。

目標：

1. `grempreg` 的 release 和 machopo 的執行檔裡，沒有 FFmpeg 的 AAC，也沒有算 H.264 像素的程式。
2. macOS 上，現在播得了的 H.264 和 AAC 還是播得了；Windows 上有顯示卡可以解的也是。
3. Linux 上，AAC-LC 的單聲道和雙聲道播得了；H.264 在哪些電腦上播得了，等第 3 段之前定（「待決定」第 4 條）。
4. 這台電腦播不了的，`canPlayType()` 和 `MediaSource.isTypeSupported()` 要說播不了，網站才會改給別的格式。

**不在範圍內**：

- HEVC、AV1、VP8、10 bit。
- VP9、Opus 和其他格式：照舊自己帶。有人對 VP9 和 Opus 主張專利，但是收費的對象是裝置（`details.md` 的「其他格式也有這個問題嗎」）。
- 付授權費。
- 說明「這樣做就沒有法律問題」：這份不是法律意見（「缺點」）。

要解決的 `docs/limitations.md` 裡的限制：無。會新增幾條（「缺點」）。

## 設計概要

網頁的作者不用做什麼。使用者看到的差別：

| | 現在 | 之後 |
| --- | --- | --- |
| macOS | H.264 和 AAC 都播得了 | 一樣 |
| Windows | 一樣 | 有顯示卡可以解 H.264 的一樣；沒有的還沒決定（「待決定」）。N 版要先裝 Microsoft 的 Media Feature Pack 才有 AAC |
| Linux | 一樣 | H.264 還沒定：傾向用系統裝的 FFmpeg，沒裝的播不了（「待決定」第 4 條），YouTube 這類有 VP9 的照常；AAC-LC 只有單聲道和雙聲道；HE-AAC 和 5.1 看第 8 條 |

RFC 0271 的下載檔可以直接用這一種，不用另外做一個開關。

## 詳細設計

### H.264

**macOS**：已經是 VideoToolbox（RFC 0267），系統自己解析。要改的只有寬 128、高 360 以下的，現在留給 CPU，之後也交給它；RFC 0267 試過 64 × 64 到 1366 × 768，像素都和軟體的一樣。

**Windows 和 Linux**：現在是 FFmpeg 解析、顯示卡解像素（RFC 0265、RFC 0270）。有兩種做法，各自在那一段之前定（「待決定」第 4 條）：FFmpeg 只留解析，或連解析都交給系統（Windows 的 Media Foundation、Linux 使用者裝的 `libavcodec`）。前一種要改的最少，但是專利的疑慮還在，也沒有找到別的瀏覽器為了避開專利而這樣做（`details.md` 的「只留解析有沒有專利的問題」）。

**沒有軟體可以退的時候**，要處理的有三種：

- **小影片**：X 從 320 × 320 或 270p 開始播，比現在的下限小。要把下限降低，每個驅動都要試。
- **硬體不收、中途出錯**：現在換成軟體接著播。之後先重建一個硬體的，再不行就是 `MediaError`。
- **網頁要先知道**：GPU process 開始時說它會哪些格式，經過 Browser 給每個 renderer，`canPlayType()` 照它回答（Chromium 的 `UpdateDefaultDecoderSupportedVideoProfiles`）。現在的表是寫死的。

### AAC

| | 用什麼 | 播得了 |
| --- | --- | --- |
| macOS | AudioToolbox 的 `AudioConverter` | LC、HE-AAC（兩版）、5.1 |
| Windows | Media Foundation 的 AAC 解碼器 | LC、HE-AAC（兩版）、5.1（Microsoft 的文件，還沒試） |
| Linux | Symphonia 的 `aac` | LC 的單聲道和雙聲道；HE-AAC 看檔案怎麼寫，只有下半部的聲音或不收；5.1 不行 |

三個都放在 `media` 的 `AudioDecoder` 後面，和現在的 `FfmpegAudioDecoder` 同一個位置。系統的要寫 `unsafe`，所以放在 `viz_platform` 或一個新的 crate（「待決定」）。

**Windows 的 AAC 用 Media Foundation**：RFC 0265 第 2 條不選它，是為了 H.264，理由大多和顯示卡有關，AAC 只在 CPU 上解，碰不到。H.264 要不要也改用它，是「待決定」第 4 條。逐條的對照在 `details.md` 的「Media Foundation：不解 H.264，為什麼解 AAC」。

**Symphonia 夠好**：和 FFmpeg 解同樣的 LC 檔案，差別比聲音小 130 dB 以上，聽不出來；速度也差不多，約是播放的 1,600 倍（`details.md` 的「Symphonia 和 FFmpeg 的 AAC」）。

**AudioToolbox 在我們的 sandbox 裡**：直接用會失敗，renderer 和 GPU process 都是。兩個辦法都試過，都行（`details.md` 的「AudioToolbox 在 sandbox 裡」）：

- 進 sandbox 之前先建一個再丟掉（一個 LC 的就夠用在每一種），每個 process 啟動時多約 5 ms。
- sandbox 多放行兩樣：讀 `/System/Library/Components`，和找 `com.apple.audio.AudioComponentRegistrar`。

### 安全

- 少了 FFmpeg 的 AAC 和 H.264 算像素的部分，renderer 裡少一份解析網頁資料的 C。
- 換成的 AudioToolbox 和 Media Foundation 也是不安全的語言，但是安全更新跟著系統來。Symphonia 是 Rust，它的 AAC 解碼器和核心都 `forbid(unsafe_code)`。
- 解析 H.264 的 C 留不留在 GPU process 裡，看「待決定」第 4 條。

### 測試

- AAC：和現在 `ffmpeg` 解出來的比，差別要在一個範圍內。每個平台各有自己的數字，因為系統的解碼器不會逐位元相同。
- H.264 在有顯示卡的機器上手動跑，和 RFC 0265、0267、0270 一樣。
- **CI 沒有顯示卡，現在的 H.264 測試靠軟體解碼**，拿掉之後怎麼辦還沒定（「待決定」）。
- 執行檔裡真的沒有：查符號，和 `grempreg` 的 `build.py` 檢查編了哪些元件一樣。

### 分階段

1. **macOS**：AAC 換成 AudioToolbox，小影片也交給 VideoToolbox，`canPlayType()` 照 GPU process 說的回答；macOS 的 `grempreg` 拿掉 H.264 和 AAC。
2. **Windows**：AAC 換成 Media Foundation，H.264 照「待決定」第 4 條的結果。
3. **Linux**：AAC 換成 Symphonia，H.264 照「待決定」第 4 條的結果。
4. **收尾**：`grempreg` 舊的 release 怎麼處理；RFC 0271 接著做。

一個平台做好才拿掉那個平台的，所以中途每個平台都播得了。

## 缺點

- **三個平台播得了的不再一樣**。`docs/architecture.md` 的「影音在各平台用什麼」原本就是為了這個，才不用系統的解碼器。
- **Linux 上有人會播不了**：現在 H.264 至少有 CPU 可以解，之後看「待決定」第 4 條的結果：沒裝系統的 FFmpeg 的，或驅動不會 H.264 的。
- **驅動出錯時沒有退路**，除非換一種格式。
- **AAC 的行為要維護三套**，每一套留幾個 frame、開頭要丟多少都不一樣。
- **專利的風險變小，不是沒有**：
  - 沒有找到「程式呼叫系統的解碼器就有授權」的明文，只有 Firefox 這樣做的先例。
  - Linux 的 AAC 還是我們自己帶的軟體解碼器。AAC-LC 的專利沒有定論；Fedora 也只帶 LC（`../0271-nightly-builds/details.md` 的「H.264 和 AAC」）。
  - H.264 的解析如果留著，疑慮就還在：Fedora 認為把顯示卡和軟體湊成一套能用的人就要負責（`details.md` 的「只留解析有沒有專利的問題」）。

## 理由和其他做法

- **下載檔不帶、自己編的帶**（RFC 0271 原本的做法）：最省事，但是下載的播不了 X 和大部分的 MP4，`grempreg` 還是公開放著。
- **Windows 的 H.264 也用 Media Foundation**：還沒決定（「待決定」第 4 條）。RFC 0265 做過原型，能用，但是沒有選（第 2 條）：它最後用的是同一張顯示卡，在那台電腦上配 D3D12 時讓影片引擎當掉過，Chromium 在 2023 年整個換掉它。那時沒有考慮專利。
- **用 Rust 解析 H.264**：最安全，也不用留 FFmpeg 的 H.264。Chromium 的約 3,900 行；`cros-codecs` 有現成的，但是 2025-03 之後幾乎沒有改動。之後想收緊時可以只換這一塊。
- **Linux 用 OpenH264**：Cisco 編好的那一份有明文的授權，但是只保證 Baseline，而 X 用的是 Main 和 High；要在執行時從 Cisco 下載。
- **Linux 借用使用者裝的 FFmpeg**（Firefox 的做法）：還沒決定（「待決定」第 4 條）。H.264、HE-AAC 和 5.1 都有。但是每一版的結構都不一樣，Firefox 從 53 版起每一版各編一份，Ladybird 顧四版；sandbox 要多放行；沒裝的還是播不了。
- **三個平台的 AAC 都用 Symphonia**：只有一套，又是 Rust。不選：macOS 和 Windows 會少掉 HE-AAC 和 5.1，而那兩個平台有系統的可以用。
- **不做**：RFC 0271 的下載檔播不了大部分的影片。

RFC 0258 當時不選「只用系統的硬體解碼，不要軟體」，理由是三個平台都要先寫好才看得到第一部影片、沒有硬體的機器播不了、CI 測不到。第一個現在不成立了，後兩個還在，寫在「缺點」和「待決定」。

## 先例

- **Ladybird**：2026-09 到 10 月剛做完同一件事，理由也一樣。和這份不同的是 Linux：H.264 和 AAC 都用系統裝的 `libavcodec`，自己什麼都不帶。
- **Firefox**：照做，除了 Linux 的 AAC（它用使用者裝的 FFmpeg）和 Windows 的 H.264（它用 Media Foundation）。
- **Chrome**：自己帶 FFmpeg 的兩種。AAC 只有 xHE-AAC 用系統的（AudioToolbox、Media Foundation），放在 GPU process 裡。
- **Chromium**（預設）：兩種都不帶，連硬體的 H.264 也不用。

細節在 `details.md` 的「其他瀏覽器怎麼做」。

## 已決定的事項

2026-12-26 確認：

1. **macOS 和 Windows 用系統的解碼器，Linux 的 AAC 用 Symphonia**；自己編的和下載的都一樣，不留軟體的那一種。
2. **先做這份，RFC 0271 停在第 1 段等它**。
3. **先做 macOS；Windows 和 Linux 的 H.264 等試過原型再定**，各自在那一段開始之前（「待決定」第 4 條）。
   - 為什麼：macOS 要用的都試過了。Windows 的 Media Foundation 配 D3D12 讓影片引擎當掉過，Linux 系統的 FFmpeg 每個發行版不同，值不值得要真的試過才知道。
   - 代價：Windows 和 Linux 的 `grempreg` 到做完那一段為止都還有完整的 H.264 和 AAC；RFC 0271 要等到三段都做完。
   - 同一天早先選的是「Linux 上顯示卡解不了 H.264 時先說播不了，Vulkan 解碼之後另外開一份 RFC」。改掉的理由：那是照 FFmpeg 只留解析想的，後來查到只留解析也有專利的疑慮；而且那樣的話，同一台 Fedora 上 Firefox 播得了、machopo 播不了。

## 待決定

第 1 段之前：

1. **AAC 在哪個 process 解**。2026-12-26 的看法：留在 renderer，和現在一樣，不用多一種 IPC，sandbox 也比 GPU process 緊。Chromium 放在 GPU process。macOS 還要選「先建一個」或「多放行兩樣」。
2. **呼叫系統的 `unsafe` 放在哪個 crate**：`viz_platform` 或新的一個。
3. **CI 怎麼測 H.264**。可以另外編一份帶軟體解碼的 FFmpeg 只給測試用，但是那一份也會公開；或 CI 自己從原始碼編；或只在有顯示卡的機器上測。

第 2 段之前：

4. **Windows 和 Linux 的 H.264 由誰解**（Linux 的在第 3 段之前定）。2026-12-26 的看法：連解析都交給系統，自己什麼都不帶，各自先用原型確認；不行的那個平台才退回「FFmpeg 只留解析」（`details.md` 的「只留解析有沒有專利的問題」）。
   - Windows，照順序試：
     1. Media Foundation，顯示卡解像素。照 Ladybird 的限制，同時解的不到 2 張。RFC 0265 的電腦上第一次當掉就是這一種，原因沒有查到；原型可能再弄壞影片引擎、要重新開機，跑之前先問那台電腦的主人。
     2. Media Foundation，只用 CPU。不碰顯示卡，沒有顯示卡的電腦和 CI 也能用，但是比較耗電。
     3. FFmpeg 只留解析，顯示卡照現在的解。
   - Linux：使用者裝的 `libavcodec`，先只用 CPU 解：一份程式就夠每一版用，用顯示卡解的要每一版各一份（`details.md` 的「Linux 系統的 FFmpeg 不是同一個」）。NVIDIA 和虛擬機也播得了；Fedora 預設的經過 OpenH264，X 用的 Main 和 High 解不解得對要在原型裡試。代價是沒裝的人播不了，AMD 和 Intel 的 H.264 從顯示卡退回 CPU，比較耗電，每出一個大版本都要檢查過。備案的「FFmpeg 只留解析」時，NVIDIA 要等 Vulkan 解碼。
5. **Windows 沒有硬體可以用時**：第 4 條選了 Media Foundation 的話，它自己有軟體解碼，要不要用再定；選了只留解析的話就說播不了。
6. **小影片的下限降到多少**：每個平台、每種驅動要試。RFC 0265 在 16 × 16 的影片之後遇過顯示卡當掉，原因不明。
7. **Media Foundation 的 AAC 在 renderer 的 sandbox 裡能不能用**：要在 Windows 上試。

第 3 段之前：

8. **Linux 的 HE-AAC 和 5.1**。2026-12-26 的看法：第 4 條選了系統的 `libavcodec` 就交給它，沒裝的說播不了；AAC-LC 一律用 Symphonia，不用另外裝。

第 4 段之前：

9. **`grempreg` 舊的 release 要不要刪**：刪了，以前的 commit 就編不過。

## 之後的可能

- 用系統的解碼器播 HEVC 和 AV1。
- Linux 的 Vulkan 解碼（RFC 0270 的「之後的可能」），另外開一份 RFC：NVIDIA 的 VP9 能用顯示卡解；第 4 條選了只留解析時，NVIDIA 的 H.264 也要靠它。
