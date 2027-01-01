# raster 的函式庫缺什麼

`raster` 用 vello_cpu（我們的 fork，https://github.com/wusyong/vello 的 `machopo` 分支，緊跟上游的 main）把 display list 畫成像素；同一份 playback 也能把它算成給 GPU 的形狀（同一個 fork 的 `vello_gpu`，`gpu.rs` 的 `TileRecorder`；有顯示卡時網頁的 tile 這樣畫）。這份列出 Vello（和它底下的 kurbo、glifo）沒有、做得不一樣或做錯，而 machopo 的 display list 用得到的每一項：補在 playback 裡、使用者看不出來的也列。只放**目前仍然成立**的：上游補上、machopo 拿掉補的程式時，刪掉那一列。使用者看得到的結果在 `docs/limitations.md` 的「Paint 和 raster」各有一句，指回這裡。

規則：

- **補的地方，註解以 `vello:` 開頭**，寫缺什麼或哪裡錯，有上游的 issue 就寫上（`grep -n "vello:" crates/raster/src` 列得出全部）。註解不引用這份文件；方向是這份指向程式。
- **Vello 碰到會 panic 或畫錯、而且有 API 可以直接呼叫的缺口，各配一個「上游還缺」的測試**（`vello_backend.rs` 的 `upstream_*`）：直接把那個東西交給 Vello，斷言它現在的行為。升級 Vello 時測試失敗，就表示上游改了，下表寫著可以拿掉哪一段。
- **API 根本不存在的缺口測不了**：升級 Vello 時逐列對一次下面第一張表。
- **加新的繪圖功能前先看這份**：Vello 有沒有；沒有的話看現在同類的東西怎麼補。
- 要回報上游的，先在本地寫好草稿給人審，不直接開 issue 或 PR。

上游的狀態是 2026-12-21 對照 `linebender/vello` 的 main 查的。

## 補在 playback 裡的

使用者看不出來；代價是速度，只在用到的頁面上。「補在哪」是 `crates/raster/src/vello_backend.rs` 裡的函式。

| 缺的 | 上游的狀態 | machopo 哪裡用到 | 補在哪、怎麼補 | 「上游還缺」的測試 | 什麼時候可以拿掉 |
| --- | --- | --- | --- | --- | --- |
| paint 上的 blur（Skia 的 mask filter） | 沒有；只有模糊的圓角矩形 | canvas 的陰影、`DrawShadow` 以外模糊的形狀 | `draw_blurred`：不模糊地畫在一個有 blur 的 layer 上 | 沒有 | 不會拿掉 |
| 模糊的圓角矩形：四個角各自的橢圓半徑、中間挖洞 | 只有一個圓形的半徑。`linebender/vello#1245` 開著 | `box-shadow`（`DrawShadow`：四個角各自的半徑；inset 和不畫在盒子底下的陰影要挖洞） | `draw_shadow`：四個角相同、是圓的、不挖洞時用 Vello 的；其他的把形狀畫在有 blur 的 layer 上 | 沒有 | 上游支援每個角的半徑（挖洞的還是要自己來） |
| path 的聯集 | kurbo 和 Vello 都沒有布林運算 | `ClipPaths`（好幾條 path 合起來當 clip） | `keep_in_paths`：後面的東西畫在一個圖層上，收尾時疊一個 `DestIn` 的圖層（每條 path 填白色），把都不在裡面的去掉 | 沒有 | 不會拿掉（除非 kurbo 有布林運算） |
| 圖案：圖塊是 display list 或漸層、圖塊之間有間隔、某一軸只畫一塊 | 圖片的 paint 只有 `Extend`（pad、repeat、reflect） | `PaintShader::Tiled`：背景圖的 `background-repeat: space`、`no-repeat`，SVG 圖片當背景，`border-image` 要重複的那幾塊，canvas 的 pattern | `tiled`：圖塊（連同間隔）先畫成一張圖（`Context::cell`）；只畫一塊的那一軸用 clip 切。用 GPU 畫時那張圖由 GPU process 畫一次、留著重複用；用 CPU 畫時每個 raster tile 都重畫一次整個圖塊，圖塊很大時慢。所以一塊就蓋滿的背景不當成重複的（`paint` 的 `layer_paint`），display list 只畫一塊時也不先畫成圖，切到那個形狀裡直接重播（`draw_record_once`）；有邊框的盒子，不透明的實線邊框底下不畫圖，也就只有一塊；漸層要重複到看得到的邊框底下（半透明、虛線）時還是走這裡 | 沒有 | 不會拿掉 |
| mipmap | 沒有；縮小超過一半時只取四個像素。`linebender/vello#1289` 開著 | `<img>` 和背景圖縮小（`FilterQuality::Medium`、`High`） | `VelloCache::image_at`、`shrunk`：圖片的快取裡照 cc 的規則取一層預先縮好的（面積平均），第一次用到時才做 | 沒有 | 上游的圖片取樣支援 mipmap |
| 結尾硬切的漸層，超過終點的顏色 | **bug**：最後兩個色標都在 offset 1、顏色不同時，超過終點的地方用兩個裡的第一個。還沒回報 | `linear-gradient(blue 0% 50px, green 50px)` 這類結尾硬切、漸層線比盒子短的 | `gradient`：這種漸層拉長一倍、色標的 offset 減半（只做不重複的 linear 和 radial） | `upstream_pads_a_gradient_past_a_hard_stop_with_the_color_before_it` | 上游修好 |
| 場景的 blend mode 只看得到場景裡的東西 | 設計如此：render 到已經有內容的像素上時，blend mode 不和那些像素混 | canvas：每次 flush 畫在已有的 bitmap 上 | `Canvas` 的 `seed`、`render`：先把 bitmap 當成場景的第一樣東西畫進去；`putImageData` 之前先 render 一次 | 沒有 | 不會拿掉 |
| context 外面的 glyph 和裡面的一樣貴 | Vello 先把 glyph 的外框線攤平，才知道它在外面 | 一段文字碰到的每個 tile 都收到整段 | `draw_glyphs`：離 tile 太遠、碰不到它的 glyph 不交給 Vello | 沒有 | 上游先用範圍濾掉 |
| 會清掉原本東西的六種 blend mode（`clear`、`copy`、`source-in`、`source-out`、`destination-in`、`destination-atop`）直接用在一個形狀上，只有給 GPU 的那一半 | `vello_gpu` 的 `Scene` 會 panic；用在圖層上可以 | 網頁的 tile 只用在圖層上，直接用的只有 canvas，它由 CPU 畫，或由 GPU process 畫時拆成圖層和別的模式（`gpu_canvas.rs`） | `draws_destructively`：碰到的那個 tile 由 CPU 畫 | `upstream_a_gpus_scene_panics_at_a_draw_that_takes_away` | 上游支援 |
| glyph 畫在哪就是哪 | 設計如此（Skia 的 glyph 快取把位置對齊） | 測試頁和參考頁同一段文字的位置差了浮點數的誤差時，邊緣的像素差 1 | `draw_glyphs`：matrix 只有縮放和位移時，每個 glyph 的原點沿著行對齊到四分之一個 device pixel、垂直方向對齊到整數 | 沒有 | 不會拿掉 |

## 沒有補的

使用者看得到，或 script、測試讀得到。

| 差在哪 | 上游的狀態 | 看得出來嗎 | 之後怎麼處理 |
| --- | --- | --- | --- |
| 文字沒有 gamma 和對比的調整 | `linebender/vello#1694` 開著 | **看得出來**：字比較細、淡，深色背景上的淺色字最明顯 | 接受：這是做法的差異，不是畫錯；上游做了就跟著有 |
| 漸層沒有 dithering | `linebender/vello#856` 開著 | 大面積、顏色相近的漸層可能有色帶 | 接受，有頁面碰到再看 |
| filter 伸到 context 外面 2,048 個 device pixel 為止（好幾個 filter 一個接一個、一層包一層時合起來算） | 我們自己設的上限（`vello_filter` 的 `MOST_REACH`）：Vello 照 filter 伸得到的範圍配置 layer 的像素，頁面要多大就多大，邊長超過 65,535 時 panic | 最大的一個模糊（sigma 532）剛好在裡面。`drop-shadow()` 的陰影離原來的東西更遠時不畫（把東西推到畫面外、只留陰影的寫法，canvas 的陰影也是）；好幾個很大的模糊疊在一起時後面的比較不模糊 | 有頁面碰到時改成照面積算：只往一個方向伸得很遠的，像素其實不多 |
| 線寬遠大於線段長度時，bevel 接合的內側多畫一塊 | kurbo 的 stroker。還沒回報 | 很少見（WPT 的 `2d.line.cross`：線寬 200、兩段各 10） | 回報上游 |
| 8-bit 的混色用整數算，捨入和 Skia 不同 | 設計如此（f32 的管線準，但每個 tile 慢三到八成，不用） | 看不出來；`getImageData` 讀得到差 1（半透明的顏色疊兩次、漸層中間的顏色） | 接受 |
| 同一塊內容切成 tile 畫和整塊畫，邊緣和模糊的範圍最多差 1 | 設計如此：覆蓋率用浮點數算，從不同的原點算捨入不同 | 看不出來；scale 是 1 的形狀、文字和一般的陰影（四個角的半徑相同、不挖洞）逐位相同 | 接受 |
| 邊長超過 65,535 的像素不畫 | context 的邊長是 `u16` | tile 不會這麼大；這麼大的 canvas 畫不出東西（記一筆 log） | 需要時分塊畫 |
| 沒有外框線的 COLR glyph 沒有 ink bounds | 和 Vello 無關：`text` 的 `GlyphInk` 只量外框線和點陣圖 | `measureText` 的 `actualBoundingBox*` 對這種 glyph 是 0；頁面上的文字只算 text box，glyph 畫到 text box 外的部分在別的 tile 裡被切掉 | 需要時照 COLR 的 clip box 或 paint 的範圍量 |
| release 沒有整數溢位的檢查 | Vello 裡的溢位在 release 算出錯的值繼續跑，不 panic，接不到 | 已知的右邊界 clip 溢位已在 fork 修掉；其他的不知道 | 只對 Vello 的 crate 打開溢位檢查：慢多少還沒量 |

## 只在速度上看得出來的

- **CPU 畫的沒有 glyph 的快取**（GPU 畫的有）：每個 glyph 每次都從外框線畫。Vello 的 atlas 快取（上游標成實驗性）試過、沒有開：改視窗大小時每個 tile 快一成半到兩成半、捲動時快不到一成，但同一個 glyph 畫進 atlas 的不同位置，邊緣的像素可以差 1，而每個 raster thread 有自己的 atlas，測試頁和參考頁的同一段文字就對不上（WPT 的 reftest 隨機失敗）。要再試的話：上游的預設（頁面 4096、保留 64 次 render）在一個 tile render 一次時比不開還慢；頁面大小可以設（`RenderSettings` 的 `glyph_atlas_config`），保留多久還不行（我們的 fork 只在 `vello_gpu` 加了設定）。
- **x86 的速度**：上游說 x86 還有改進的空間。
- **畫到旁邊的**（上面第一張表裡的圖塊）每個 tile 都配置新的 context 和 pixmap。
