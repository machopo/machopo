# RFC 0274：H.264 和 AAC 用系統的解碼器

- 開始日期：2026-12-26
- 狀態：✅ 已完成：2026-12-27
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

machopo 不再自己帶 H.264 和 AAC 的解碼器，改用作業系統和顯示卡的：

| | H.264 | AAC |
| --- | --- | --- |
| macOS | VideoToolbox（硬體的，不行時是它的軟體解碼器） | AudioToolbox |
| Windows | Media Foundation（顯示卡經過 D3D11，不行時是它的軟體解碼器） | Media Foundation |
| Linux | 使用者裝的 `libavcodec`（顯示卡經過 VA-API，不行時用 CPU） | 使用者裝的 `libavcodec` |

我們的 FFmpeg（`grempreg`）只剩 VP9 和 Opus。自己編的和下載的 machopo 是同一種。VP9、Opus 和其他格式不變。

## 動機

- **H.264 和 AAC 有專利**，發佈編好的解碼器的人要自己面對。`grempreg` 的 release 公開放著編好的這兩種，RFC 0271 的下載檔原本也會帶。
- RFC 0271 決定下載檔先不帶，代價是大部分的 MP4 和 HLS 播不了。**X 的影片，看過的三則都只有 H.264 加 AAC-LC**（`details.md` 的「X 的影片」），所以播不了；而且自己編的和下載的會變成兩種，要一直顧兩份。
- Firefox 就是這樣做的：自己帶的 FFmpeg 沒有這兩種，macOS 和 Windows 用系統的。

目標：

1. `grempreg` 的 release（從 `machopo-v9.1-5` 起）和 machopo 的執行檔裡，沒有 FFmpeg 的 AAC，也沒有算 H.264 像素的程式。
2. macOS 上，以前播得了的 H.264 和 AAC 還是播得了；Windows 上有顯示卡可以解的也是。
3. Linux 上，兩種在裝了 FFmpeg 的 `libavcodec` 的電腦上播得了（「已決定的事項」第 13、15 條）。
4. 這台電腦播不了的，`canPlayType()` 和 `MediaSource.isTypeSupported()` 要說播不了，網站才會改給別的格式。

**不在範圍內**：

- HEVC、AV1、VP8、10 bit。
- VP9、Opus 和其他格式：照舊自己帶。有人對 VP9 和 Opus 主張專利，但是收費的對象是裝置（`details.md` 的「其他格式也有這個問題嗎」）。
- 付授權費。
- 說明「這樣做就沒有法律問題」：這份不是法律意見（「缺點」）。

沒有解決 `docs/limitations.md` 裡原本的限制，新增了幾條（「缺點」）。

## 設計概要

網頁的作者不用做什麼。以前三個平台的 H.264 和 AAC 都播得了，使用者看到的差別：

| | 差在哪裡 |
| --- | --- |
| macOS | 沒有 GPU process 時播不了 H.264；影片晚約 55 ms 開始 |
| Windows | 沒有顯示卡可以解 H.264 時用系統的軟體解碼器，比以前多用一些 CPU。N 版要先裝 Microsoft 的 Media Feature Pack，不然兩種都沒有。7.1 的 AAC、寬不到 48 的 H.264 播不了 |
| Linux | 沒裝 `libavcodec` 的兩種都播不了，YouTube 這類有 VP9 和 Opus 的照常；要用顯示卡解 H.264，它要是完整的（Fedora 預設的不是） |

全部的在 `docs/limitations.md` 的「影音」。RFC 0271 的下載檔可以直接用這一種，不用另外做一個開關。

## 詳細設計

### H.264

解析和像素都交給系統，machopo 自己只讀參數（`media_base` 的 `H264Stream`，三個平台共用）。每個平台都是先試顯示卡，不行時從上一個 key frame 接著換成系統用 CPU 解的那一種（Chromium 的 `DecoderSelector`）：

| | 顯示卡，在 GPU process | 用 CPU | 用 CPU 的在哪裡 |
| --- | --- | --- | --- |
| macOS | VideoToolbox，64 × 64 起 | VideoToolbox 的軟體解碼器 | GPU process |
| Windows | Media Foundation 配 D3D11，128 × 360 起 | Media Foundation 的軟體解碼器 | renderer |
| Linux | 系統的 `libavcodec` 解析，VA-API 解像素，128 × 360 起 | 系統的 `libavcodec` | renderer |

**三個平台都一樣的**：

- 一份檔案有好幾組參數時，照每張畫面自己說的那一組（Chromium 的 `H264Parser`）；換了一組就先收完、放掉、再換一個解碼器。參數讀不懂的說不行。
- 交錯的影片顯示卡不收，換成用 CPU 的。

**macOS**：

- 建解碼器的訊息說由誰解：`DecodedBy::Hardware` 或 `Software`（WebCodecs 的 `HardwareAcceleration`），由 player 依序試。不選「GPU process 自己換、renderer 不用知道」：GPU process 要另外留著從上一個 key frame 起的封包，player 本來就留著。
- 軟體的不經過驅動，所以和硬體的分開算：各有 32 個名額、各自判斷卡住；顯示卡出過錯、`--disable-accelerated-video-decode` 時照樣用，也不對 Browser 說在解影片。
- 軟體的不限大小。裁切後不滿 16 的，它自己裁會失敗，所以先把參數裡的裁切拿掉，畫的時候由 Viz 裁（`details.md` 的「VideoToolbox 的軟體解碼器」）。
- 比上一張還早的畫面，硬體的說不行、換下一個；軟體的丟掉那一張，因為後面沒有別的了。
- 沒有別的解碼器可以退，所以 GPU process 沒了時等新的來接著播（「已決定的事項」第 9 條）。

**Windows**：D3D11 的 device 在 Viz 的 D3D12 device 旁邊，進 sandbox 之前就建。每張在顯示卡上複製到兩邊都打得開的 texture，Viz 畫那一份。同時最多 8 個，再多的由 renderer 用 CPU 解。前一張解完、複製完才給下一包，換大小和拖曳之前先收完：原型少了最後這一步時，影片引擎當掉過（「已決定的事項」第 11、12 條）。

**Linux**：`libavcodec` 是使用者裝的，所以執行時才找（60 到 63 版），renderer 和 GPU process 都在進 sandbox 之前載入。版本之間欄位的位置不同的只有幾個，一份程式加一張表就夠。Fedora 預設的那一份裡是 OpenH264，不會叫顯示卡，只能從 IDR 開始解，換大小和拖曳時都要換一個解碼器（`details.md` 的「系統的 `libavcodec`：每個版本」）。VP9 的 VA-API 照舊由我們的 FFmpeg 解析。

**網頁要先知道播不播得了**：每個 renderer 自己判斷有沒有 H.264 和 AAC 的解碼器，`canPlayType()`、`MediaSource.isTypeSupported()` 和 `<source type>` 都照它回答（「已決定的事項」第 7 條）。原本的表是寫死的，一律說播得了。

### AAC

| | 用什麼 | 播得了 |
| --- | --- | --- |
| macOS | 系統的 `AudioCodecs.component`（AudioToolbox 的解碼器） | LC、HE-AAC（兩版）、5.1 |
| Windows | Media Foundation 的 AAC 解碼器 | LC、HE-AAC（兩版）、5.1（試過；7.1 不收） |
| Linux | 系統的 `libavcodec` 的 `aac` | LC、HE-AAC（兩版）、5.1；沒裝的都不行 |

三個都放在 `media` 的 `AudioDecoder` 後面。macOS 和 Windows 的 `unsafe` 放在新的 crate `media_platform`，Linux 的放在 `media_ffmpeg`（「已決定的事項」第 5 條）。

**Windows 的 AAC 用 Media Foundation**：它留著一包，要看到下一包才給聲音，所以播放流程（`media`）收得了晚一包的。RFC 0265 第 2 條當時不選它，是為了 H.264，逐條的對照在 `details.md` 的「Media Foundation：不解 H.264，為什麼解 AAC」。

**Linux 的 AAC 用系統的 `libavcodec`**：renderer 裡本來就載入了它（「已決定的事項」第 14、15 條）。Fedora 預設的那一份也解得出 HE-AAC 兩版和 5.1（`details.md` 的「系統的 `libavcodec`：原型」）。

**AudioToolbox 在我們的 sandbox 裡**：直接用會失敗，renderer 和 GPU process 都是。所以進 sandbox 之前只載入系統的解碼器，之後直接呼叫它，不經過 `AudioConverter`。什麼服務都不連，sandbox 的設定不變。試過的別的做法在 `details.md` 的「AudioToolbox 在 sandbox 裡」，為什麼不選在「已決定的事項」第 4 條。

### 安全

- 少了自己帶的 FFmpeg 的 AAC 和 H.264，換成系統的。
- 換成的 AudioToolbox 和 Media Foundation 也是不安全的語言，但是安全更新跟著系統來。
- Linux 的 `libavcodec` 跟著發行版更新，我們的 fork 先挑進來的修正它不一定有；它也帶進一百多個別的函式庫。

### 測試

- AAC：和 `ffmpeg` 解出來的比，差別要在一個範圍內。每個平台各有自己的數字，因為系統的解碼器不會逐位元相同。
- 用顯示卡解的 H.264 在有顯示卡的機器上手動跑，和 RFC 0265、0267、0270 一樣。
- **H.264 該解出什麼，存成無損的 VP9**（`crates/media_ffmpeg/tests/samples/` 的 `.pictures`）：拿掉 FFmpeg 的 H.264 之後，沒有哪個平台有兩個解碼器可以互相比。VP9 三個平台都由同一份 FFmpeg 解，每個 byte 都一樣，所以一份樣本就夠，多佔約 0.9 MB。不存原始的像素：多幾十倍。不只存雜湊：OpenH264 解的差一點點，比不了。
- 用 CPU 解的，每個平台用自己的系統測：Mac 上是 VideoToolbox 的軟體解碼器（「已決定的事項」第 6 條），Linux 上是裝著的 `libavcodec`，CI 的機器也裝。
- 執行檔裡真的沒有：`grempreg` 的 `build.py` 檢查編了哪些元件，`smoke.rs` 和 `media_ffmpeg` 的測試找不到這兩種解碼器才算過；發 release 時另外查一次符號。
- fuzzer 只剩 VP9 和 Opus 的：系統的解碼器不是我們編的，沒有 AddressSanitizer。改壞的封包由每個平台自己的測試跑。

### 分階段

1. **macOS**：AAC（新的 crate `media_platform`）、小影片也交給 VideoToolbox 和它的軟體解碼器、`canPlayType()` 照有沒有解碼器回答。
2. **Windows**：2a AAC，2b 用 CPU 解的 H.264，2c 用顯示卡解的。
3. **Linux**：3a AAC 和用 CPU 解的 H.264，3b 用顯示卡解的。
4. **收尾**：`grempreg` 一次拿掉三個平台的 H.264 和 AAC，發新的 release；測試不再靠它的。

一個平台做好，那個平台的 machopo 就不再用 FFmpeg 的這兩種，所以中途每個平台都播得了，沒有退路時的問題也在那一段就碰得到。FFmpeg 裡的到最後才一次拿掉（「已決定的事項」第 8 條）。

## 缺點

- **三個平台播得了的不再一樣**。`docs/architecture.md` 的「影音在各平台用什麼」原本就是為了這個，才不用系統的解碼器。
- **Linux 上有人會播不了**：沒裝系統的 FFmpeg、或它的版本不是 60 到 63 的，H.264 和 AAC 都播不了，顯示卡解得了的也是。FFmpeg 每出一個大版本都要看過、加進來。
- **驅動出錯時不一定有退路**：macOS 有 VideoToolbox 的軟體解碼器，Windows 有 Media Foundation 的（N 版沒有），Linux 有系統的 `libavcodec`；它是 Fedora 預設的那種時，交錯的影片播不了，4K 跟不上。
- **AAC 的行為要維護三套**，每一套留幾個 frame、開頭要丟多少都不一樣。
- **專利的風險變小，不是沒有**：
  - 沒有找到「程式呼叫系統的解碼器就有授權」的明文，只有 Firefox 這樣做的先例。
  - Fedora 認為把顯示卡和軟體湊成一套能用的人就要負責（`details.md` 的「只留解析有沒有專利的問題」）；我們不帶解析，但是執行時還是叫它們解。
- **CI 只測得到 Linux 的那一套**，macOS 和 Windows 的要有人在那裡跑。

## 理由和其他做法

- **下載檔不帶、自己編的帶**（RFC 0271 原本的做法）：最省事，但是下載的播不了 X 和大部分的 MP4，`grempreg` 還是公開放著。
- **Windows 用顯示卡解的 H.264 照舊由 FFmpeg 解析**：沒有選，改用 Media Foundation 配 D3D11（「已決定的事項」第 11 條）。RFC 0265 沒有選它（第 2 條）：它最後用的是同一張顯示卡，Chromium 在 2023 年整個換掉它。那時沒有考慮專利。
- **用 Rust 解析 H.264**：最安全，也不用留 FFmpeg 的 H.264。Chromium 的約 3,900 行；`cros-codecs` 有現成的，但是 2025-03 之後幾乎沒有改動。之後想收緊時可以只換這一塊。
- **Linux 自己從 Cisco 下載 OpenH264**：編好的那一份有明文的授權。不選：有 B-frame 時和 FFmpeg 解的差一點、交錯的不會、只用一條 thread（`details.md` 的「系統的 `libavcodec`：原型」），還要自己下載、驗證和更新。Fedora 預設的 `libavcodec` 裡就是它，用系統的時自然會用到。
- **三個平台的 AAC 都用 Symphonia**：只有一套，又是 Rust。不選：會少掉 HE-AAC 和 5.1，而三個平台都有系統的可以用；AAC-LC 的專利也沒有定論（「已決定的事項」第 15 條）。
- **不做**：RFC 0271 的下載檔播不了大部分的影片。

RFC 0258 當時不選「只用系統的硬體解碼，不要軟體」，理由是三個平台都要先寫好才看得到第一部影片、沒有硬體的機器播不了、CI 測不到。第一個已經不成立，沒有硬體的由系統的軟體解碼器解，CI 測得到 Linux 用 CPU 的那一半。

## 先例

- **Ladybird**：2026-09 到 10 月剛做完同一件事，理由也一樣，Linux 上也用系統裝的 `libavcodec`，自己什麼都不帶。
- **Firefox**：一樣，自己帶的 FFmpeg 沒有這兩種，系統的由它呼叫；Linux 上也是。
- **Chrome**：自己帶 FFmpeg 的兩種。AAC 只有 xHE-AAC 用系統的（AudioToolbox、Media Foundation），放在 GPU process 裡。
- **Chromium**（預設）：兩種都不帶，連硬體的 H.264 也不用。

細節在 `details.md` 的「其他瀏覽器怎麼做」。

## 已決定的事項

2026-12-26 確認：

1. **macOS 和 Windows 用系統的解碼器，Linux 的 AAC 用 Symphonia**（Linux 的後來改成系統的 `libavcodec`，第 15 條）；自己編的和下載的都一樣，不留軟體的那一種。
2. **先做這份，RFC 0271 停在第 1 段等它**。
3. **先做 macOS；Windows 和 Linux 的 H.264 等試過原型再定**，各自在那一段開始之前。兩個都定了（第 11、13 條）。
   - 為什麼：macOS 要用的都試過了。Windows 的 Media Foundation 配 D3D12 讓影片引擎當掉過，Linux 系統的 FFmpeg 每個發行版不同，值不值得要真的試過才知道。
   - 代價：RFC 0271 要等到三段都做完。
   - 同一天早先選的是「Linux 上顯示卡解不了 H.264 時先說播不了，Vulkan 解碼之後另外開一份 RFC」。改掉的理由：那是照 FFmpeg 只留解析想的，後來查到只留解析也有專利的疑慮；而且那樣的話，同一台 Fedora 上 Firefox 播得了、machopo 播不了。

4. **系統的解碼器在 renderer 裡解 AAC，進 sandbox 之前先準備好**，三個平台同一種做法：macOS 先載入系統的解碼器（下面）；Windows 先載入 Media Foundation 的 DLL，不用先開一個（2026-12-27 試過，`details.md` 的「Media Foundation 的 AAC」）；Linux 先載入系統的 `libavcodec`（第 14 條）。
   - 為什麼：renderer 直接處理網頁的內容，sandbox 不該為了聲音放寬；三個平台只有一個步驟，各自實作。GPU process 在 Linux 上載入顯示卡解碼的驅動，本來就是這樣做的。
   - 代價：每個 renderer 啟動都要付，沒有聲音的分頁也一樣，macOS 約 0.8 ms。「先載入，之後就能用」沒有 Apple 的文件保證，所以要有一個在 sandbox 裡真的解 AAC 的測試。
   - **macOS 上直接呼叫解碼器，不經過 `AudioConverter`**（2026-12-27）：進 sandbox 之前只載入系統的 `AudioCodecs.component`，之後用它自己的介面（`AudioCodec.h`）。sandbox 的設定不變，什麼服務都不連，也最快。代價是沒有找到別的瀏覽器這樣做，要給多大的空間、設定可不可信要自己守，函式的名字也可能跟著 macOS 改（`details.md` 的「先建的那一個會留下連線」）。
   - 不選原本選的，先建一個 `AudioConverter` 再丟掉：它連上的三個系統服務進了 sandbox 還在，等於放寬了；選的時候不知道。
   - 不選由 Browser 傳解碼器的名單給 `AudioConverter`：也不留連線，但是要兩個私有函式，sandbox 要多放行讀一個資料夾，啟動時要多傳一份資料。
   - 不選放寬 sandbox：沒有聲音時不用付代價，但是每個平台要放寬的不同，等於維護三份例外。Firefox 放行同一個服務，但它是在專門解碼的 process 裡；Safari 處理網頁的 process 明確擋掉它。
   - 不選 GPU process（Chrome 的 xHE-AAC）：要多一組 IPC；Symphonia 沒有理由搬過去，聲音就有兩條路；解碼器當掉時所有分頁都要重畫。
   - 不選專門解碼的 process（Firefox、Ladybird）：只看架構的話最乾淨，但是三個平台都要多做一種 process 的啟動、sandbox 和重開，RFC 0265 也因此沒有選。解碼器都在同一個介面後面，之後要搬不會擋住。Linux 上每個 renderer 載入系統的 FFmpeg 多約 10 ms，2026-12-27 重新考慮過，還是放在 renderer（第 14 條）。

5. **呼叫系統解碼器的 `unsafe` 放在新的 crate `media_platform`**，和 `viz`、`viz_platform` 同一種分法。
   - 為什麼：`media_ffmpeg` 只管 FFmpeg，三個平台同一份；系統的每個平台各寫各的，要顧的也不同，`soundness.md` 分開比較好審。
   - 代價：可以寫 `unsafe` 的 crate 從四個變五個，`CLAUDE.md`、`docs/architecture.md` 和 `sanity.py unsafe` 的清單要一起改。
   - 不選 `media_ffmpeg`：不用加新的，但是名字和內容不合。
   - 不能放 `viz_platform`：它是 Browser 那一側的，renderer 那一側不能依賴它（`sanity.py boundary`），而且會把 `wgpu` 帶進來。
   - 系統的 `libavcodec` 如果用了，還是在 `media_ffmpeg`：介面一樣。

6. **macOS 上硬體解不了 H.264 時，用 VideoToolbox 自己的軟體解碼器**（2026-12-27）：先只要硬體的，說不行才放寬。Mac 上的自動測試只用軟體的，照舊不碰顯示卡。
   - 為什麼：RFC 0267 只要硬體的，是因為後面有 FFmpeg；拿掉之後，不用它就沒有退路。同一套呼叫，只差一個設定，不用自己帶任何 H.264 的程式。
   - 試過：測試的影片、1080p、4K、16 × 16 起的小影片，像素和 FFmpeg 的相同；壞掉的封包、中途換大小、好幾部同時解都沒有問題（`details.md` 的「VideoToolbox 的軟體解碼器」）。代價是交錯的影片顏色有一小塊不對，是系統的錯，寫在 `docs/limitations.md`。
   - 不選只用硬體：少一條路，但是硬體不收的就播不了，Mac 上的 H.264 測試也只能跳過或用顯示卡跑。
   - CI 不受影響：它只在 Linux 上跑。

7. **`canPlayType()` 由 renderer 自己判斷，不加新的訊息**（2026-12-27）：
   - H.264：自己帶的 FFmpeg 有，或 GPU process 一定有（macOS 的 VideoToolbox 每台都有軟體解碼器）。沒有 GPU process 時就是沒有：`--single-process`、`--in-process-gpu`、GPU process 一直當掉而退回 Browser 的 process。
   - AAC：這個 process 載入了系統的解碼器，或自己帶的 FFmpeg 有。
   - 為什麼：macOS 上 GPU process 會說的永遠一樣，用不著問。Chromium 的 H.264 也是直接說播得了，只有 HEVC 這類不一定有的才問（`details.md` 的「網頁怎麼知道播不播得了」）。
   - 代價：Windows 和 Linux 的 H.264 如果要看顯示卡會不會，renderer 自己不知道，那時要加下一條的做法。回答的地方只有一個，加的時候是多一個來源。
   - 不選 GPU process 直接告訴 renderer（Chromium 的 HEVC）：三個平台都能用，但是 macOS 上只會傳一個不變的答案，網頁太早問時還要停下來等；Linux 的也在 renderer 裡（第 14 條），根本不用問。
   - 不選經過 Browser 轉送（這份原本寫的，也是 Firefox 的做法）：後來開的 renderer 不用等，但是多轉一手，第一個還是可能要等。

8. **`grempreg` 等三個平台都換好，再一次拿掉 H.264 和 AAC**（2026-12-27；原本是一個平台做好就拿掉那個平台的）：
   - 為什麼：只要重編、發一次 release；拿 FFmpeg 解的當標準答案的測試，也只要改一次。
   - 每個平台做完時，machopo 在那個平台上就不再用 FFmpeg 的，和拿掉了一樣，所以該碰到的問題不會拖到最後。測試還是可以用它來比。
   - 代價：公開放著的 macOS 那一份會多帶一陣子，Windows 和 Linux 的本來就要；「執行檔裡真的沒有」要到最後才能查。RFC 0271 的下載檔本來就要等三段都做完，所以不會提早發出去。
   - 不選現在就全部拿掉：Windows 和 Linux 還沒有替代的，X 和大部分的 MP4 會播不了。

9. **播到一半 GPU process 沒了，等新的來，從上一個 key frame 接著解**（2026-12-27）：一張都沒解出來就又沒了，連著 2 次之後才是 `MediaError`；解出一張就重新算。退回 Browser 的 process 之後不會再有解碼器，直接是 `MediaError`（第 7 條）。
   - 為什麼：GPU process 本來就會重新開，使用者只看到畫面停一下。Firefox 這樣做，上限也是 2 次（`details.md` 的「GPU process 當掉時，播到一半的影片」）。
   - 不選直接報錯（Chromium）：少寫重試的部分，但是影片會停掉，要重新整理或等網站自己重試；而且剛開網頁、通道還沒接上時一樣要等，省不了多少。

10. **Windows 上不用顯示卡解的 H.264，用 Media Foundation 的軟體解碼器，放在 renderer**（2026-12-27）：
   - 為什麼：現在 FFmpeg 的 H.264 就在這裡，換掉解碼器就好，後面的路不變。解析網頁資料的 C 留在權限最小的 process。沒有 GPU process、它當掉時照樣播，`canPlayType()` 也是自己就知道（第 7 條）。
   - 試過：在 renderer 的 sandbox 裡能用，像素和 FFmpeg 的相同（`details.md` 的「Media Foundation 的 H.264，只用 CPU」）。和 AAC 一樣，降權之前只載入 DLL（第 4 條）。
   - 代價：CPU 是 FFmpeg 的 1.5 到 2 倍；每個 renderer 啟動時多約 1 ms、0.1 MiB（AAC 本來就要載入 Media Foundation）。編碼的寬不到 48 或高是 16 的播不了。
   - 和顯示卡那條路怎麼選無關（第 11 條），所以太小的影片照舊給 CPU，不用把硬體的下限降低。
   - 不選 GPU process（macOS 的做法）：要多一組不用顯示卡的解碼器和訊息，看得到所有分頁畫面的 process 要多解析一種資料，它沒了就要等。macOS 放在那裡，是因為 VideoToolbox 的硬體和軟體是同一套呼叫，畫面也是同一種。
   - 不選不要軟體解碼：虛擬機、遠端桌面、顯示卡出過錯的電腦上，X 和大部分的 MP4 會播不了。

11. **Windows 上用顯示卡解的 H.264，用 Media Foundation 配 D3D11**（2026-12-27；Firefox 的做法）：Viz 照舊是 D3D12，解碼器另外開一個 D3D11 的 device，每張在顯示卡上複製到兩邊都打得開的 texture，Viz 畫那一份。
   - 為什麼：解析也交給系統，不用自己帶 H.264 的解析，專利的疑慮就沒有了。Firefox 用了很多年，Chromium 解像素也是走 D3D11，各家的驅動在這條路上都有人先碰過。
   - 試過：完整的影片和 CPU 解的相同，到 4K、換大小約 550 次、最多 8 個同時；弄壞的封包約 3,650 個，影片引擎沒有當掉（`details.md` 的「Media Foundation 的 H.264，用顯示卡，D3D11」）。
   - 保護照舊三個都要：開低延遲、同時在解的不到 2 張、換大小和跳轉之前先收完。換大小時換一個新的解碼器，和 Firefox 一樣。
   - 代價：多一個 device（開起來的中位數是 63 ms，約 30 MiB），每張多複製一次。1080p、每秒 60 張共用掉一個核心的 5%，只用 CPU 要 41%。
   - 還不知道的：只試過一張 AMD，弄壞的影片也只試了幾分鐘。NVIDIA 和 Intel 的顯示卡，正式發布前各試一次。
   - 不選 Media Foundation 配 D3D12（Ladybird；同一天先選了它）：用的是 Viz 的 device，不用複製，也不用多開一個。改掉的理由：三個保護都在，解弄壞的封包時還是讓影片引擎當掉，整台電腦要重新開機；網頁可以自己給這種封包。同樣的組合，D3D11 沒有事。
   - 不選 FFmpeg 只留解析（以前的做法）：已經做好，換大小也試過，但是專利的疑慮還在。Chromium 也自己解析，但是它有授權。
   - 不選不用顯示卡：1080p、每秒 60 張要用掉一個核心的四成。

12. **第 11 條怎麼接進來**（2026-12-27，2c 開始時確認的三件事）：
   - **D3D11 的 device 在 Viz 的建好之後接著建，每次啟動都建**。進了 sandbox 就建不出來，所以不管之後有沒有影片都要付：每次啟動慢約 42 ms（這次的原型中位數 63 ms），主記憶體多約 30 MiB。這樣最簡單，約 200 次啟動都沒出過錯。不選另一條 thread 同時建：等 Viz 挑好顯示卡才開始，啟動只慢約 28 ms，但是只有 4 條硬體執行緒時幾乎一樣慢（43 ms），兩個同時建偶爾會讓 Viz 找不到顯示卡，`sunaba` 也要多發一版。之後 WebGL 在 Windows 上也要一個 D3D11 的 device，那時再看能不能共用。
   - **同時最多 8 個**（在解的 VP9 也算在內），再多的由 renderer 用 CPU 解，照樣播得了。D3D11 的原型最多就試到 8 個，Firefox 的上限也是 8。不選 32 個（VP9 的上限）：沒有試過 8 個以上，要先在顯示卡上多試一輪，那可能又要重新開機。
   - **呼叫 Media Foundation 和 D3D11 的 `unsafe` 放在 `media_platform`**：2a、2b 的程式已經在這裡，載入 DLL、送封包、收畫面都共用。給它 Viz 的 device，拿回 D3D12 的 texture，和 FFmpeg 的解碼器同一種介面。代價是這個 crate 不再只有用 CPU 解的，`soundness.md` 多一段。不選 `viz_platform`（和 macOS 的 VideoToolbox 放在一起）：呼叫 Media Foundation 的部分要再寫一份，或讓它依賴 `media_platform`。

13. **Linux 的 H.264 用使用者裝的 `libavcodec`，連解析都交給它；顯示卡解得了的用 VA-API，不然用 CPU**（2026-12-27；Firefox 和 Ladybird 的做法）：
   - 為什麼：machopo 自己不帶任何 H.264 的程式，專利的疑慮最小。NVIDIA 和虛擬機用 CPU 也播得了，AMD 和 Intel 照舊用顯示卡。RFC 0270 接 VA-API 的程式大部分照用，換掉的是解析的那一份。
   - 試過：在 renderer 現在的 sandbox 設定裡就能用，不用放寬；四個大版本（60 到 63）要用的欄位，位置不同的只有幾個，一份程式加一張表就夠（`details.md` 的「系統的 `libavcodec`：原型」）。
   - 代價：沒裝的播不了 H.264。用顯示卡解的要 FFmpeg 自己的 H.264 解碼器，加上會 H.264 的驅動；Fedora 預設的兩個都沒有，退回 CPU（OpenH264）。FFmpeg 每出一個大版本都要看過那張表。顯示卡的那一半 CI 測不到，和現在一樣。
   - 不選只用 CPU（原本傾向的）：以為用顯示卡解的要每一版各寫一份，量過才知道不用。只用 CPU 的話，現在用顯示卡解的電腦會退步，1080p 用的 CPU 是用顯示卡的九倍。
   - 不選 FFmpeg 只留解析：要改的最少，也不用另外裝東西，但是專利的疑慮還在，NVIDIA 和虛擬機要等 Vulkan 解碼。
   - 不選不支援（Chromium 的預設）：X 和大部分的 MP4 都播不了。

14. **Linux 上用 CPU 解的 H.264 放在 renderer**（2026-12-27；Windows 的做法，第 10 條）。用顯示卡解的照舊在 GPU process。系統的 `libavcodec` 兩邊都要載入，都在進 sandbox 之前。
   - 為什麼：網頁資料由權限最小的 process 解析，解碼器當掉只影響一個分頁；renderer 自己就知道有沒有裝，`canPlayType()` 不用等誰告訴它；HE-AAC 和 5.1 也有得用；逐包讀參數、收畫面的程式和 Windows 共用。
   - 代價：每個 renderer 啟動多約 10 ms、3 MB，沒有影片的也是（開一個新分頁從 15 ms 變成約 25 ms；`details.md` 的「系統的 `libavcodec`：原型」）。沒裝的電腦不用付。之後想省，可以像 Chrome 在 Linux 上那樣，載入一次再 `fork` 出每個 renderer。
   - 不選 GPU process（macOS 的做法；同一天先選了它）：整個瀏覽器只載入一次。改掉的理由：選的時候只比了啟動的時間，而且用的是原型單獨量的 14 ms；HE-AAC 和 5.1 會因此播不好，還要另外做「有沒有裝」的通知，和把畫面傳上顯示卡的部分。
   - 不選解碼專用的 process（Firefox、Ladybird）：隔離最好，但是要多一種只有 Linux 用的 process，第 4 條也沒有選。

15. **Linux 的 AAC 全部由系統的 `libavcodec` 解，不帶 Symphonia 的**（2026-12-27；Firefox、Ladybird 和 Fedora 打包的 Chromium 的做法）。沒裝的電腦沒有 AAC，`canPlayType()` 說不能播。
   - 為什麼：第 14 條之後 renderer 裡本來就有它；LC、HE-AAC 兩版和 5.1 都解得了；自己不帶任何 AAC 解碼器，AAC-LC 的專利沒有定論這件事就和我們無關（`../0271-nightly-builds/details.md` 的「H.264 和 AAC」）。
   - 代價：沒裝的電腦連 AAC-LC 都沒有。那些電腦本來就沒有 H.264，多播不了的主要是純聲音的檔案。
   - 不選沒裝時退到 Symphonia，也不選 AAC-LC 一律用 Symphonia（第 1 條原本的）：沒裝的電腦還有 AAC-LC，但是要維護兩條路，執行檔裡還是帶著它。沒有找到這樣做的瀏覽器。

16. **第 4 段先合進 `main`，macOS 和 Windows 沒有再跑就收尾**（2026-12-27，使用者決定的）：沒有試的和要補跑的在 `progress.md` 的「沒有試的」，限制在 `docs/limitations.md` 的「平台和建置」。
   - 代價：第 4 段換了 FFmpeg 和測試的標準答案，第 3 段搬動過 Windows 的解碼程式，那兩台上只查過編得過；有問題時 `main` 上會先壞著，另外修。
   - 不選等那兩台跑完（建議過的）：要等人在那裡跑，RFC 0271 也要跟著等。
   - **`grempreg` 舊的四個 release 先留著**：branch `0275` 和 `0271` 還在用 `machopo-v9.1-4`，刪了它們就編不過。

## 待決定

沒有。

## 之後的可能

- 刪掉 `grempreg` 舊的四個 release（`machopo-v9.1-1` 到 `-4`，裡面有這兩種解碼器），等 branch `0275` 和 `0271` 換到新的之後再決定。刪了，以前的 commit 要自己從 tag 編、用 `GREMPREG_DIR` 指過去才編得過。
- Windows 上解 H.264 的 D3D11 device 給 WebGL 共用（RFC 0273 第 16 條），WebGL 預設打開之前做。

- 用系統的解碼器播 HEVC 和 AV1。
- Linux 的 Vulkan 解碼（RFC 0270 的「之後的可能」），另外開一份 RFC：NVIDIA 的 VP9 和 H.264 能用顯示卡解。
