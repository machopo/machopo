# `gl_angle` 的 soundness

這份文件說明 `gl_angle` 為什麼是 safe 的：要保證什麼、相信 ANGLE 什麼、每一處 `unsafe` 靠什麼成立，以及加函式和升級 ANGLE 時要重看什麼。API 見 `README.md`。

## 要保證的

1. **用這個 crate 的 safe 程式，不管用什麼參數、什麼順序，都不會造成 undefined behavior**，只要 ANGLE 守住下面「相信 ANGLE 的」。
2. **一個 context 的指令不會畫到、讀到另一個 context 的東西。** 這不是記憶體安全，但是每個 context 是一個網頁的，弄錯就是把一個網站的內容給另一個。

一個例外：**`Dmabuf`（只有 Linux）說的版面要是真的**，也就是配那塊記憶體的驅動說的。GPU 照它說的位置畫，畫成大小不對的版面會寫到那塊記憶體外面，而壓縮過的版面需要多少記憶體，這一層算不出來。能查的都查（I7）；其餘靠呼叫者：版面只能從同一個 process 裡配記憶體的程式拿，不能從網頁或別的 process 來。macOS 和 Windows 沒有這個例外：`MTLTexture`、`ID3D11Texture2D` 自己知道版面和大小，不用呼叫者說。

**Windows 上給 ANGLE 的 device（`Gpu::Device`），它的 immediate context 之後只有這個 crate 和 ANGLE 用，或者先叫過 `ID3D11Multithread::SetMultithreadProtected(true)`**，而且那個 device 不是用 `D3D11_CREATE_DEVICE_SINGLETHREADED` 建的（wgpu 的 thread 會在上面建 texture）。immediate context 不能兩條 thread 同時用；叫過之後 Direct3D 自己排隊，一個呼叫做完才做下一個。和解影片的共用時就是這樣（`media_platform` 的 `D3d11Device`）。別人在上面做的事還不能改 ANGLE 以為設好的狀態（A18），不然圖會錯。這不是 safe 程式破得了的：`windows` 的 Direct3D 函式都是 `unsafe`，用它們的人要在自己的論證裡守這一條。

ANGLE 和驅動自己的記憶體錯誤（編譯惡意的 shader 時越界）不在保證裡，也沒有辦法在這一層擋，靠 GPU process 的 sandbox 關住。

參數、shader 的原始碼和像素都當成不可信的：它們是網頁給的。

## 相信 ANGLE 的

對的是 `mangle.txt` 釘住的那一版（`chromium/8195`）；讀過的地方寫在後面。

| | 假設 | 看過的地方 |
| --- | --- | --- |
| A1 | 每個函式先檢查所有的數字和編號，不對就記一個錯誤、不做事；這條 thread 沒有能用的 context 時（還沒有、已經 lost）也不做事 | `libGLESv2/entry_points_gles_*_autogen.cpp` 的 `isCallValid`、`global_state.h` 的 `GetValidGlobalContext`。Chromium 也是這樣用它：網頁的參數原樣交給 ANGLE |
| A2 | `*RobustANGLE` 的函式讀寫呼叫者的記憶體時不超過 `bufSize`（或 `paramCount`），放不下就是錯誤 | `libANGLE/validationES.cpp` 的 `ValidateReadPixelsBase`、`ValidImageDataSize` |
| A3 | 給它的記憶體只在呼叫之中讀或寫，不留著位址 | `Buffer::bufferData`、`Shader::setSource` 都複製；留著位址的只有頂點陣列（A4） |
| A4 | `EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE` 關掉的 context，`glVertexAttribPointer` 的位址永遠是緩衝區裡的距離：沒有綁緩衝區時，不是 0 的是錯誤；沒有緩衝區的陣列打開了，畫圖是錯誤。`glDrawElements` 的位址也一樣：`GL_ELEMENT_ARRAY_BUFFER` 沒有綁緩衝區時一律是錯誤，是 0 也算 | `validationES2.h` 的 `ValidateVertexAttribPointer`、`validationES.cpp` 的 `kVertexArrayNoBuffer`、`ValidateDrawElementsStates` |
| A5 | 綁了 `GL_PIXEL_PACK_BUFFER`、`GL_PIXEL_UNPACK_BUFFER` 時，像素的位址是緩衝區裡的距離，超過結尾是錯誤 | `ValidImageDataSize`、`ValidateReadPixelsBase` |
| A6 | 「現在的 context」是每條 thread 各自的，只有 `eglMakeCurrent` 會改 | `libGLESv2/global_state.h`、`libANGLE/Context.cpp` 的 `gCurrentValidContext` |
| A7 | 毀掉不是現在的 context，不影響現在的那個；毀掉現在的只做記號，等它不是任何 thread 現在的時候才真的毀掉 | `libANGLE/Display.cpp` 的 `Display::destroyContext` |
| A8 | `glGetString` 給 null，或以 NUL 結尾、context 還在就在的字串 | `libANGLE/Context.cpp` 的 `Context::getString`、`makeStaticString` |
| A9 | 不共用的 context，編號各自一套 | `eglCreateContext` 沒有給 `share_context`；測試 `a_number_of_anothers_is_an_error` |
| A10 | 讀過緩衝區結尾的，ANGLE 或驅動擋住：要了 `EGL_CONTEXT_OPENGL_ROBUST_ACCESS_EXT`，驅動做得到（Vulkan 的 `robustBufferAccess`，D3D11 一直是）就交給它，每個緩衝區照自己的大小綁，不做的（Metal）由 ANGLE 在畫之前算 | `Context.cpp` 的 `mBufferAccessValidationEnabled`、`renderer/vulkan/vk_helpers.cpp` 的 `mBufferWithUserSize`。Chromium 和 Firefox 也這樣要。測試 `a_draw_beyond_the_buffers_end_sees_nothing_of_anothers` 只看得到跑測試的那個驅動 |
| A11 | `eglCreateImage` 給的 dmabuf，ANGLE 自己複製一份 file descriptor，不關掉給它的；`glEGLImageTargetTexture2DOES` 之後 texture 自己留著那塊記憶體，EGLImage 可以馬上毀掉（只有 Linux） | `libANGLE/renderer/vulkan/linux/DmaBufImageSiblingVkLinux.cpp` 的 `F_DUPFD_CLOEXEC`、`libANGLE/Image.cpp` 的 `ImageSibling::setTargetImage` |
| A12 | 清單裡 UUID 的位址，只在 `eglGetPlatformDisplay` 之中讀，讀 16 個位元組，留下的是複製的（只有 Linux） | `libANGLE/Display.cpp` 的 `EGLAttribToVulkanUUID`、`Display::setAttributes` |
| A13 | `glClearTexImageEXT` 對 EGLImage 的 texture 當場就清，不等到有人畫它：接著的記號包括清空（只有 Linux） | `libANGLE/renderer/vulkan/TextureVk.cpp` 的 `updateMustBeFlushed`。`viz` 的測試 `a_new_picture_is_transparent_whatever_its_memory_had` |
| A14 | `EGL_METAL_TEXTURE_ANGLE` 的 buffer 是一個 `MTLTexture` 的位址；`eglCreateImage` 查它是不是 ANGLE 的 `MTLDevice` 做的、是哪一種、格式認不認得，不對是錯誤，然後 retain 它。`glEGLImageTargetTexture2DOES` 之後 texture 自己留著（只有 macOS） | `libANGLE/renderer/metal/ImageMtl.mm` 的 `ValidateClientBuffer`、`TextureImageSiblingMtl::initImpl`，`mtl_resources.mm` 的 `Texture::MakeFromMetal`。測試 `what_is_drawn_to_anothers_texture_is_in_it` 先放掉它再畫 |
| A15 | `EGL_SYNC_METAL_SHARED_EVENT_OBJECT_ANGLE` 給的 `MTLSharedEvent`，`eglCreateSync` 之中 retain；「做完時設它」記在當時的 command buffer 裡，`glFlush` 送出之後 sync 就可以毀掉（只有 macOS） | `libANGLE/renderer/metal/SyncMtl.mm` 的 `mSharedEvent`（`ObjCPtr`）、`queueEventSignal`。測試 `an_event_is_set_once_what_was_asked_for_is_done` |
| A16 | `eglCreateDeviceANGLE` 拿到的 `ID3D11Device`，它先 `QueryInterface` 查過再拿一個自己的 reference。用這個 EGLDevice 開的 display 一直拿著它，所以這裡從不叫 `eglReleaseDeviceANGLE`；`eglQueryDeviceAttribEXT` 給的是那個 device 的位址，不加 reference（只有 Windows） | `libANGLE/renderer/d3d/d3d11/Device11.cpp` 的 `Device11::Device11`、`getAttribute`，`libANGLE/Display.cpp` 的 `Display::GetDisplayFromDevice`。測試 `angle_draws_by_the_device_that_it_is_given` |
| A17 | `EGL_D3D11_TEXTURE_ANGLE` 的 buffer 是一個 D3D11 texture 的位址；`eglCreateImage` 查它是不是同一個 device 的、格式認不認得，不對是錯誤，然後拿一個 reference。`glEGLImageTargetTexture2DOES` 之後 texture 自己留著（只有 Windows） | `renderer/d3d/d3d11/Renderer11.cpp` 的 `getD3DTextureInfo`、`ExternalImageSiblingImpl11.cpp`。測試 `nothing_of_anothers_is_kept` |
| A18 | D3D11 的後端一收到畫圖的指令就告訴 immediate context，不自己留著；`glFlush` 是它的 `Flush`。在它上面多做「清一張 texture」「設 fence」「等 fence」不改 ANGLE 以為設好的狀態；別的 thread 在兩個呼叫之間插進來解影片、複製 texture、設 fence 也不改。ANGLE 不關掉別人打開的 `SetMultithreadProtected`（只有 Windows） | `renderer/d3d/d3d11/Context11.cpp` 的 `drawArrays`、`flush`，`StateManager11` 只記自己設的。別的 thread 的：Chromium 的 Media Foundation 就在 ANGLE 的 device 上解。測試 `a_fence_is_set_once_what_was_asked_for_is_done`、`angle_draws_by_the_device_that_it_is_given`（一邊畫，另一條 thread 一邊複製） |
| A19 | `glMapBufferRange` 只要讀（`GL_MAP_READ_BIT`）時，給的是 null（同時記一個錯誤），或 `length` 個位元組的開頭：範圍都在緩衝區裡，GPU 要寫的都寫完了，到 `glUnmapBuffer` 為止都在。`length` 是 0 時是錯誤 | `libANGLE/validationES.cpp` 的 `ValidateMapBufferRangeBase`、`libANGLE/Buffer.cpp` 的 `Buffer::mapRange`、`renderer/vulkan/BufferVk.cpp` 的 `mapRangeImpl` |
| A20 | `GLsync` 是一個 32 位元的編號，不是位址：ANGLE 拿它查表，沒有的是錯誤 | `common/PackedEnums.h` 的 `PackParam`（`IsGLSync`）、`libANGLE/Context.cpp` 的 `Context::fenceSync`、`Context::getSync`。測試 `the_gpu_gets_to_a_fence` 給過沒有的編號 |
| A21 | `EGL_SYNC_FENCE` 的 `EGLSync` 是 display 的，不是 context 的：建它的 context 毀掉之後還能問、還能毀掉。它也是編號，ANGLE 拿它查表。`eglGetSyncAttrib` 不需要現在的 context，成功時寫一個 `EGLAttrib`（Linux、macOS；Direct3D 11 的後端沒有這種 sync） | `libGLESv2/egl_stubs.cpp` 的 `CreateSync`、`GetSyncAttrib`，`libANGLE/Display.cpp` 的 `SyncSet`，`renderer/vulkan/SyncVk.cpp` 和 `renderer/metal/SyncMtl.mm` 的 `getStatus`。測試 `the_gpu_begins_with_what_is_submitted` |
| A22 | `EGL_SYNC_NATIVE_FENCE_FD_ANDROID` 給的 sync_file：建得出 sync 時歸 ANGLE，由它關掉；建不出來時它不碰，還是呼叫者的（只有 Linux） | `libANGLE/renderer/vulkan/SyncVk.cpp` 的 `SyncHelperNativeFence::initializeWithFd`：給了檔案時只把它收起來，不會失敗；之前的檢查都不碰檔案。測試 `a_fence_that_is_waited_for_is_angles` |
| A23 | `eglWaitSync` 之後 sync 就可以毀掉：Linux 上等的東西這時已經放進下一次送出的工作，macOS 上已經記在 command buffer 裡（Direct3D 11 不用 EGL，A18） | `SyncVk.cpp` 的 `SyncHelperNativeFence::serverWait`（`addWaitSemaphore`、`addGarbage`），`renderer/metal/SyncMtl.mm` 的 `serverWait` |

## 我們守的

| | 不變式 | 怎麼守 |
| --- | --- | --- |
| I1 | 函式庫和綁定是同一次編的 | 在同一個壓縮檔裡，SHA-256 相符才解開 |
| I2 | 拿著 `Current` 的時候，它的 context 就是這條 thread 現在的 | 改「現在的」只有兩個地方：`Context::make_current` 只由 `Display::make_current` 叫，它借走 `&mut Display` 和 `&mut Context`，到 `Current` 放掉為止，所以同時只有一個；`Context::drop` 只在自己是現在的時候才放開，而有 `Current` 的 context 被借著，丟不掉。`Display` 一個 process 只有一個（`OPEN`），三個型別都不是 `Send`，所以都在同一條 thread 上 |
| I3 | display 一直是開著的 | 開了就不關：沒有 `eglTerminate`。所以 `Context` 裡的 display 一直有效 |
| I4 | 收數字的函式沒有收位址 | `of_numbers!` 的參數都經過 `Number::gl`，只有 `u32`、`i32`、`i64`、`f32` 和 `bool` 有，`bool` 變成 0 或 1 |
| I5 | 說的長度不比 slice 長，也不是負的 | 從 `len()` 用 `try_from` 轉，放不下時變小（`i32::MAX`、0）。`glShaderSource` 的長度是負的時候會去找 NUL |
| I6 | 每個 context 都照 WebGL 的規則、關掉程式自己的陣列、沒寫過的記憶體清成 0。`Dmabuf` 的記憶體 ANGLE 不會自己清，裡面可能是別人留下的，匯入時清（A13）；`ID3D11Texture2D` 也是，用 `ClearRenderTargetView`（A18）。`MTLTexture` 的這裡不清：由配的人清（`viz_platform` 的 `SharedTextures::make`） | 只有 `Context::new` 建 context，屬性是固定的一份（`attributes`）；匯入 `Dmabuf` 和 `ID3D11Texture2D` 各只有 `create_texture_in` 一個地方，清完才把 texture 交出去。`is_drawn_to` 再匯入同一個 `ID3D11Texture2D` 時不清：裡面是呼叫者畫的，第一次匯入時清過了 |
| I7 | `Dmabuf` 的像素那一塊每一列都在記憶體裡，其他塊的開頭也在；modifier 是 ANGLE 不會看成另一個的 | `Dmabuf::attributes` 先查，不對就不告訴 ANGLE |
| I8 | 匯入的 `MTLTexture` 是 ANGLE 和 Metal 都能拿來畫、拿來取樣的：Metal 在 release 不檢查用法，用錯了結果沒有規定 | `metal.rs` 的 `is_a_picture`：2D、BGRA8 或 RGBA8、usage 有 `ShaderRead` 和 `RenderTarget`、一層、不是 `framebufferOnly`；不對就不告訴 ANGLE |
| I9 | 匯入的 `ID3D11Texture2D` 是 ANGLE 那個 device 的、能畫能取樣的一張圖：ANGLE 的 D3D11 後端只查 device 和格式，其餘不對時要到畫了才由 Direct3D 說錯 | `d3d11.rs` 的 `device_of`（`create_texture_in` 和 `is_drawn_to` 都先叫它）比 device，`is_a_picture`：BGRA8 或 RGBA8、綁得成 render target 和 shader resource（這種的 usage 一定是 `D3D11_USAGE_DEFAULT`）、一層、一個取樣、不用 keyed mutex；不對就不告訴 ANGLE |

## 每一處 `unsafe`

| 檔案 | 在哪裡 | 為什麼成立 |
| --- | --- | --- |
| `display.rs` | `Display::open_once` | 屬性的清單以 `EGL_NONE` 結尾，活到呼叫完；Linux 上指定顯示卡時裡面有 UUID 的位址，它是 `gpu` 裡的 16 個位元組，也活到呼叫完（A12），macOS 上是數字；null 的 display 不往下用 |
| `dmabuf.rs` | `query_modifiers` | I3；陣列有 `room` 個的空間，ANGLE 最多寫那麼多 |
| `image.rs` | `create_texture_of_image`、`set_texture_to_image` | 自己是 `unsafe fn`：清單以 `EGL_NONE` 結尾、裡面的和 buffer 是那個 target 收的、都活到呼叫完，由叫它們的地方說。沒有的 texture 編號只是錯誤（A1）。其餘是 I2、I3；image 是剛建的，用完就毀掉（A11、A14） |
| `image.rs` | `bound_texture` | I2，A2：說只放得下一個 |
| `dmabuf.rs` | `create_texture_in` | I2、I7，A13；WebGL 1 的 context 沒有 `GL_EXT_texture_storage` 時清不了，所以先打開；file descriptor 被 `Dmabuf` 借著；清的時候給的位址是 null，沒有東西要讀 |
| `metal.rs` | `create_texture_in` | I8，A14；texture 借到呼叫完，型別保證它是 `MTLTexture`；清單只有 `EGL_NONE` |
| `metal.rs` | `flush_and_signal` | I2、I3，A15；event 借到呼叫完，型別保證它是 `MTLSharedEvent`；清單以 `EGL_NONE` 結尾，活到呼叫完；sync 是剛建的，送出之後才毀掉，之後不再用 |
| `metal.rs` | `wait_for` | 同上一列，A23；清單多說一項「這個 event 由別人設」，ANGLE 才不會自己設它 |
| `fence.rs` | `Mark` 的 `new`、`is_done`、`drop` | I2、I3，A21；沒有清單；sync 是自己的，到 `drop` 才毀掉。寫的是自己的一個數字 |
| `dmabuf.rs` | `flush_with_fence` | I2、I3；sync 是剛建的，用完就毀掉；給的 file descriptor 是新的，歸呼叫者 |
| `dmabuf.rs` | `wait_for` | I2、I3，A22、A23；收的是 `OwnedFd`：建得出 sync 才 `into_raw_fd`，所以剛好關一次，建不出來就還給呼叫者。清單以 `EGL_NONE` 結尾，活到呼叫完 |
| `display.rs` | `Display::initialized` | 給的 display 是 EGL 剛給的，null 的不往下用 |
| `display.rs` | `Display::is_lost` | I3；給的字串不讀，只看是不是 null |
| `d3d11.rs` | `display_on` | A16；型別保證它是 `ID3D11Device`；null 的 EGLDevice 不往下用，清單只有 `EGL_NONE` |
| `d3d11.rs` | `device` | I2、I3：display 是這條 thread 現在的；兩次各寫一個數字。讀出來的是 ANGLE 拿著的 device（A16），借來複製一個 reference；null 時是錯誤 |
| `d3d11.rs` | `create_texture_in`、`is_drawn_to`、`device_of`、`is_a_picture` | I9，A17；`GetDevice`、`GetDesc` 只讀；texture 借到呼叫完，型別保證它是 `ID3D11Texture2D`；清單只有 `EGL_NONE` |
| `d3d11.rs` | `clear` | 叫它的已經比過 device；view 是剛建的。immediate context 是這條 thread 的，或有 Direct3D 排隊（上面「要保證的」），A18 |
| `d3d11.rs` | `Mark::new`、`Mark::is_done` | 寫的位置是自己的 `Option`；`GetCompletedValue` 只讀 |
| `d3d11.rs` | `flush_and_signal`、`wait_for`（`tell`） | 先比 fence 的 device，不同就不叫；immediate context 同上；它自己留著 fence 的 reference，到 GPU 用完。`Wait` 等的數字一直沒來時，這個 device 之後的工作都不做，不會碰到壞的記憶體 |
| `error.rs` | `Error::last` | 不收東西，給一個數字 |
| `context.rs` | `Context::new`、`make_current` | I3；清單以 `EGL_NONE` 結尾；null 的 context 不包成 `Context` |
| `context.rs` | `drop` | I2：沒有 `Current` 借著它；放開之後才毀掉，之後不再用（A7） |
| `current.rs` | `of_numbers!`、`of_numbers_by_version!` | I2、I4，A1。後者照 context 的版本叫 OpenGL ES 3 自己的或擴充的那一個（`by_version!`），兩個的參數一樣；另一個版本的叫了也只是錯誤 |
| `current.rs` | `is_enabled`、`copy_sub_texture` | I2，A1；全部是數字。`glCopySubTextureCHROMIUM` 每種後端都有，不用打開 |
| `current.rs` | `one_at_a_time!`、`create_vertex_array`、`delete_vertex_array`（`made_by`） | I2；數目是 1，讀寫的是自己的一個 `u32`。`made_by` 不公開，給它的只有 `glGen*` |
| `current.rs` | `buffer_data`、`buffer_sub_data`、`shader_source` | I2、I5，A3 |
| `current.rs` | `tex_image_2d`、`tex_sub_image_2d`、`tex_image_3d`、`tex_sub_image_3d`（`Texels`） | I2、I5，A2、A3；綁了緩衝區時照 A5，位址是距離，最多讀到緩衝區自己的內容。`Texels::Buffer` 的位址沒有 provenance，說的大小是 0：沒有綁緩衝區時，大小是 0 而位址不是 null 是錯誤（A2）。每列、每層從哪裡開始（`pixel_store_i` 設的）算在 A2 比的大小裡 |
| `current.rs` | `compressed_tex_image_2d`、`compressed_tex_sub_image_2d`、`compressed_tex_image_3d`、`compressed_tex_sub_image_3d`（`blocks_at`） | I2、I5，A3、A5；沒有 `RobustANGLE` 版能說 slice 有多長，但 `imageSize` 要和格式、寬高、層數算出來的一樣才讀（`libANGLE/validationES2.cpp` 的 `ValidateCompressedTexImage`、`ValidateCompressedTexSubImage`，有沒有層都是它們），而它不比 slice 長。`Blocks::Buffer` 的大小是呼叫者說的，位址沒有 provenance：先問有沒有綁緩衝區，沒有就不叫，免得 ANGLE 把距離當成位址去讀 |
| `current.rs` | `buffer_data_of_zeros` | I2，A1；位址是 null，沒有東西要讀，緩衝區由 ANGLE 清成 0（I6） |
| `current.rs` | `get_buffer_sub_data` | I2、I5，A19；讀的位址只在這個函式裡，複製完就 unmap，不給出去。中間沒有別的指令：`Current` 借著 context，別的 context 碰不到它的緩衝區（A9）。null 時不讀 |
| `current.rs` | `get_active_attribs`、`get_active_uniforms`、`get_transform_feedback_varyings`（`active`） | I2；名字最多寫 `longest` 個位元組，連同 NUL（`libANGLE/ProgramExecutable.cpp` 的 `CopyStringToBuffer`），緩衝區剛好那麼長，負的當成 0；另外兩個各寫一個數字。之後自己找 NUL，拿來問位置的就是那一段。叫的是三個函式裡的哪一個由參數給，`active` 不公開，給它的只有這三個 |
| `current.rs` | `uniforms!`、`matrix_uniforms!` | I2、I5，A3：最多讀 `count` 個，一個有幾個數字由 slice 的型別說。program 沒有那麼多時 ANGLE 讀少一點；`location` 不對或型別不合是錯誤（A1） |
| `current.rs` | `get_uniform_places` | I2、I5，A3；讀 `count` 個號碼，每個寫一個數字（`libANGLE/Context.cpp` 的 `Context::getActiveUniformsiv`），兩個 `Vec` 一樣長。沒有 `RobustANGLE` 版 |
| `current.rs` | `get_uniform_blocks` | I2；名字最多寫 `longest` 個位元組，連同 NUL（`libANGLE/ProgramExecutable.cpp` 的 `GetInterfaceBlockName`），緩衝區剛好那麼長，之後自己找 NUL。其餘的數字經過 `get_uniform_block_integers` |
| `current.rs` | `bind_attrib_location`、`get_frag_data_location` | I2，A3；名字以 NUL 結尾，自己裡面有 NUL 的不叫 |
| `current.rs` | `transform_feedback_varyings` | I2、I5，A3（`libANGLE/Program.cpp` 的 `Program::setTransformFeedbackVaryings`）；清單裡的位址是 `&CStr` 的，都借到呼叫完，各自以 NUL 結尾 |
| `current.rs` | `resume_transform_feedback` | I2；ANGLE 先看正在用的 program 有幾個緩衝區，才檢查有沒有 program：沒有時會讀 null 旁邊（`libANGLE/validationES3.cpp` 的 `ValidateResumeTransformFeedback`，Chromium 由網頁那一邊先擋）。先問有沒有，沒有就不叫。測試 `it_goes_on_with_its_own_program_and_buffer` |
| `current.rs` | `fence_sync`、`delete_sync`、`client_wait_sync`（`fence_of`） | I2，A1、A20；給出去的是編號，位址只在叫的時候用編號做出來，沒有 provenance |
| `current.rs` | `draw_elements`、`draw_elements_instanced`、`draw_range_elements` | I2、I6，A4、A10；位址沒有 provenance，只是數字。`draw_range_elements` 的範圍是網頁說的，不可信：ANGLE 只比兩個數的大小（`libANGLE/validationES3.cpp` 的 `ValidateDrawRangeElements`），緩衝區裡實際的數字照 `draw_elements` 的做法擋 |
| `current.rs` | `multi_draw_arrays`、`multi_draw_arrays_instanced`、`multi_draw_elements`、`multi_draw_elements_instanced` | I2、I6，A3、A4、A10；畫幾次是最短的那個清單的長度，每個清單 ANGLE 剛好讀那麼多個（`libANGLE/validationES2.cpp` 的 `ValidateMultiDrawArraysANGLE` 等四個，和 `libANGLE/Context.cpp` 的 `Context::multiDrawArrays` 等四個）。清單裡的位址同上一列 |
| `current.rs` | `draw_buffers`、`invalidate_framebuffer` | I2、I5，A3 |
| `current.rs` | `begin_pixel_local_storage`、`end_pixel_local_storage` | I2、I5，A3；只在個數不超過 plane 的上限、和開始時一樣多時才讀（`libANGLE/validationESEXT.cpp` 的 `ValidateBeginPixelLocalStorageANGLE`、`ValidateEndPixelLocalStorageANGLE`） |
| `current.rs` | `clear_planes!` | I2，A3；`glFramebufferPixelLocalClearValue*v` 讀四個數字，陣列剛好四個 |
| `current.rs` | `clear_buffers!` | I2，A3；`glClearBuffer*v` 最多讀四個數字，陣列剛好四個（`GL_DEPTH`、`GL_STENCIL` 只讀第一個） |
| `current.rs` | `get_integers`、`get_long_integers`、`get_floats`、`get_indexed_integers`、`get_uniform_block_integers`、`get_buffer_integers`、`get_vertex_attrib_integers`、`get_vertex_attrib_pure_integers`、`get_vertex_attrib_floats`、`get_uniform_integers`、`get_uniform_unsigned_integers`、`get_uniform_floats`、`get_tex_integers`、`get_tex_floats`、`get_sampler_integers`、`get_sampler_floats`、`get_tex_level_integers`、`get_renderbuffer_integers`、`get_plane_integers`、`get_plane_unsigned_integers`、`get_plane_floats`、`get_framebuffer_attachment_integers`、`get_internal_format_integers`（`written`） | I2、I5，A2：放不下是錯誤。有多大是數字的個數，只有 `glGetUniform*vRobustANGLE` 要的是位元組（`validationES.cpp` 的 `ValidateSizedGetUniform`），所以乘 4。有幾個另外寫到一個自己的 `i32`，只拿來說寫了多少，不比 slice 長 |
| `current.rs` | `get_vertex_attrib_offset` | I2，A2：說只放得下一個。寫回來的位址只當數字看（A4） |
| `current.rs` | `get_shader_precision_format` | I2；最多寫兩個和一個數字，沒有 `RobustANGLE` 版，個數和參數無關（`libANGLE/Context.cpp` 的 `Context::getShaderPrecisionFormat`） |
| `current.rs` | `read_pixels` | I2、I5，A2；綁了緩衝區時照 A5，不寫到 slice。讀到幾欄、幾列寫到自己的兩個 `i32`；framebuffer 外面的不寫，所以 slice 原本是什麼就是什麼 |
| `current.rs` | `read_pixels_to_buffer` | I2，A5；位址沒有 provenance，是緩衝區裡的距離。先問有沒有綁緩衝區，沒有就不叫，免得 ANGLE 把距離當成位址去寫 |
| `current.rs` | `get_program_parameter`、`get_shader_parameter`、`get_query_parameter` | I2，A2：說只放得下一個 |
| `current.rs` | `get_program_info_log`、`get_shader_info_log`、`get_translated_shader_source` | I2；ANGLE 最多寫 `size` 個位元組，連同 NUL（`libANGLE/Program.cpp` 的 `InfoLog::getLog`、`libANGLE/Shader.cpp` 的 `GetSourceImpl`），緩衝區剛好那麼長；之後自己找 NUL，不看它說寫了多少 |
| `current.rs` | `renderer`、`vendor`、`extensions`（`string`） | I2，A8；在 context 還借著時複製出來 |
| `current.rs` | `request_extension` | I2，A3；名字以 NUL 結尾 |
| `current.rs` | `vertex_attrib_pointer`、`vertex_attrib_i_pointer` | I2、I6，A4；位址沒有 provenance，只是數字 |

## 加函式時

1. **它收位址嗎？** 收的話：讀還是寫、最多幾個位元組、誰決定（A2 有沒有 `RobustANGLE` 版）、呼叫完還留不留著（A3）、綁了哪個緩衝區時變成距離（A5）。
2. **它給位址嗎？**（`glMapBufferRange`）不能直接給出去：在同一個函式裡用完（`get_buffer_sub_data`），或者什麼時候失效、給錯會怎樣，都由型別守住。
3. **它寫幾個數字是參數決定的嗎？**（`glGet*v`）只用 `RobustANGLE` 版。
4. 更新上面的表。

## 升級時

換 `mangle.txt` 之前：

1. 對著新的分支重看「相信 ANGLE 的」每一條，特別是 A4 的屬性還在不在、預設是什麼，和 A10 的條件。
2. 跑 `cargo test -p gl_angle`，三個平台都要過。
3. 新的 `unsafe` 或改了論證：更新這份的表。

測試守不住、要人看的：A3（留著位址的話，要碰巧才看得到）；A10 在沒有的顯示卡上；A15 的 retain（呼叫者一直留著那個 event，少了看不出來）；immediate context 沒有打開排隊就同時被兩條 thread 用（要碰巧才看得到）。
