# `media_platform` 的 soundness

這份文件說明 `media_platform` 為什麼是 safe 的：要保證什麼、相信系統什麼、每一處 `unsafe` 靠什麼成立，以及系統換版本時要重看什麼。API 見 `README.md`。

## 要保證的

**用這個 crate 的 safe 程式，不管怎麼用、不管封包裡是什麼，都不會造成 undefined behavior，只要系統守住下面「相信系統的」那幾條。**

系統的解碼器自己的記憶體錯誤（解析壞資料時越界）不在這個保證裡，也沒有辦法在這一層擋：解碼在 renderer 裡做，靠 renderer 的 sandbox 關住。用顯示卡解的（Windows 的 `D3d11H264Decoder`）在 GPU process 裡做，靠它的 sandbox；驅動的錯誤也不在保證裡。

封包、`AacFormat` 裡的每一個數字，和系統說的畫面大小、給的 texture 是什麼樣子，都當成不可信的。

## 相信系統的（macOS）

系統的版本不是我們決定的，也沒有原始碼，所以列的是介面的說明寫的，和量到的。量的都在 macOS 26（M4）上。

| | 假設 | 為什麼相信 |
| --- | --- | --- |
| A1 | `AudioCodecs.component` 裡 `library.rs` 那三個名字的函式，型別是 `AudioComponentFactoryFunction`；它們給的 instance 開頭是 `AudioComponentPlugInInterface`；`Lookup` 給的函式，型別是 `AudioCodec.h` 對那個 selector 寫的 | 同一個 bundle 的 `Info.plist` 把它們列為 `factoryFunction`，系統照同一個型別叫它們；`AudioComponent.h`、`AudioCodec.h` 是公開的，第三方的解碼器也照它們寫 |
| A2 | `Open` 失敗的 instance 自己放掉記憶體；`Close` 放掉開好的，之後不能再碰 | Apple 給寫元件的人的 AudioUnitSDK 這樣做（`ComponentBase.cpp` 的 `AP_Open` 失敗時 `delete`，`AP_Close` 解構之後 `free`）；系統的解碼器是不是同一份程式不知道。所以 `Open` 失敗時這裡不再碰它：猜錯的話是漏掉一塊記憶體，不是放掉兩次 |
| A3 | 一個 instance 可以在不同的 thread 之間換手，只要不同時用；不同的 instance 可以同時用 | Core Audio 的每一個使用者都這樣用（`AudioConverter` 不限定 thread）；`they_are_used_on_any_thread` 跑過 |
| A4 | `Initialize` 只在呼叫中讀兩個 `AudioStreamBasicDescription` 和 cookie，不超過給的長度 | `AudioCodec.h` |
| A5 | `AppendInputData` 在呼叫中把封包複製走，只讀不寫，不超過說的長度 | `AudioCodec.h` 說它把資料放進解碼器自己的 input buffer、參數是 const pointer；在 Guard Malloc 底下約 50 萬個改壞的封包沒有讀過頭 |
| A6 | `ProduceOutputPackets` 最多寫「那一種的一個封包有幾個 frame（1,024 或 2,048）× cookie 說的聲道數」個 `float`。**它不看我們說空間有多大，也不看我們要幾個 frame** | 量的：兩個都說小了照樣寫那麼多。所以永遠給最多會用到的（下面 I1）。約 140 萬個改壞的封包，沒有寫到那以外；單元測試 `nothing_is_written_but_what_was_said` 每次都看 |

## 我們守的（macOS）

| | 不變式 | 怎麼守 |
| --- | --- | --- |
| I1 | 解碼的空間一定夠：2,048 個 frame × 8 個聲道的 `f32` | `room` 是固定長度的陣列，不隨設定變；`AacFormat::frames` 最多 2,048，`channels` 最多 8，都是 `match` 出來的，不是檔案的數字 |
| I2 | cookie 說的聲道數就是我們以為的 | 只有 `cookie` 組它，由 `AacFormat` 來；沒有檔案的 bytes 會到系統那裡，除了封包 |
| I3 | 讀的都寫過 | `room` 一開始全是 0，任何 bit 都是合法的 `f32`；系統說的 frame 數超過該有的就當成壞封包 |
| I4 | 沒有開好、設定好的解碼器不會拿去解碼，也不會漏放 | `Codec::open` 開好才包成 `Codec`；`Initialize` 失敗時由 `Codec` 的 `Drop` 放掉；`AacDecoder` 只在全部成功之後才有 |
| I5 | 同一個解碼器不會同時用 | `Codec` 是 `Send`、不是 `Sync`，每個呼叫系統的方法都要 `&mut self` |
| I6 | 函式指標一直有效 | `dlopen` 之後從不 `dlclose` |

## 每一處 `unsafe`（macOS）

`src/macos/` 底下的。

| 檔案 | 在哪裡 | 為什麼成立 |
| --- | --- | --- |
| `library.rs` | `Library::open` 的 `dlopen`、`dlsym` | 路徑和名字是字串常數；載入的是系統的檔案，只有系統改得動（在唯讀的系統磁區）；null 的 handle 不拿去 `dlsym` |
| `library.rs` | `transmute` 成 `Factory` | A1；null 先檢查 |
| `decoder.rs` | `unsafe impl Send for Codec` | A3、I5 |
| `decoder.rs` | `Codec::open` | A1、A2；null 先檢查。`Open` 的第二個參數是登記過的 instance，這裡沒有，給 null：AudioUnitSDK 的只把它存起來；三種都開得成、解得對 |
| `decoder.rs` | `Codec::method`、`AacDecoder::new` 的 `transmute` | A1；selector 是標頭檔的常數。都是 `Option` 包著的函式指標，null 就是 `None` |
| `decoder.rs` | `Codec::drop` | A2、I4：只有開好的，只叫一次 |
| `decoder.rs` | `initialize` | A4 |
| `decoder.rs` | `append` | A5。介面要的是 `*mut`，給的是 `&[u8]` 的指標：說明說只讀 |
| `decoder.rs` | `produce` | A6、I1、I3；`&mut self.room` 只有我們有 |
| `decoder.rs` | `reset` | 設定好的解碼器（I4） |

## 相信系統的（Windows）

介面都是公開的（Windows SDK 的 `mfapi.h`、`mftransform.h`、`mfobjects.h`，用顯示卡解的還有 `d3d11_4.h`、`d3d12.h`、`dxgi1_4.h`），由 `windows` crate 綁定。量的都在 Windows 11（build 26300）上。

| | 假設 | 為什麼相信 |
| --- | --- | --- |
| W1 | `library.rs` 查的函式的型別是標頭檔寫的；說成功時，給的是 null 或要的那種 COM 物件，多一個引用是我們的 | 前三個是公開的 API；`DllGetClassObject` 是 COM 規定每個元件都要有的，系統自己也這樣叫它 |
| W2 | 物件記著自己的引用數：`ProcessInput`、`AddBuffer`、`SetInputType` 要留著給它的東西時自己加 | COM 的規則 |
| W3 | 解碼器和它用的 sample、buffer 可以在不同的 thread 之間換手，只要不同時用；不同的解碼器可以同時用 | Media Foundation 說 MFT 的呼叫者要自己排隊，沒有說要在哪一條 thread；它們不經過 COM 的 apartment（直接向 DLL 要，沒有 marshal）。`they_are_used_on_any_thread` 跑過 |
| W4 | `MFCreateMemoryBuffer(len)` 的 buffer，`Lock` 到 `Unlock` 之間給的指標有 `len` 個 byte 可以讀寫，記憶體不會搬走 | `IMFMediaBuffer::Lock` 的說明 |
| W5 | `ProcessOutput` 不寫到 buffer 的大小以外，回來之後不再碰它 | 它知道 buffer 多大（`GetMaxLength`）：給得比它要的少一個 byte 時，量到的是什麼都不寫、說還沒有東西。有餘的時候只寫說的那一段，HE-AAC 的另外在 buffer 的最後一個 byte 寫一個 0；單元測試 `nothing_is_written_but_what_is_said` 每次都看，封包多半是改壞的。H.264 的只寫一張畫面那麼多（它要的空間比那多三分之一），給得比一張畫面少一個 byte 時也什麼都不寫，由 `nothing_is_written_but_the_picture`、`nothing_is_written_where_there_is_no_room` 看；它用好幾條 thread 解，回來之後畫面不再變，由 `a_picture_may_be_kept` 看 |
| W6 | `ProcessInput` 不寫封包，也不讀過 `SetCurrentLength` 說的長度 | `IMFTransform::ProcessInput` 的說明：輸入的 sample 不能改 |
| W7 | `ID3D11Device`、`ID3D12Device` 和它們的 fence 可以在任何 thread 同時用；D3D11 的 context 在 `SetMultithreadProtected(true)` 之後也是，`Enter` 到 `Leave` 之間不會有別人的呼叫插進來 | Direct3D 的說明；給 Media Foundation 用的 device 一定要這樣設，它的解碼器自己就在別的 thread 上用。`device()` 把同一個 device 給 ANGLE 畫 WebGL，靠的也是這個（`gl_angle` 的 `soundness.md`） |
| W8 | D3D11 照叫它的順序做，做的時候自己留著用到的 texture：還沒做完就放掉我們的引用是可以的 | Direct3D 11 的說明。D3D12 不是這樣，所以複製都在 D3D11 這一邊做 |
| W9 | 交給 `SetEventOnCompletion` 的 event，系統自己留一個引用 | 說明沒有明寫，照 kernel 的物件都是這樣來想的【推論】。只有 device 壞了、不等了的時候才會先關掉；猜錯的話，最多是同一個 process 裡別的 event 被多叫醒一次，不會動到記憶體 |
| W10 | `OpenSharedHandle` 打開的 texture 自己留著那塊記憶體：handle 和 D3D11 那一邊的都放掉之後還在 | COM 的規則：打開的是另一個物件，有自己的引用。`a_picture_that_is_kept_stays_as_it_is` 在解碼器放掉之後讀過 |

## 我們守的（Windows）

| | 不變式 | 怎麼守 |
| --- | --- | --- |
| J1 | 解碼的空間夠大、只有解碼器和我們有 | `Room::new` 照它要的（`cbSize`）給，AAC 的至少 65,536 個 byte（8 個聲道 × 2,048 個 frame 的 `f32`），要超過 16 倍的當成打不開；H.264 的超過說好最多幾個 pixel 的也是。`sample`、`buffer` 不交給別人。交出去的 `VideoFrame` 帶著自己的 `Room`，解碼器先換到另一個（`take_room`） |
| J2 | 讀的都寫過 | `Room::new` 先整塊填 0；讀的長度不超過它的大小，不管解碼器說多少 |
| J3 | 沒有檔案的 bytes 會到系統那裡，除了封包 | AAC 的設定由 `AacFormat` 組（`input_type`），聲道的排法只有 1 到 6，取樣率只有標準的 12 個；H.264 的只有大小 |
| J4 | AAC 的封包不超過 8,192 個 byte，不是空的 | `send_packet` 先擋。規格裡 6 個聲道最多 4,608 個；更長的不交給系統，它不一定處理得完 |
| J5 | 同一個解碼器不會同時用 | `Transform` 是 `Send`、不是 `Sync`，用到它的都從 `AacDecoder`、`H264Decoder`、`D3d11H264Decoder` 的 `&mut self` 來 |
| J6 | 函式指標一直有效 | `LoadLibraryExW` 之後從不 `FreeLibrary` |
| J7 | `VideoFrame` 的 bytes 都在、不會變、放掉之後沒有人再讀 | `new` 先看寬高是 16 的倍數，一張的大小不超過 `Room` 的大小、也不超過系統說寫了多少；`Lock` 一直到 `drop` 才 `Unlock`，`planes` 借的是 `&self`；`Unlock` 之後 `Room` 才還給別張用 |
| J8 | 只從解碼器給的 texture 複製真的有的那一張 | `copy_layer` 照 `GetDesc` 檢查：是 NV12、一個 mip、一個 sample、有那一層、不比畫面小、不超過說好最多幾個 pixel 的；我們的那張和它一樣大、一樣的格式。解碼器的 sample 留到複製完才還它（`copying`） |
| J9 | 交出去的畫面（`D3d11Picture`）已經寫完，還有人拿著時不會被蓋掉 | 只有 `UnfinishedPicture::wait` 給得出它，等到 fence 才給；`Texture` 由它拿著，`drop` 時才還給 `FreeTextures`。沒有等就丟掉的，下一次複製排在後面（W8） |
| J10 | 解碼的 device 和畫畫面的在同一張顯示卡上 | `D3d11Device` 照 `beside` 的 LUID 找，`Copier::new` 再比一次 |
| J11 | 顯示卡還在做的時候，解碼器不會拿到下一包，也不會被放掉 | `send`、`finish` 先等到 `copying` 是空的；`Drop` 先收完、等完。這不是為了記憶體（W8 已經夠了），是驅動出錯會讓整台電腦的影片引擎停住 |

## 每一處 `unsafe`（Windows）

`src/windows/` 底下的。只是讀寫一個值的 COM 呼叫（`SetGUID`、`GetUINT32`、`SetCurrentLength`、`GetOutputStreamInfo`……）靠 W2 和物件還在，不一一列。

| 檔案 | 在哪裡 | 為什麼成立 |
| --- | --- | --- |
| `library.rs` | `dll` | 名字是字串常數，只在 System32 裡找；那裡只有系統和管理員改得動 |
| `library.rs` | `made`，和叫它的地方（`d3d11.rs` 也有） | W1；null 先檢查 |
| `library.rs` | `find` 的 `GetProcAddress`，`class_object`、`Library::open` 的 `transmute`（`d3d11.rs` 的 `D3d11Device::with` 也是） | W1、J6；沒有的是 `None` |
| `library.rs` | `decoder` 的 `CreateInstance` | W1；型別由要的介面決定（`IID`），不是我們說的 |
| `library.rs` | `sample` 的 `AddBuffer` | W2 |
| `transform.rs` | `unsafe impl Send for Room`、`unsafe impl Send for Transform` | W3、J1、J5 |
| `transform.rs` | `locked`，和叫它的 `Room::new`、`fill` | W4；放不下的不寫；回來之前就 `Unlock` |
| `transform.rs` | `set_output`、`room`、`Transform::open`、`tell` | W2；訊息都是沒有帶東西的那幾種 |
| `transform.rs` | `send` 的 `ProcessInput` | W2、W6；給了之後不再碰那個 sample |
| `transform.rs` | `make_next` 的 `ProcessOutput`，和叫它的 `receive`、`receive_its_own` | W5、J1；`pSample` 和 `pEvents` 用 `ManuallyDrop` 包著，回來之後各放一次。它自己是 `unsafe fn`：給的 sample 不能有別人拿著，`receive` 給的只有 `Room` 有；`receive_its_own` 不給，先問過解碼器自己有 |
| `aac_decoder.rs` | `read` | W4、W5、J1、J2；複製出來之後才 `Unlock` |
| `aac_decoder.rs` | `input_type`、`Samples::shape` | W2 |
| `h264_decoder.rs` | `unsafe impl Send for VideoFrame`、`Sync` | J7；`Unlock` 在哪一條 thread 都可以（W3），`&self` 只讀記憶體，不叫系統 |
| `h264_decoder.rs` | `VideoFrame::new`、`planes`、`drop` | W4、W5、J2、J7；中途不成的也由 `drop` 來 `Unlock` |
| `h264_decoder.rs` | `input_type`、`set_up`、`Shape::of`、`Pictures::shape` | W2 |
| `d3d11.rs` | `D3d11Device::with` 的 `CreateDXGIFactory1`、`EnumAdapterByLuid`、`D3D11CreateDevice`、`MFStartup` | W1；level 的陣列和它的長度一起給，沒有給的陣列長度是 0。`MFStartup` 從不 `MFShutdown`，到 process 結束 |
| `d3d11.rs` | `manager` 的 `MFCreateDXGIDeviceManager`、`ResetDevice` | W1、W2 |
| `d3d11.rs` | `wait_for`：`CreateEventW`、`SetEventOnCompletion`、`WaitForSingleObject` | W7、W9；event 由 `OwnedHandle` 關，只關一次 |
| `d3d11.rs` | `Texture::new`：`CreateTexture2D`、`CreateSharedHandle`、`OpenSharedHandle` | `desc` 是我們填的，大小在 J8 看過；W10；handle 由 `OwnedHandle` 關 |
| `d3d11.rs` | `Copier::new` 的 `CreateFence`，`copy` 讀 sample 和 `GetResource` | W1、W2；型別由要的介面決定 |
| `d3d11.rs` | `copy_layer` 的 `Enter` 到 `Leave` | W7、W8、J8；中間沒有提早離開的路 |
| `d3d11_h264_decoder.rs` | `set_up` 的 `MFT_MESSAGE_SET_D3D_MANAGER` | 帶的是 manager 的位址，解碼器自己加引用（W2）；我們的那一個和解碼器一起放 |

## 換了系統版本時

新的大版本出來時，在上面跑 `cargo test -p media_platform` 和 `cargo test -p shell --test it renderer_sandbox`：

- `the_decoders_are_there` 失敗：檔案搬了或函式換名字了。macOS 看 `/System/Library/Components/AudioCodecs.component/Contents/Info.plist` 裡 `adec` 的 `factoryFunction`；Windows 看登錄檔的 `HKLM\SOFTWARE\Classes\CLSID\{32d186a7-218f-4c75-8876-dd77273a8999}\InprocServer32`（AAC）和 `{62CE7E72-4C71-4D20-B15D-452831A87D9D}`（H.264）。
- `nothing_is_written_but_what_was_said`（macOS）失敗：A6 不成立，不能再用這個做法。
- `nothing_is_written_but_what_is_said`、`nothing_is_written_but_the_picture`、`nothing_is_written_where_there_is_no_room`（Windows）失敗：看多寫的在哪裡。在 buffer 裡面還是安全的（W5），寫到外面測試看不到。

測試守不住、要人看的：A2、A3、W3、W7 到 W9，和 W5 的「寫到外面」（工具看不到系統那一側）。用顯示卡解的，照 `docs/testing.md` 手動跑。
