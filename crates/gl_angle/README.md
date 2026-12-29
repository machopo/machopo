# gl_angle

ANGLE 的 OpenGL ES，照 WebGL 的規則，包成 safe 的 API（Chromium 的 `//ui/gl` 給 `GLES2DecoderPassthroughImpl` 用的那一層）。它只在記憶體裡的圖上畫，不認得網頁、process 和螢幕，不依賴 machopo 別的 crate，外面的只有 macOS 上的 `objc2`、`objc2-metal` 和 Windows 上的 `windows`（`sanity.py deps` 檢查）。用它的是 `viz` 的 `WebGl`，GPU process 裡自己一條 thread。

ANGLE 是 C++，所以這個 crate 可以寫 `unsafe`，論證在 `soundness.md`。

## 用法

```rust
let mut display = Display::open(Gpu::Any)?; // 一個 process 一次
let mut context = display.create_context(WebGl::Two)?; // 一個 <canvas> 一個
let mut gl = display.make_current(&mut context)?;
gl.clear_color(1.0, 0.0, 0.0, 1.0);
gl.clear(gl::GL_COLOR_BUFFER_BIT);
```

- **`Display::open` 一個 process 只開一次、不關**，第二次是 `Error::AlreadyOpen`。它找驅動、讀檔案，所以 Linux 上要在進 sandbox 之前叫（macOS 的 sandbox 准許；Windows 上給它一個開好的 device 就不用再讀檔案）；失敗的話可以再試。`Display`、`Context`、`Current` 都只能留在開它的 thread 上。
- **先拿起一個 context 才畫得了**：OpenGL 的函式沒有說是給哪個 context 的，一律是「這條 thread 現在的」。所以它們都在 `Current` 上，拿著它的時候借走 `Display` 和那個 `Context`：同時拿兩個、丟掉正在用的，都編譯不過。
- **換 context 很貴**（一次抵得上幾十次小的繪圖）：同一個的指令一次做完再換。
- **函式和 OpenGL ES 一對一**，名字、數字都照它的（`gl` 裡是常數），物件是整數。沒有道理的參數不做事，由 `get_error` 說，不會 panic。編號只在自己的 context 裡有用。
- **讀過緩衝區的結尾**：讀到的是 0 或同一個緩衝區裡別的數字，不會是別人的，或者整個不畫、說錯（看驅動，WebGL 兩種都准）。
- **OpenGL ES 以外的要先打開**：`extensions` 說已經有哪些、可以要哪些，`request_extension` 打開一個。沒打開的函式什麼都不做，是錯誤。
- **沒畫過的記憶體是 0**，不是別的網頁留下的。
- **指定顯示卡**：給要共用記憶體的另一邊的，Linux 上是 `Gpu::Uuid`（`deviceUUID`），macOS 上是 `Gpu::RegistryId`（`MTLDevice.registryID`）。這兩種找不到時 ANGLE 自己挑，不是錯誤。Windows 上是 `Gpu::Device`：一個開好的 `ID3D11Device`，ANGLE 就用它畫。給了之後，**它的 immediate context 只有 ANGLE 用，或者先叫過 `SetMultithreadProtected`**（`soundness.md`），在上面建 texture、fence 可以在任何 thread。
- **畫進別人配的記憶體，Linux**：`Current::create_texture_in` 收一個 `Dmabuf`，給一個 texture，版面要是配它的驅動說的（`soundness.md`），modifier 是 `Display::dmabuf_modifiers` 裡的。**匯入時就清成透明**，裡面原本有什麼（可能是別的程式的畫面）看不到。OpenGL 的第 0 列在下面，它在記憶體裡是第一列。畫完叫 `flush_with_fence`：給一個 sync_file，別的驅動等它；`None` 是已經在 CPU 上等完了（lavapipe 沒有）。
- **畫進別人配的記憶體，macOS**：`Current::create_texture_in` 收一個 `MTLTexture`，要是 ANGLE 那張顯示卡的同一個 `MTLDevice` 做的、BGRA8 或 RGBA8、能畫也能取樣；不是的話是錯誤。**這裡不清**：ANGLE 的 Metal 後端沒有清 texture 的函式，由配它的人先清好。畫完叫 `flush_and_signal`：GPU 做完時把那個 `MTLSharedEvent` 設成說的數字；`false` 是已經在 CPU 上等完了，不會設。
- **畫進別人配的記憶體，Windows**：`Current::create_texture_in` 收一個 `ID3D11Texture2D`，要是 `Current::device` 那個 device 做的、BGRA8 或 RGBA8、能畫也能取樣、只有一層；不是的話是錯誤。**匯入時就清成透明**，和 Linux 一樣。別人又畫了進去之後，讀之前叫 `is_drawn_to`：複製到 sRGB 這些格式時，ANGLE 在 CPU 上複製，第一次讀到的它會留著，之後一直給那一張。畫完叫 `flush_and_signal`：GPU 做完時把那個 `ID3D11Fence` 設成說的數字；`false` 同上。
- **等別人做完，由 GPU 等**：`Current::wait_for` 之後要 GPU 做的，都等另一個 device 做完才開始，CPU 不等。Linux 上收一個 sync_file，收不了時還回來（`Err`），由呼叫者自己等；macOS 和 Windows 上收畫完時設的那種 event、fence 和數字，`false` 是沒有在等。讀別人畫好的 texture 用這個：等、`copy_sub_texture` 複製出來、`flush_with_fence`（或 `flush_and_signal`）告訴對方讀完了。
- **做完了沒有，不等**：`Current::submit` 叫 GPU 開始做到現在為止的全部，給一個 `Fence`；`Fence::is_done` 隨時可以問，那時哪個 context 是現在的、它自己的還在不在都沒關係。`flush` 不保證開始：同一張圖還在畫時 ANGLE 可以先留著。建不出記號時當場等完，GPU 重置了也算做完，所以不會有人一直等。
- **context 會不見**：`get_graphics_reset_status` 不是 0，或 `make_current` 是 `Error::ContextLost`。有兩種，用 `Display::is_lost` 分：GPU 重置了，之前的 context 都不能再用，也建不了新的（Metal 沒有這種）；或者只有這一個，別的照常：驅動出錯、記憶體配置失敗，或 ANGLE 的後端碰到它沒料到的錯誤（Windows 上，第一個頂點的位置超過 32 位元就會）。`lose_context` 讓一個不見，給測試用。

## 加一個函式

在 `src/current.rs`：

- **只收數字的**加進 `of_numbers!`，一行。位址過不了編譯（`Number` 只有 `u32`、`i32`、`f32` 和 `bool`）。
- **一次一個的 `glGen*`、`glDelete*`** 加進 `one_at_a_time!`；**設 uniform 的**加進 `uniforms!` 或 `matrix_uniforms!`，一個有幾個數字寫在型別裡（`[f32; 3]`）。
- **收記憶體的**自己寫：長度從 slice 來、放不下時往小的轉，有 `RobustANGLE` 版的用那一版，它連同大小檢查。寫之前看 `soundness.md` 的「加函式時」。
- 用到的常數加進 `src/gl.rs`。

## ANGLE 從哪裡來

`build.rs` 從我們的 fork（https://github.com/machopo/mangle）的 release 下載編好的靜態函式庫和綁定，照 `mangle.txt` 的 SHA-256 驗證；怎麼下載、`MANGLE_DIR` 怎麼用，見 `crates/prebuilt/README.md`。一個平台一種後端：Linux 是 Vulkan，macOS 是 Metal，Windows 是 Direct3D 11。

換一個 release：`python3 scripts/ci.py angle <tag>`；整個步驟見 `docs/README.md` 的「升級 ANGLE」。落後超過一個月時，每天的 CI 會失敗（`ci.py angle --check`）。

## 測試

`cargo test -p gl_angle`。用這台電腦的驅動畫；Linux 上用 `VK_DRIVER_FILES` 指定別的，例如 lavapipe（`/usr/share/vulkan/icd.d/lvp_icd.x86_64.json`），CI 上就是它。ANGLE 一個 process 只開一次，所以整合測試輪流在同一條 thread 上跑（`tests/it/angle.rs` 的 `with_angle`）。

| 檔案 | 測什麼 |
| --- | --- |
| `draw.rs` | 三角形的每個像素、texture 的內容、沒畫過的是 0、shader 寫錯時說得出來、設定問得回來、一個像素好幾個取樣的變成一個 |
| `programs.rs` | 有哪些 uniform、在哪裡，設了問得回來，照編號畫 |
| `pixels.rs` | texture 寫一部分、從畫的複製、縮小的那幾張，讀到 framebuffer 外面，每列從哪裡開始；綁著的 texture、renderbuffer、framebuffer 的設定問得回來 |
| `extensions.rs` | 打開之前叫不動，打開之後照做：畫很多次、一次畫好幾個（清單不一樣長時照最短的）、vertex array、一次畫到好幾張、一塊一塊壓縮的 texture |
| `webgl2.rs` | 只有 WebGL 2 有的：整數的輸入和輸出、不是正方形的矩陣、照範圍畫、緩衝區互相複製和讀回來、從緩衝區讀的 uniform、64 位元的數字 |
| `framebuffers.rs` | 只有 WebGL 2 有的：讀一個、畫另一個，兩個之間複製，好幾個取樣的 renderbuffer，texture 的一層，每一張各自填滿，讀到緩衝區裡，說哪些不用留著 |
| `queries.rs` | 只有 WebGL 2 有的：有沒有畫到東西，GPU 做到哪裡了（fence），沒有的編號是錯誤 |
| `feedback.rs` | 只有 WebGL 2 有的：vertex shader 寫到緩衝區裡的數字（transform feedback），暫停時不寫，寫不下是錯誤 |
| `volumes.rs` | 有好幾層的 texture，像素在陣列裡和在緩衝區裡（一塊一塊壓縮的也是），一次要好每一級的大小，sampler |
| `contexts.rs` | 交錯著畫、一個關掉、一個不見了、拿別人的編號：都不影響別的 context |
| `refused.rs` | 太短的 slice、程式自己的位址、沒有的編號、讀過緩衝區的結尾、WebGL 沒有的 |
| `dmabuf.rs` | 不是 dmabuf 的檔案、太小的、不認得的版面都是錯誤；畫完的記號，等別人的（只有 Linux）。真的畫進去的、匯入時清掉的、指定顯示卡的在 `viz` 的測試：配記憶體的和知道 UUID 的在那裡 |
| `metal.rs` | 畫進別人的 `MTLTexture`，讀回來每個像素都對；不能畫的是錯誤；event 真的會設，真的會等；照號碼指定顯示卡（只有 macOS） |
| `d3d11.rs` | 畫進別人的 `ID3D11Texture2D`，讀回來每個像素都對，匯入時清掉；不能畫的、別的 device 的是錯誤；別人再畫進去的讀得到，也複製得到 sRGB 的；fence 真的會設，真的會等；放掉之後不留 reference；照給的 device 畫（只有 Windows） |
| `open.rs` | 只開一次；沒有驅動時是錯誤，不當掉（只有 Linux） |

「同時拿兩個 context」這類編譯不過的，在 `src/lib.rs` 的文件測試。
