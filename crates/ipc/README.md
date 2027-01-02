# ipc

對應 Chromium 的 `ipc/` 和 `mojo/`：machopo 的各個 process 之間共用的東西，和它們之間的通道。Browser 和每個 renderer process 之間的控制通道就是它（`protocol` 的 `control_channel` 定兩端各有哪些目的地，`browser` 和 `renderer` 接上）。裡面有：每個 process 都讀同一個的時鐘 `TimeTicks`、data pipe（`data_pipe`，同一個 process 裡的和過通道的）、channel 的核心（`core`）、訊息的值怎麼變成位元組（`codec`）、把它們組起來的端點和 IO thread 的迴圈（`endpoint`）、過通道時不複製的位元組（`shared_buffer`）、跟著訊息過去的檔案（`file`）、跟著訊息過去的通道的一端（`channel_end`）、留在送的一端、收的一端要時才拉的位元組（`getter`）、一個對端經過這一端送給另一個對端的位元組（`relay_bytes`）、同一個 process 裡的平台（`local`，測試和 fuzz 用）、三個作業系統的平台層（`platform`）。

`unsafe` 只放在這裡和 `bindings`（`python3 scripts/sanity.py unsafe` 檢查）：這裡的是作業系統的 API，和對共用記憶體的複製。

## `TimeTicks`、`LiveTicks`

作業系統的單調時鐘的讀數（Chromium 的 `base::TimeTicks`）。Rust 的 `Instant` 讀不出原始值，不能跨 process；`TimeTicks` 可以序列化，不同 process 讀到的時間可以互相比較。它不從特定的時刻算起（多半是開機），只有兩個讀數的差有意義；DevTools 的 `MonotonicTime` 是它換成秒（`as_secs_f64`）。

```rust
let start = ipc::TimeTicks::now();
// ...
let took = ipc::TimeTicks::now().saturating_since(start);
```

- Linux、macOS：`rustix` 的 `clock_gettime(CLOCK_MONOTONIC)`，安全的 API。macOS 上它算進睡眠的時間（Rust 的 `Instant` 用的 `CLOCK_UPTIME_RAW` 不算），兩者不要混著減。
- Windows：`QueryPerformanceCounter`，頻率開機時就固定，第一次讀時記下來。它也算進睡眠的時間（Rust 的 `Instant` 用的就是它）。
- `performance.now()` 等網頁看得到的時鐘照舊用 `Instant`（renderer 的 `Clock`）；`TimeTicks` 給要跨 process 對齊的時間：載入的時間（`protocol::network::LoadTiming`）和 DevTools 的事件。

`LiveTicks` 是機器睡著時不走的時鐘（Chromium 的 `base::LiveTicks`），和算睡眠的那一個比，就知道兩個讀數之間機器睡了多久（GPU process 的 watchdog 這樣用）。只在一個 process 裡用，不序列化。

- Linux、macOS：包著 `Instant`（`CLOCK_MONOTONIC` 和 `CLOCK_UPTIME_RAW`，都不算睡眠）。
- Windows：`QueryUnbiasedInterruptTimePrecise`，100 ns 一個單位。不用 `QueryUnbiasedInterruptTime`：它只在系統計時器的 tick（預設 15.6 ms）才前進。

## `data_pipe`

一條單向的 byte 管道（Mojo 的 data pipe，`CreateDataPipe`）：`Producer` 寫、`Consumer` 讀，寫了還沒讀的最多是容量那麼多。回應的 body 從 network service 經過它到用它的地方。

```rust
let (mut producer, mut consumer) = ipc::data_pipe::create(512 * 1024);
// network service（tokio）：滿了就等，consumer 不在了回 `Closed`。
producer.write(chunk).await?;
drop(producer); // 結尾
// 讀的一側：不等待，沒有資料時回 `Empty`。
consumer.watch(move || post_task(Task::BodyReadable));
match consumer.read(64 * 1024) {
    Read::Data(bytes) => { /* 照寫進來的順序 */ }
    Read::Empty => { /* 等 watch 的通知 */ }
    Read::Done => { /* 讀完了，producer 也不在了 */ }
}
```

- **上限照 byte 嚴格守住**：一段比剩下的空間大時，先放進放得下的（`Bytes::split_to`，不複製），其餘的等讀走再放；容量至少 1。
- **寫是 async、讀不等待**：寫的一側在 network service 的 tokio 上，背壓就是 `write` 在那裡等；讀的一側是有自己的 event loop 的 thread（renderer 的 main thread），不放 executor：`read` 回現在有的，`watch` 給的 callback 在管道變成可讀時被呼叫一次（Mojo 的 `SimpleWatcher`），由它排一個 task 來讀。
- **`watch` 什麼時候呼叫**：開始 watch 時已經可讀（有資料、或 producer 已經不在）就當場呼叫；之後每次 `read` 回 `Empty`，下一次寫或 producer 的結束呼叫一次（在 producer 的 thread 上）。讀到 `Empty` 或 `Done` 才要求下一次通知，讀了自己那一份就停的 task 要自己排下一個。callback 在放開鎖之後呼叫。
- **兩端的結束**：`Producer` drop 是結尾，consumer 讀完剩下的才是 `Done`；`Consumer` drop 時沒讀的丟掉，producer 的 `write`（等著的也是）回 `Closed`。
- **不等的寫**：`Producer::try_write` 整段寫進去或完全不寫（`Full`、`Closed`），不等。給知道有空間的寫的一端用（今天是測試一次把管道寫好）；跨 process 的管道收的那一側不經過它，讀的一方直接讀 ring（下面的「跨 process 的管道」）。
- **讀進呼叫的人的 buffer**：`Consumer::read_into(&mut vec, max)` 把最多 `max` 個接在 `vec` 後面（Mojo 的 `ReadData`），回 `ReadInto::Data(n)`、`Empty`、`Done`；`vec` 長不了那麼多時回錯誤、什麼都不讀。背後是 ring 的管道直接從 ring 複製到那裡，`read` 則先複製成一段自己的 `Bytes`；單一 process 的管道兩種一樣（`read` 不複製，`read_into` 接上去那一次）。要整個 body 的讀者（renderer 收齊 body 的 `body_collector`）用它，少一次複製。
- **`Consumer` 放在訊息裡就跟著訊息過通道**（Mojo 的訊息裡的 handle）：`Consumer` 能序列化，但只有這個 crate 的 `codec` 做得完。序列化時它把管道從值裡取走（留下的值讀起來是已經結束的管道，drop 不關任何東西）；同一個值序列化第二次是錯誤。別的格式（JSON、純 postcard）序列化它會被拒絕，管道還給那個值；反過來也只有從 `ipc` 的訊息裡讀得出來。做法是一個保留的名字（`$ipc::data_pipe::Consumer`）讓 codec 認出它，管道本身在那一次呼叫裡經過一個 thread-local 交到 codec 手上（serde 的資料模型裡放不了一條管道）；別的型別用了那個名字拿不到管道。`Consumer::capacity()` 是它的容量。
- **讀了多少的掛勾**：`Consumer::observe` 給一個 `ReadObserver`，之後每次讀到資料、讀到結尾都告訴它，`Consumer` drop 時它跟著 drop。跨 process 的管道收的那一側用它回報和取消；單一 process 時不掛。
- **跟著管道走的東西**：`Consumer::keep` 給一個值，管道到哪裡它就到哪裡（放進訊息、由 `endpoint` 餵給對方時也是），管道結束時（讀到結尾、或之前就被放掉）最後才放掉它，在 `ReadObserver` 之後。把管道交出去的一方用它知道「這條用完了」，不必參與讀；`ReadObserver` 已經是拉取用的那一種的回報，不能兼做這件事。它可能在某條通道的鎖底下被放掉（`endpoint` 在那裡放掉餵完的來源），所以它的 drop 不能拿通道的鎖。再給一次會換掉前一個。
- **整段已經在的位元組的管道**（`relay_bytes::Pended::open` 用，只在這個 crate 裡建）：拿著一個 `SharedBuffer`，每次讀複製一段出來（region 的照樣只從裡面複製），一次最多容量那麼多；讀完就放掉那個 buffer（region 的話對方可以再寫），不等 `Consumer` 被丟掉。一直是可讀的（剩下的、或結尾）。
- **單一 process 的實作**：一把 `Mutex` 裡的 `Bytes` 佇列，加 tokio 的 `Notify` 喚醒等空間的 producer（兩個 thread 真的共用，所以 `Arc`）；寫進來的片段原樣讀出、不複製。
- **跨 process 的管道**：Browser 那一側是單一 process 的那一種，`endpoint` 讀出來寫進對方的 ring（共用記憶體）、用控制訊息說寫了多少。renderer 那一側的 `Consumer` 背後是那塊 ring（`data_pipe::ring`，只在這個 crate 裡建）：IO thread 收到 `PipeData` 只記「寫了多少」、叫醒讀的一方（`RingProducer::wrote`，不複製），讀的一方在自己的 thread 上從 ring 複製出來（`read` 或 `read_into`），讀了多少由它的 `ReadObserver` 回報。ring 的 mapping 由 `Consumer` 拿著，讀了多少只有它在改，所以複製時不拿鎖；Browser 只寫 renderer 讀完、回報過的那一段，不會寫到正在複製的。`Consumer` drop 時先標成關掉、才 drop 它的 `ReadObserver`（送 `PipeClosed`），所以 IO thread 看到同一塊 ring 被下一條管道要時，知道前一條已經不讀了。

## `core`

channel 的核心（Chromium 的 `mojo/core`，不含它的 `mojo/core/platform`）：channel 拿平台那一層讀到、要寫的位元組和 handle 做的事。它不做系統呼叫、不分平台（`python3 scripts/sanity.py deps` 檢查 `src/core/` 裡沒有提到做系統呼叫的 crate、std 裡碰系統的部分、FFI 和分平台的 `cfg`）：位元組就是位元組，handle 是平台說的任何型別（泛型的 `H`），所以三個平台用同一份，整個能在 Miri 和 fuzzer 底下跑。

### `core::frame`：一則訊息的位元組

開頭固定 20 bytes，little-endian，後面是內容：

| 位元組 | 欄位 |
| --- | --- |
| 0..4 | 內容的長度，最多 `MAX_PAYLOAD_LEN`（128 MiB） |
| 4..8 | 目的地的編號 |
| 8..16 | 序號：每一端從 0 開始、每則加一 |
| 16..20 | 跟著這則訊息的 handle 有幾個，最多 `MAX_HANDLES`（16） |

```rust
// 送的一端：編號、寫開頭和內容；handle 由平台那一層跟著送。
let mut encoder = ipc::core::frame::Encoder::new();
encoder.encode(destination, &payload, handles.len(), &mut out)?;

// 收的一端：平台那一層讀到什麼就餵什麼，不管它怎麼切。
let mut decoder = ipc::core::frame::Decoder::new(peer_may_attach);
decoder.feed(&bytes, handles, |message| {
    // message.destination、sequence、payload（&[u8]，還在讀進來的地方）、handles
})?;
```

- **怎麼切都一樣**：socket 是串流、一次讀到的可以是半則或好幾則，Mach 訊息一則就是一則，都走 `feed`。整則到齊才交出去；讀進來的那一塊裡完整的訊息直接從那一塊交出去、不複製，只有沒到齊的開頭留在 `Decoder` 裡。
- **開頭一到就檢查**，不等內容：長度超過上限、序號不是下一個、沒有權限的一端說它帶了 handle、handle 超過上限，都是 `BadMessage`。
- **不照開頭寫的長度配置**：留著的位元組只跟真的到了的一樣多，說自己有 128 MiB 而只送 10 bytes 的對端只花掉 10 bytes。
- **handle**：跟著一則訊息的第一個位元組讀到，照讀到的順序給訊息。對方那一端沒有附 handle 的權限（`peer_may_attach` 是 `false`）時，任何 handle 都是壞訊息，不管開頭有沒有說；訊息沒認領的 handle 最多留兩則訊息的份，再多也是壞訊息。這一層只問「對方能不能附」：child 只能附 `PlatformHandle` 的通道上，端點把它當成能附的一端交給這一層，收到的是哪一種由端點分（`endpoint` 和 `platform_handle`）。
- **`BadMessage` 之後**什麼都不留、什麼都不再收：留著的位元組和 handle 當場丟掉（handle 的 `Drop` 就是關掉它），之後每次 `feed` 都回同一個錯誤。上層看到它就關掉通道。
- `Encoder` 擋掉對方會拒絕的（太長、太多 handle），被擋掉的不佔序號。
- 目的地認不認得、送出的佇列、斷線，不在這一層，在 `core::channel`。

### `core::channel`：通道的兩側

Chromium 的 `mojo::core::Channel`。底下搬位元組的東西是 `Transport`（平台那一層實作它）：

```rust
pub trait Transport {
    type Handle;
    /// 不等。寫 `bytes` 的開頭（一則訊息剩下的部分），回答收了多少：
    /// 全部、一部分（串流），或 `WouldBlock`。handle 跟著第一個位元組走。
    fn write(&self, bytes: &[u8], handles: &mut Vec<Self::Handle>) -> Result<usize, WriteError>;
}

let (sender, mut receiver) = ipc::core::channel::channel(transport, config);
// 這一端有事要 IO thread 做時呼叫它（讓那條 thread 之後呼叫 `Receiver::woken`）。
sender.on_wake(wake);

// 任何 thread：不等。
sender.send(destination, &payload, handles)?;

// 讀傳輸的那一條 thread（IO thread）的迴圈：
if let Some(gone) = receiver.feed(&bytes, handles, |message| dispatch(message)) { /* 通道結束了 */ }
if let Some(gone) = receiver.peer_gone() { /* 平台說對方不在了 */ }
if let Some(gone) = receiver.woken() { /* 被叫醒之後：別的 thread 關掉了通道 */ }
sender.flush(); // 傳輸又有空間時
```

- **送不等**：傳輸收得下就當場寫；收不下的（或前面已經有在等的）排進佇列，照順序。一把鎖守著訊息的編號和寫出去的順序，所以好幾條 thread 同時送時，線上的序號還是連續的、一則訊息不會被另一則插進中間。一次 `write` 只給一則訊息的位元組：Mach 訊息那種「整則或沒有」的傳輸不會拿到半則或兩則。
- **佇列有上限**（`MAX_QUEUED_BYTES`，256 MiB，約兩則最大的訊息）：算的是等著的訊息佔的記憶體，每則是它的位元組加上佇列為它留的（`waiting_len`），整則寫完才扣掉。只算位元組的話，很多則短的訊息實際佔的會是上限的好幾倍。超過就是對方不讀了，通道關掉（`Gone::QueueFull`），等著的連同 handle 丟掉。對方「多久沒回應」不是這一層的事。
- **叫醒 IO thread 的 callback 由通道自己拿著**（`Sender::on_wake` 給它，還沒給的時候叫醒沒有作用），傳輸不用知道：佇列從空變成有東西時呼叫一次（IO thread 開始等傳輸有空間，有了就 `flush`），關掉通道時也呼叫；上面一層有事要那條 thread 做時用 `Sender::wake`。一律在放開鎖之後呼叫。
- **收的一側**：`feed` 把到齊的訊息照順序交給 `sink`；目的地不在 `Config::destinations` 以內的、`sink` 回 `BadMessage::Rejected` 的（內容解不出來）、`core::frame` 擋下來的，都是壞訊息，通道關掉，同一批位元組裡後面的不交出去。
- **結束只報告一次**：`feed`、`peer_gone`、`woken` 都可能回 `Some(Gone)`，整條通道只有一次、由 IO thread 拿到；理由是第一個發生的（`PeerClosed`、`BadMessage`、`QueueFull`、這一端自己的 `Closed`）。報告之後不再交出訊息，讀到一半的訊息和它的 handle 當場丟掉；`send` 從通道關掉那一刻起就回 `SendError::Gone`。
- **這一端自己的錯不關通道**：太長、太多 handle（`SendError::Encode`）、沒有權限卻附了 handle（`HandlesNotAllowed`），什麼都不送、不佔序號。
- 組訊息的緩衝區、把到了一半的訊息接起來的緩衝區（`frame::Decoder`）都留著給下一則用，超過 64 KiB 的不留（`BUFFER_KEPT`）；端點序列化用的那一個也是。
- 同步呼叫等回答的位置不在這裡：它在 renderer 的 scheduler 裡。

### `core::region`：共用記憶體

對核心來說，一塊 region 是建立它的一端給的編號，加一段記憶體（`Memory`：指標和長度，哪個平台怎麼 map 的它不知道）。對應 Chromium 的 `BigBuffer` 底下的 `base::*SharedMemoryRegion`；不同的是 Chromium 每筆資料新建一塊，這裡留著重複用。

```rust
// 送的一端：這一端寫進去的 region。一塊一次只放一筆資料。
let mut pool = ipc::core::region::Pool::new(limit);
pool.add(number, memory)?;                  // 長度要是 class_len 給的那幾種
let number = pool.put(&bytes);              // 最短的放得下的空塊；沒有就是 None
pool.released(number)?;                     // 對方說它讀完了
let number = pool.take(len);                // 拿一塊空的直接寫（不複製）
pool.lend(number);                          // 寫好了，交給要提到它的訊息

// 收的一端：對方寫進去的 region，照編號查。
let mut table = ipc::core::region::Table::new();
table.insert(number, memory);
table.read(number, len, &mut into)?;        // 檢查、複製出來
let read = table.take_read();               // 讀過的，要告訴對方的
let memory = table.named(number, len)?;     // 只檢查、不讀：之後由拿著它的人讀、說讀完了
```

- **一筆資料用一整塊**：訊息裡提到 region 時只有編號和長度，沒有位置。region 的長度是 64 KiB 起每次加倍、到 1 GiB 的那幾種（`class_len`）；資料放進最短的放得下的空塊。
- **用著的不會再被寫**：`put`、`take` 之後那一塊是「出去了」，到 `released`（對方的訊息）或 `give_back`（拿走它的人自己還）才再用。還一塊沒出去的、或不是這個池子的，是壞訊息（`RegionNotOut`、`UnknownRegion`）。
- **拿去寫的那一塊在交給訊息之前只屬於拿的人**：`take` 之後池子記著它被「拿著」，到 `lend`（訊息提到它了，從此和 `put` 的一樣由對方說讀完）或 `give_back` 為止。這段期間對方說它「讀完了」是壞訊息：沒有訊息提過它，放掉的話下一個拿的人會寫同一塊。
- **收的一端只檢查三件事**：編號在不在表裡（`UnknownRegion`）、長度有沒有超過那一塊（`OutsideRegion`），和一則訊息裡有沒有提到同一塊兩次（`codec` 的 `RegionNamedTwice`：老實的一端一段內容放一塊，再提一次只會多複製一次、多還一次）。內容一律複製到自己的記憶體才用：對方還能寫那一塊。
- **對方能寫的記憶體不變成 `&[u8]`**：只經過指標複製出來，`Table::read`（整段）、`copy_out`（一段，到給的 slice）、`chunks_out`（一段一段以值交出去）。這一端自己寫的 region，被拿著的期間可以是 slice（`bytes_mut`、`bytes`，`unsafe`，只有 `shared_buffer::Writer` 用）。
- **總量有上限**：`Pool::new(limit)`，超過的 `add` 被拒絕；`Pool::with_limits` 另外給固定長度、照塊數算的大塊（`LargeRegions`）。只有空的那一塊拿得走（`remove`）；`trim(keep)` 把空著的從最長的拿走，直到空著的合計不超過 `keep`（交出拿走的，給呼叫的人告訴對方）。
- **管道的 ring**（`Rings`）：一條管道一塊 region，大小、選塊和上限都照 `Pool`，但沒有 `put`、`lend`、`released`，也不交出 slice。`take(len)` 之後那一塊是那條管道的，到 `give_back` 為止；這段期間對方在讀，這一端只經過 `write(number, sent, unread, bytes)` 的指標複製寫，寫在 `core::ring` 的 `write_runs` 說空的那幾段，放不下時什麼都不寫、回 `false`。`trim` 把空著的超過備用的量的拿走（`Pool::trim`）。
- **先當成出去了的一塊**（`Pool::add_out`）：直接通道上寫的一端拿到的新的一塊，讀的一端說「讀完了」（它 map 好了）之後才是空的。
- **交出去和還回來都是訊息**（`core::control` 的 `Granted` 和 `Released`）：共用記憶體裡沒有雙方都寫的狀態，「可以再用了」只經過訊息。
- `HeapMemory`：一般配置的記憶體當成 region，給同一個 process 裡的兩端和測試用（Miri 跑得起來）。

### `core::control`：核心自己的訊息

目的地是 `CONTROL_DESTINATION`（上層沒有東西在那裡）。位元組是手排的：一個位元組的種類，後面是 little-endian 的欄位，核心不用序列化的程式就讀得懂對方送的。

| 訊息 | 內容 | 意思 |
| --- | --- | --- |
| `Released` | 一串 region 的編號 | 這些讀完了，可以再寫（一批一則） |
| `Granted` | 編號、長度、給對方寫的或讀的 | 一塊新的 region，handle 跟著這一則 |
| `Wanted` | 長度 | 送的一端沒有空的 region 放這麼長的資料，想多一塊（給建 region 的那一端；給不給由它決定） |
| `LaneGranted` | 編號、長度、通道 | 一條通道的一塊新 region，給收的一端寫，handle 跟著這一則 |
| `LaneWanted` | 長度、通道 | `Wanted`，要的是某條通道的 |
| `Mapped` | 編號 | 通道的那一塊，寫的一端 map 好了（建它的一端這時才交給讀的對端） |
| `LaneClosed` | 通道 | 這條通道結束了；寫的一端收到後回同一則，表示之後的訊息不再提它的 region |
| `Withdrawn` | 編號 | 這塊（收的一端只讀的：region，或沒有管道在用的 ring）沒有了，拿掉 mapping |
| `PipeOpened` | 管道的編號、ring 的編號 | 送的一端要寫的一條新管道，位元組在那塊 ring（之前 `Granted` 過的 region）裡；容量就是 ring 的長度 |
| `PipeData` | 管道的編號、數量 | 管道接下來的這麼多個位元組已經寫在 ring 裡了 |
| `PipeRead` | 管道的編號、數量 | 讀的一端又讀了這麼多 |
| `PipeEnded` | 管道的編號 | 寫的一端寫完了 |
| `PipeClosed` | 管道的編號 | 讀的一端放掉了（不要了，或讀到結尾），之後不再讀它的 ring：一條管道送一次 |
| `RingGranted` | 編號、長度 | 一塊新的 ring，給收的一端寫它被拉的位元組，handle 跟著這一則 |
| `GetterRead` | getter、管道的編號、ring 的編號、位置、長度 | 拉 getter 從那個位置起的那麼多個位元組，寫進那塊 ring（之前 `RingGranted` 過的），當成那條管道 |
| `GetterReleased` | getter | 這個 getter 不要了，它的位元組可以放掉：一個 getter 送一次 |
| `DirectGranted` | 編號、長度、直接通道、給對方寫的或讀的 | 一條直接通道的一塊新 region，handle 跟著這一則（host 對兩個對端各送一次，編號一樣） |
| `DirectWanted` | 長度、直接通道 | `Wanted`，要的是某條直接通道的 |
| `DirectMapped` | 編號、直接通道 | 直接通道的那一塊，寫的一端 map 好了（host 這時才交給讀的一端） |
| `DirectClosed` | 直接通道 | 寫的一端的那條直接通道結束了，host 不用再替它建 region |

`encode` 沒有寫過的內容（多一個位元組、少一個、不認得的種類）都是壞訊息。收到之後做什麼在 `endpoint`。

### `core::direct`：直接通道的帳

host 替一條直接通道（`endpoint` 的「直接通道：兩個互不信任的對端」）記的：給了多少（`Limits`，一般的照位元組、大塊照塊數，兩種分開）、下一塊的編號、哪幾塊寫的一端還沒說 map 好（和之後給讀的一端的 handle 從哪裡來）。`Ledger::next(len)` 說下一塊要建多長、編號幾號，不該再建時是 `None`（超過上限、沒有那麼長的、還沒 map 的一般的已經有 `MAX_UNMAPPED`（32）塊、編號用完）；建好了才 `made`，所以 kernel 不給記憶體時什麼都不算。`mapped(number)` 只認給過、還沒說過的（不然是 `UnknownRegion`）。給出去的不收回，額度也不還：通道結束時整份帳丟掉。

### `core::pipe`：過通道的 data pipe

和 Mojo 的 data pipe 一樣，位元組在共用記憶體的 ring 裡：寫的一端寫進一塊 region（ring），讀的一端只能讀那一塊；訊息只說寫了幾個、讀了幾個。兩端各有一半：

```rust
// 寫的一端
let mut pipes = ipc::core::pipe::Outgoing::new();
let pipe = pipes.open(ring, len)?;     // 編號，位元組在 ring 裡；送 PipeOpened
let room = pipes.room(pipe);           // 現在可以寫幾個位元組
let at = pipes.writing(pipe)?;         // 接下來寫在 ring 的哪裡：rings.write(at.ring, at.sent, at.unread, bytes)
pipes.sent(pipe, len);                 // 送 PipeData
pipes.peer_read(pipe, count)?;         // 收到 PipeRead
pipes.end(pipe);                       // 送 PipeEnded；ring 還是它的
let ring = pipes.peer_closed(pipe)?;   // 收到 PipeClosed：ring 空了（rings.give_back）

// 讀的一端
let mut pipes = ipc::core::pipe::Incoming::new();
pipes.opened(pipe, producer)?;         // 收到 PipeOpened；producer 是讀 ring 的 data_pipe 的寫的那一端
pipes.get(pipe)?;                      // 收到 PipeData：Some 就告訴它寫了多少（讀的一方自己從 ring 複製，copy_out_of_ring）
pipes.ended(pipe)?;                    // 收到 PipeEnded
pipes.cancel(pipe);                    // 這一側不要了
let mut report = ipc::core::pipe::ReadReport::new(capacity);
if let Some(count) = report.read(n) { /* 送 PipeRead */ }
// 讀的一端放掉時（不要了、或讀到結尾）送一次 PipeClosed
```

- **ring 是那條管道的，直到 `PipeClosed`**：讀的一端說它放掉之前，可能還在從 ring 複製路上的那幾段；寫的一端結束（`end`）時 ring 也不還，收到 `PipeClosed` 才還（`peer_closed`），之後才給下一條管道或放掉。同一條管道關兩次、關一條從沒開過的，是壞訊息（`PipeNotOpen`、`UnknownPipe`）。
- **額度**：寫的一端送出去、對方還沒說讀了的量不超過容量（ring 的長度），所以不會寫到對方還沒讀的那一段（`core::ring` 的 `write_runs`）。對方回報的比送的多是壞訊息（`PipeOverRead`）。
- **讀的一端累積到容量的一半才回報**（容量 1 的每個位元組都報）：門檻不超過容量，所以寫的一端額度用完時，讀的一端把手上的讀完一定會回報，不會卡住。
- **讀的一端手上超過容量**是送的一端的錯：說寫了的加上還沒讀的比 ring 長（`RingProducer::wrote` 回 `Full`），當成壞訊息（`PipeOverrun`）。
- **照編號找**：開著的管道照編號排（新的一定比之前的都大，關掉的拿走時其餘的保持順序），每一次找都是二分搜尋。IO thread 每一輪對每一條在餵的管道都要找它的額度，線性搜尋時成本是在餵的條數乘開著的條數。
- **編號只會變大、不重複用**，由寫的一端給。靠這一點分辨兩種情況：給「已經結束的管道」的訊息（讀的一端放掉時資料還在路上、寫的一端結束時回報還在路上）丟掉就好；給「從來沒開過的管道」的訊息是壞訊息（`UnknownPipe`）。重開一個不比之前都大的編號也是壞訊息（`PipeReopened`）。
- 這兩半接到通道和 `data_pipe` 的那一段在 `endpoint`。

### `core::credit`：管道的額度，Verus 證明過的

`room`（還能送多少）、`sent`（送了之後；超過容量回 `None`）、`read`（對方說讀了之後；比送的多回 `None`）、`threshold`（回報的門檻：容量的一半、至少 1、不超過容量）、`report`（讀了之後要不要回報；每個位元組剛好被回報一次）。

### `core::fit`：池子的算術，Verus 證明過的

`class_len`（一個長度用多大的 region）、`best_fit`（哪一塊空的）、`admits`（加一塊會不會超過上限）。這三個錯了，就是寫超出 mapping、或兩筆資料在同一塊，而測試只有剛好碰到那個長度才看得到。`verus!` 裡面的就是實際跑的程式：平常編的時候規格和證明被拿掉。

- `class_len`：回來的是一種合法的長度、放得下、而且是最小的一種；超過最大的才回 `None`。
- `best_fit`：回來的那一塊是空的、夠長、而且沒有更短的空塊也夠長；回 `None` 時真的沒有任何一塊可以。
- `admits`：就是「總量加這一塊不超過上限」，加法不溢位。

### `core::getter`：拉的是 getter 的哪一段，Verus 證明過的

`part`：從 `offset` 起拉 `count` 個，全部在長度 `len` 的 getter 裡面時回結尾（`offset + count`），否則（包括相加溢位）回 `None`。兩端都用它：拉的一端拉之前、被拉的一端切它的位元組之前。

### `core::ring`：管道的位元組在 ring 的哪裡，Verus 證明過的

管道的第 `k` 個位元組在長度 `L` 的 ring 的 `k % L`（`place`），兩端各自從數量算，不放在共用記憶體裡（Chromium 的 `mojo/core/ipcz_driver/ring_buffer.cc` 也是）。

- `runs`：一段連續的位元組在 ring 裡最多是兩段，先到結尾、再從開頭；每一個位元組都在 `place` 說的地方。比 ring 長、或沒有 ring 時回 `None`。
- `write_runs`：送出 `sent` 個、對方還有最後 `unread` 個沒讀時，接著寫 `count` 個的那兩段：和還沒讀的不重疊。放不下（兩者合起來比 ring 長）、或數字不是一條管道會有的（沒讀的比送的多、比 ring 長）時回 `None`。

## `codec`

訊息的值和內容的位元組之間（Mojo 產生的序列化程式和它的 message context 的位置）：postcard，外面包一層 serde 的 Serializer 和 Deserializer，其他的值原樣轉過去，只做三件事。

```rust
let mut payload = Vec::new();
ipc::codec::encode(&message, &mut pool, &mut payload)?;     // pool：Place
let message: Msg = ipc::codec::decode(&payload, &mut table)?; // table：Resolve
```

- **大的位元組走 region**：值用 `serialize_bytes` 寫的一段位元組（`protocol::BigBuffer` 就是這樣寫自己的）到 64 KiB（`MIN_REGION_LEN`）時，向 `Place` 要一塊；有的話內容寫進 region，訊息裡只有編號和長度。沒有空塊、或比最大的 region 還長，就照樣放在訊息裡。寫出來的是一個兩種 variant 的 enum（放在訊息裡的、在 region 裡的），所以不走 region 的位元組前面多一個位元組。
- **值裡的開著的檔案跟著過去**（`file::ReadOnlyFile`）：序列化時向 `Place` 附上它的另一個 handle（`Place::file`），訊息裡只寫它是這則訊息的第幾個 handle；解碼到那個號碼時向 `Resolve` 要那個 handle 的檔案（`Resolve::file`），交過的就沒有了。值自己的 handle 留著：送出去的是另一個。這一端不附 handle（`Place::file` 回 `None`，預設就是）時那個值送不出去；號碼不是這則訊息的、同一個提兩次是 `BadMessage::UnknownHandle`。值寫到一半失敗時，附上的 handle 跟著沒送的訊息關掉。
- **值裡的通道的一端跟著過去**（`channel_end::ChannelEnd`）：序列化時把值裡的那一端交給 `Place`（`Place::end`），它附上那一端的 handle、說是這則訊息的第幾個起的幾個，訊息裡只寫這兩個數；解碼到它們時向 `Resolve` 要那幾個 handle 組成的一端（`Resolve::end`），交過的就沒有了。和檔案不同，交出去的是值自己的那一端：值裡不再有，同一個值送第二次是錯誤。這一端不附 handle（`Place::end` 回 `None`，預設就是）時那個值送不出去，那一端跟著丟掉（另一端聽到對方不在了）；提到的 handle 不是這則訊息的、交過的是 `BadMessage::UnknownHandle`。直接通道的一端（`endpoint::DirectEnd`）一樣（`Place::direct_end`、`Resolve::direct_end`），訊息裡另外寫它是哪一條、是不是寫的一端；兩種的名字不同，一種不會解成另一種。
- **值裡的管道跟著過去**：序列化到 `data_pipe::Consumer` 時，向 `Place` 開一條過通道的管道（`Place::pipe`），訊息裡只寫它的編號；解碼到編號時向 `Resolve` 要這一端替那條管道建好的 `Consumer`（`Resolve::pipe`）。它在值的哪一層都一樣。這一端不開管道（`Place::pipe` 回 `None`，預設就是）時那個值送不出去；對方寫的編號不是一條等著被拿的管道是 `BadMessage::UnknownPipe`，同一個編號提兩次也是。
- **值裡的 getter 跟著過去**（`getter::Getter`）：序列化時把它的位元組交給 `Place`（`Place::getter`），訊息裡只寫編號和長度；解碼時向 `Resolve` 要那個編號的 getter（`Resolve::getter`）。位元組留在送的一端。這一端不送 getter（`Place::getter` 回 `None`，預設就是）時那個值送不出去；收的一端不收 getter 時提到它是 `BadMessage::UnknownGetter`。
- **一個對端送給另一個對端的位元組**（`relay_bytes::RelayBytes`）：寫出來的是同一個 enum 再多兩種 variant（getter 的編號和長度、「之後才到」的號碼和長度），只有讀成 `RelayBytes` 時認得，讀成別的（`SharedBuffer`、`serialize_bytes` 的位元組）時是壞訊息。自己的位元組到 64 KiB 時先要 region（`Place::place`，同上），沒有時交給 `Place::relay_getter`；getter 也沒有時，會給 getter 的一端（`Place::sends_getters`，renderer）拒絕送，不給的一端才放在訊息裡；對方寫的 region 先照 `SharedBuffer` 的規則（通道、複製進這一端的 region），沒有時交給 `Place::pend`（給號碼），再不行才放在訊息裡；對方的 getter 只能交給 `Place::pend`，沒有號碼就送不出去。收的一端照 variant 向 `Resolve::getter` 要 getter、或問 `Resolve::pending` 收不收「之後才到」的（預設不收：`Rejected`）。
- **值寫到一半失敗**：已經放進 region 的還回去，為它開的管道結束掉（`Place::unpipe`；管道已經從值裡取走了，來源跟著放掉），交給 `Place` 的 getter 放掉（`Place::ungetter`），給了號碼的收回（`Place::unpend`），`out` 回到原來的樣子。
- **巢狀的深度有上限**（`MAX_DEPTH`，128）：sequence、map、struct、tuple、enum、option、newtype 各算一層。postcard 自己沒有上限，對方送一個包了幾萬層的值就能讓 stack overflow，那接不住。超過的是 `BadMessage::TooDeep`。
- **不是剛好一個值的內容是壞訊息**：解不出來、後面還有多的位元組（`Rejected`）；提到的 region 不對時回報的是 region 的那個錯誤。
- 沒有 region 的一端用 `NoRegions`：全部放在訊息裡，提到 region 的訊息是壞訊息。
- 池子和表是明確傳進來的參數，不是值的 `serialize` 自己要去哪裡找的狀態。包裝裡的 `RefCell` 是因為 serde 把巢狀的值交給 `Serialize::serialize(&self)`；每一段大的位元組借一次。

## `endpoint`

通道的一端，整個的（Mojo 的 `Channel` 在 IO thread 上做的事，加上 `mojo/core` 為訊息、共用緩衝區和 data pipe 做的）：核心的零件接在一個 `Platform` 上。

```rust
let (link, endpoint) = ipc::endpoint::endpoint(platform, config);

// 任何 thread：不等。
link.send(destination, &message)?;              // 大的位元組走 region
let pipe = link.open_pipe(consumer)?;           // 之後送的訊息裡帶這個編號（只有建 region 的那一端）
link.grant_to_peer(len);                        // 給對方一塊它寫的 region（只有建 region 的那一端）
let writer = link.take_region(len);             // 拿一塊空的 region 直接寫（見 `shared_buffer`）
let writer = link.wait_region(len);             // 同上，沒有空的就等（不在 IO thread 上）
link.close();

// 一個 process 一條 IO thread，它的迴圈管這個 process 所有的通道。
let (io, handle) = ipc::endpoint::IoLoop::new()?;
std::thread::spawn(move || io.run());
handle.serve(endpoint, handler);   // 任何 thread：把一個端點交給它
handle.stop();                     // 停下來；還在的通道在這一端關掉

impl Handler<P> for MyHandler {
    fn message(&mut self, mut message: Received<'_, P>) -> Result<(), BadMessage> {
        match message.destination() {
            0 => { let m: ToMain = message.decode()?; /* 放進 main thread 的佇列 */ }
            1 => { let m: ToCompositor = message.decode()?; /* ... */ }
            _ => unreachable!(),
        }
        // 訊息裡提到管道時：message.take_pipe(pipe)
        Ok(())
    }
    fn gone(&mut self, gone: Gone) { /* 這條通道結束了，理由；之後不會再被呼叫 */ }
}
```

- **平台的介面是兩個角色**，裡面都沒有判斷：
  - `Platform`（每條通道一個）：`CHILD_ATTACHES_PLATFORM_HANDLES`（child 能不能附 `PlatformHandle`：只在 handle 由 kernel 搬的平台、有人要用時是 `true`）、`write`（`Transport`）、`map`（對方給的 handle 變成記憶體）、`create`（建一塊 region：這一端的 mapping 和給對方的 handle；兩者都要說這塊給什麼用，`base::memory_dump::Kind`，對方給的是 ring 時之後才知道，用 `Memory::is_now` 改）、`create_lane` 和 `lane_reader`（一個對端寫、另一條通道的對端讀的 region：建它，和寫的一方 map 好之後給讀的一方的 handle；沒有的平台回 `None`）、`send_file` 和 `file`（開著的檔案和 handle 之間；不交檔案的平台回 `None`）、`ends`、`send_end`、`end` 和 `channel`（一條要交給兩個對端的新通道的兩端、一端和 handle 之間、一端變成通道；三個平台和 `local` 都交）、`direct_ends` 和 `direct_end`（同樣兩件事，兩端都不能附 handle 的）、`shut`（通道結束時關掉傳輸，對方的平台才知道）。
  - `Waiter`（每條 IO thread 一個）：`add` 和 `remove`（哪些通道要等）、`interrupter`（別的 thread 打斷它的等待用的）、`wait_for`（最多等這麼久，沒事就把要做的還回來；`wait` 是沒有期限的它。等到有事做：哪一條通道讀到位元組和 handle、又有空間、對方不在了，或是被打斷）。位元組是「借」出來的，平台自己記憶體裡有的（例如 out-of-line 的訊息）不用再複製一次。
- **一個 process 一條 IO thread**：`IoLoop` 等這個 process 所有的通道，來了什麼就推那一條通道的端點一步。Browser 只開一個，所有 renderer 的端點都交給它；child 開一個，裡面只有它那一條。沒事滿 1 秒（`base::memory::IDLE`）時把 allocator 替這條 thread 留著的還回去（`memory::collect_thread`），之後一直睡到有事，不會每秒醒來。型別不擋一個 process 開兩個（測試會這樣扮演兩端），這是用法上的規定。
- **通道被叫醒**（佇列有東西要寫、管道有資料要送、別的 thread 關了它）：迴圈在端點交給它時把 callback 裝到通道上（核心的 `Sender::on_wake`），callback 記下是哪一條、打斷那條 thread 的等待，迴圈推它一步。這一段不經過平台。還沒交給迴圈的通道叫醒沒有作用；交給迴圈時先推一步，所以之前排著的不會掉。「通道被叫醒」（`Event::Woken`）和「等待被打斷」（`Waited::Interrupted`）是兩件事：後者只是迴圈自己有事（有通道被叫醒、有端點交進來、要停）。
- **迴圈的順序只有一份**（`turn`）：讀到的餵給通道，核心自己的訊息當場處理、其餘的交給 `handler`；這一批讀過的 region 合成一則 `Released`；建好排著要給對方的 region；管道的來源有多少、對方有多少空間就寫多少進 ring，每條管道一輪一則 `PipeData`；最後寫出等著的。`run` 就是「等、`turn`」。
- **型別在 IO thread 上解**：`handler` 看目的地決定型別，`decode` 時從對方的 region 複製出來。`decode` 的錯誤傳回去，通道就關掉。
- **先告知、再提到**：一則訊息的大位元組放進 region、新建的 region 的 `Granted`、訊息本身，在同一把鎖底下依序送出，別的 thread 的訊息插不進中間。`open_pipe` 先送 `PipeOpened` 才回傳編號。
- **child 只附一種 handle：`PlatformHandle`**（`Config::child_attaches_platform_handles`，兩端設一樣的值；平台的 `Platform::CHILD_ATTACHES_PLATFORM_HANDLES` 是 `true` 時才算數：Linux 和 `local`）：不能附 handle 的一端（child）在這種通道上也附得了 `PlatformHandle`，其他的照舊（不建 region、不交檔案和通道的一端、照樣送 getter）。host 那一端只把它收到的 handle 當成 `PlatformHandle`：值說是 `ReadOnlyFile` 或通道的一端的、帶 handle 的核心訊息（`Granted`、`RingGranted`，給 region 的）都是壞訊息（`Rejected`），所以 child 交不出要讀的檔案、通道或 region。平台說不算數時（macOS、Windows）這個設定什麼都不是：child 附不上（`SendError::Refused`），host 收到 handle 照舊是壞訊息。
- **只有能附 handle 的一端建 region**（`Config::may_attach`，Browser）：兩個方向的 region 都是它編號。它自己送大資料時，沒有空塊就當場建一塊（不超過 `region_limit`）；對方要寫的那幾塊由它用 `grant_to_peer` 給，或對方要（`Wanted`），兩種加起來不超過 `peer_region_limit`，超過的不建、也不算對方的錯（`Config::large_regions` 的大塊另外算，見下）。另一端沒有空塊時大資料就放在訊息裡，同時送一則 `Wanted`（那個長度的），不等回答：下一筆那麼長的就有地方放。建 region 的那一端收到 `Wanted` 是壞訊息（它不向誰要）。
- **大塊**（`Config::large_regions`，`LargeRegions { len, count }`）：不建 region 的一端寫最長的那種資料用的（renderer 的影片畫面，16 MiB 一塊、最多 3 塊），長度固定、照塊數算，不算在兩端的位元組上限裡。region 給出去就不收回，和 tile 一起算的話，先要的一方會讓另一方一直等；長度都一樣，資料變大變小都放得進同一塊。放得進比較短的 region 的資料不放進大塊（`Pool::fit`：最短的空塊是大塊時當成沒有空塊），也沒有比大塊更長的 region。兩端的 `Config` 要寫一樣的；沒有這種資料的通道寫 `None`。
- **等 region**（`wait_region`）：給寧可等也不要放進訊息的資料（tile 的像素），對方讀得比這一端寫得慢時，寫的一方跟著慢下來，在路上的不超過 region。沒有空塊就送一則 `Wanted`（開始等時一次：對方到上限就不再建，之後等的是讀完的），等到有一塊空出來（`Released`、沒送出去的 `Writer` drop、送不出去的訊息裡的 `Writer` 還回來）、對方給了一塊（`Granted`）、或通道結束（回 `None`）。等和池子用同一把鎖（`Mutex` 加 `Condvar`），改池子的一方在改完之後叫醒，所以「查過沒有、開始等之前剛好空出來」的叫醒不會掉。IO thread 的端點不在了（迴圈的 thread 結束，`Endpoint` 被 drop）也算結束。不可能的長度（沒有那麼大的 region、超過 `region_limit`、或比大塊還長）當場回 `None`、什麼都不要。**不能在 IO thread 上叫**：放出 region 的就是它，等不到；debug build 在端點的 `turn` 裡叫會 panic。建 region 的那一端沒有人給它，所以就是 `take_region`。等的期間 trace 裡有一個 `ipc::WaitRegion`（長度是要的位元組）。
- **送不出去的訊息**（通道已經結束、太長）放進 region 的那幾塊當場還回池子。
- **管道**：來源的 `Consumer` 放在訊息的值裡，`send` 就替它開管道（`PipeOpened` 走在那則訊息前面，同一把鎖底下）；收的一側 `decode` 出來的值裡就是那條管道的 `Consumer`。訊息送不出去時（通道結束了、佇列滿了），為它開的管道結束、來源放掉、告訴對方（對方把替它留的那一端丟掉）；開管道時才發現通道已經結束的，送的一方拿到的是 `SendError::Gone`（和沒帶管道的訊息一樣），不是 `Refused`。`open_pipe` 和 `take_pipe` 是同一件事分開做的版本（訊息裡自己帶編號）。來源有資料時叫醒 IO thread；收的一側收到 `PipeOpened` 時建一條和 ring 一樣長的 `data_pipe`、掛上回報的掛勾，讀的一端等訊息提到它時由 `take_pipe` 拿走；收到 `PipeData` 時從 ring 複製那幾個位元組寫進去。讀的一端 drop（不要了，或讀到結尾之後）就送 `PipeClosed`。只有建 region 的那一端開管道：ring 是它的 region；對方不被信任時也不讓它開（`peer_may_open_pipes`）。
- **管道的 ring**：開管道時拿一塊空的、夠長的 ring，沒有就建一塊（`Granted`，給對方只讀），同一把鎖底下、在 `PipeOpened` 前面。ring 的長度是來源的容量；來源知道 body 有多長（`Consumer::set_expected_len`）而且比較短時，是放得下它的那個大小（最小 64 KiB）。收到 `PipeClosed` 時 ring 空出來，空著的合計超過 `ring_spare` 時從最長的放掉（送 `Withdrawn`，對方拿掉 mapping）；全部的 ring 合計不超過 `ring_limit`，超過時管道開不了、帶著它的訊息送不出去（`SendError::Refused`）。收的一側同一塊 ring 同時只給一條還開著的管道：已經開著的管道的 ring 又被 `PipeOpened` 提到是壞訊息（`RingTaken`），那條的讀的一端已經放掉（`PipeClosed` 還在路上）的不算。
- **getter**：只有不能附 handle 的一端（renderer）送（另一端送是 `SendError::Refused`）：它的位元組留在它自己這裡，編號照送的順序往上（`Place::getter`）；收的一端（Browser）每個編號只收一次（比之前收過的都大，不然是 `GetterReused`），解出來的值裡是一個 `Getter`，不留任何狀態。`Getter::read(offset, len)` 是一次拉取：拿一塊空的拉取用的 ring，沒有就建一塊（`RingGranted`，給對方寫），再送 `GetterRead`；回來的 `Consumer` 從那塊 ring 讀。ring 的長度是要的量（最小 64 KiB、最大 512 KiB）；全部合計不超過 `pulled_ring_limit`，超過時拉不了（`ReadError::Refused`）；空著的合計超過 `pulled_ring_spare` 時從最長的放掉（`Withdrawn`）。被拉的一端照 `GetterRead` 切它的位元組（`core::getter::part`）、當成一條寫進那塊 ring 的管道送（`PipeData`、`PipeEnded`）：沒有那個 getter（`UnknownGetter`）、範圍不在裡面（`Rejected`）、ring 不是它的或正被另一次拉取用著（`UnknownRegion`、`RingTaken`）、管道的編號不比之前的大（`PipeReopened`）都是壞訊息。拉取用的 ring 在兩件事都發生之後才給下一次拉取：被拉的一端說寫完了（`PipeEnded`），而且讀的 `Consumer` 放掉了（它送 `PipeClosed`，被拉的一端還在寫就停下、說寫完了）。`Getter` 能 clone（同一個請求每一次嘗試都重讀），最後一份 drop 時告訴對方（`GetterReleased`），對方放掉那些位元組；拉取途中被放掉的，那次拉取還是讀得完（被拉的一端在開始時已經拿著那一段）。**讀的一方要比對讀到的量**：通道在拉取途中結束、或對方不照規則時，`Consumer` 讀到的是比要的短的結尾（`Done`），不是錯誤；比要的長的讀不到：被拉的一端寫得比要的多是壞訊息（`PipeOverrun`）；`Consumer::expected_len` 是要的量。被拉的一端寫完它的 `Getter` 的值之後，如果收的一端從沒解出那個值（沒有處理那則訊息），那些位元組留到通道結束。
- **通道結束**：`turn` 回 `Some(Gone)` 一次；管道的來源放掉（它們的寫的一端看到讀的不在了）、這一端留著用來送大資料的 region 和管道的 ring 都放掉（不等最後一個 `Link` 被丟掉：拿著 `Link` 的人可能留很久；之後開管道不再建 ring：先告訴對方、送出去了才留）、傳輸關掉，之後 `send` 回 `SendError::Gone`。迴圈告訴那個端點的 `handler`（`gone`）、不再等它；其他的通道照常。迴圈被停下來時，還在的每一條都在這一端關掉、`handler` 收到 `Gone::Closed`。

## `shared_buffer`

過通道時兩端都不複製的位元組（Chromium 的 `mojo_base::BigBuffer` 走共用記憶體的時候；兩端各自對應 `base::WritableSharedMemoryMapping` 和 `base::ReadOnlySharedMemoryMapping`）。給「畫在哪裡就從哪裡送」的資料用：tile 的像素。

```rust
// 送的一端：拿一塊空的 region，直接畫在裡面。
let mut writer = link.take_region(len)?;        // 沒有空的是 None：改用自己的位元組送，那一次會替下一次要一塊
                                                // （或 `wait_region`：等一塊空出來）
draw(writer.bytes_mut());                       // &mut [u8]，只有這個 Writer 碰得到
let pixels = SharedBuffer::from(writer);        // 之後沒有東西能寫它
link.send(destination, &Tile { pixels, .. })?;  // 訊息裡只有編號和長度

// 收的一端：decode 出來的欄位就是那一塊 region，沒有複製。
let tile: Tile = message.decode()?;
tile.pixels.as_bytes();                         // None：對方還能寫，不給 slice
tile.pixels.copy_to(offset, &mut into);         // 複製出來，一次
tile.pixels.chunks::<256>(offset, count);       // 或一段一段以值拿（給只能寫的目的地）
drop(tile);                                     // 這時才告訴對方「可以再寫了」
```

- **`SharedBuffer` 是訊息裡的欄位型別**，有三種內容：這個 process 自己的位元組（`From<Bytes>`，和一般的位元組一樣序列化，夠長就複製進 region）、這一端寫好的 region（`From<Writer>`）、對方寫的 region（解碼出來的）。同一個 process 裡不經過 codec 時，它就是那些 `Bytes`。
- **`RegionBuffer` 只走 region**：一樣是 `SharedBuffer`，但過通道時只能是這一端寫好的 region。送的時候其他兩種（自己的位元組、對方寫的 region）序列化失敗（`SendError::Refused`）；收的時候訊息裡放的是位元組就解不出來（`BadMessage::Rejected`），所以收的一端拿著對方的這種資料，永遠不超過它給對方的 region。給寧可等 region 的資料用（tile 的像素：Chromium 的 `CreateSharedImageWithDataParams` 也只帶像素在共用記憶體裡的位置）。同一個 process 裡不序列化，可以是自己的位元組。線上的長度固定（region 的編號和長度）。
- **收的一端拿到的一律是 region 本身**（訊息說在 region 裡時）：不管送的一端是直接畫在裡面，還是把自己的位元組複製進去的。前者整條路不複製，後者送的一端複製一次。
- **一塊 region 只過去一次、只經過它自己的通道**：同一個 `SharedBuffer`（或它的 clone）送第二次、交給別的通道、交給不是 codec 的序列化器都被拒絕；後兩種 region 還是它的。對方寫的 region 可以放進**別條通道**的訊息再送出去：那條通道的對端如果就是這塊 region 的通道的讀者，訊息只帶編號，不複製；不是的話從這塊複製到那條通道自己的 region（一次，沒有空的就放在訊息裡；`RelayBytes` 的照上面那一條交給 `Place::pend`）。
- **還回去的時機**：`Writer` 或沒送出去的 `SharedBuffer` 被 drop 時，region 回到池子；送出去之後由對方決定（它那一份 `SharedBuffer` 的最後一個 clone 被 drop 時送 `Released`）。訊息沒送成（通道結束、佇列滿）時當場還。
- **活得比通道久**：`Writer` 和 `SharedBuffer` 自己拿著 mapping，通道結束之後還讀得到、寫得到；還回去時沒有人收，mapping 在它們 drop 時解除。
- **`chunks` 是給 GPU 的 mapped 緩衝區用的**：那種記憶體只能寫（wgpu 的 `WriteOnly`），拿不到可以複製進去的 `&mut [u8]`，只收「值」。一段一段以 `[u8; N]` 交出去，量起來和一次 `memcpy` 一樣快（256 KiB 約 5 µs）。
- `local::shared_buffer(bytes)`、`local::writer(len)`：沒有通道的版本，給用它們的程式的測試。

為什麼 `&mut [u8]` 成立、對方太早說「讀完了」會怎樣，在 `crates/ipc/soundness.md` 的 I10。

### 通道（lane）：一個對端寫、另一個對端讀

一個 host 有好幾個 child 時，child 之間的大內容可以不經過 host 的記憶體：

```rust
// host：writer 那條通道的對端可以寫給 reader 那條通道的對端讀，通道叫 7
to_writer.open_lane(7, &to_reader);
// writer 這個 child：這則訊息的大內容寫進通道 7 的 region
link.send_in_lane(destination, &message, 7)?;
// host：收到的訊息（欄位是 SharedBuffer）照樣送給 reader 就好
let message: Message = received.decode()?;
to_reader.send(destination, &message)?;        // 只帶編號，不複製
// host：reader 不在了
to_writer.close_lane(7);
```

- **一塊 region 從建立起只屬於一條通道**，也就是一對對端：host 建、自己 map 成唯讀，可寫的 handle 給寫的對端，它回 `Mapped` 之後唯讀的 handle 才給讀的對端（Linux 上唯讀是整個檔案的，要等寫的先 map 好才能封）。讀的對端看它和 host 給的任何 region 一樣。
- **host 轉送時自己判斷**：訊息裡的 region 的通道通向這條通道的對端就只帶編號，不然複製（上面那一條）。所以上層寫錯通道、對端換了，都只是多複製一次，不會把內容給錯人。但**寫進一條通道的內容，那條通道的讀者隨時看得到**：只有本來就要給它的訊息才能用 `send_in_lane` 指明那條通道，這一點是上層的責任。
- **沒有空的 region 時**（還沒建、都還在被讀）：這則照一般的路送（host 複製），同時向 host 要一塊（`LaneWanted`），下一則用。算在 host 給這個對端寫的總量裡（`Config::peer_region_limit`）。寫的對端還沒回 `Mapped` 的，加上要了、還沒做的，每條通道最多 16 塊（`MAX_UNMAPPED_LANE_REGIONS`）：host 在那之前替讀的對端拿著每一塊的 handle。老實的寫的對端收到就回，只有路上的那幾塊；超過的要求 host 不理，內容照樣走複製。
- **寫的對端什麼時候能再寫一塊**：讀的對端放掉它（`Released` 給 host），host 才告訴寫的對端；host 複製走的，host 自己放掉時就告訴。
- **關掉**：`close_lane`，或兩條通道的任何一條結束。讀的對端被告知拿掉 mapping（還在讀的那一份留到讀完），寫的對端回覆之後 host 也拿掉，額度還回去。通道的編號不重複用（要比這個端點開過的都大）。
- `Platform::create_lane` 回 `None` 時（kernel 不給記憶體）`LaneWanted` 沒有回應，內容照樣走複製。
- `endpoint::relayed()`：這個 process 用編號轉送過幾次，給量測和看不到個別通道的測試看（例如轉送發生在 Browser 的 IO thread 上的）；`Link::relayed()` 是那一端自己的次數，數一條通道的測試用它：同時跑的其他測試的轉送也算在 process 的次數裡。

為什麼讀的對端換不了人、為什麼它寫不了，在 `crates/ipc/soundness.md` 的 G4、G10 和 K2。

### 直接通道：兩個互不信任的對端

一個 host 的兩個 child 直接講話，誰也不信任誰（對應 Chromium 裡 renderer 對 GPU process 的通道；那裡 handle 由 browser process 轉交，共用記憶體由 browser process 替 sandbox 裡的 process 建）：

```rust
// host：寫的是 to_writer 的對端、讀的是 to_reader 的對端；regions 是寫的一端最多有多少
let ends = to_writer.direct_channel(&to_reader, regions).unwrap();
to_reader.send(0, &ToReader::Connect(ends.reader))?;     // 讀的一端先送
to_writer.send(0, &ToWriter::Connect(ends.writer))?;
to_writer.grant_direct(ends.channel, len);               // 不等它要，先給一塊

// 兩個 child：解碼出來的值裡是它的那一端
let (link, endpoint) = end.into_endpoint(DirectConfig { destinations, regions, queue_limit }).unwrap();
io.serve(endpoint, handler);
let writer = link.wait_region(len);                      // 寫的一端：和別的通道一樣
```

- **兩端都不能附 handle**（檔案、`PlatformHandle`、通道的一端、region 都不行），也不開管道、不給 getter：過去的只有位元組，和對方已經有的 region 的編號。在這條通道上，核心的訊息只有 `Released`，別的都是壞訊息（`Rejected`）。
- **只有一端寫 region，都是 host 建的**：可寫的 handle 給寫的一端、唯讀的給讀的一端，各走 host 對它的通道。讀的一端送的大位元組就放在訊息裡。
- **寫的一端怎麼多一塊**：沒有空的時向 host 要（`DirectWanted`；`send` 要一次、內容放在訊息裡，`wait_region` 要了就等），或 host 自己給（`grant_direct`）。host 建一塊給寫的一端，它 map 好、說了（`DirectMapped`），host 才給讀的一端（Linux 上唯讀是整個檔案的）；讀的一端 map 好，在直接通道上說那一塊可以寫（`Released`）。所以寫的一端提到的一塊，讀的一端一定已經有了，不管三條通道哪一條慢。之後那一塊一直在兩端之間來回，host 不再經手。
- **有上限**：總量是 `direct_channel` 給的 `Limits`（`DirectConfig::regions` 寫一樣的：兩端不一樣時，寫的一端拿到放不進自己上限的一塊會關掉通道），另外寫的一端還沒 map 的一般的 region 最多 32 塊（`core::direct`）。超過的 host 不理，也不說；`wait_region` 被叫醒、又沒有夠長的一塊時再要一次。
- **讀的一端先送**：寫的一端 map 好的 region 馬上就給讀的一端，那時它要已經知道有這條通道；沒先送時寫的一端送不出去（`SendError::Refused`，那一端跟著丟掉）。兩端各只送得過建它的那條通道的對端。
- **結束**：一端不在了，另一端聽到 `PeerClosed`；寫的一端告訴 host 一次（`DirectClosed`），host 丟掉那份帳。child 和 host 的通道結束時，經過它來的直接通道也關掉（沒有人再給 region 了）；反過來，直接通道上的壞訊息只關那一條。
- **`wait_region` 等的是不信任的一端**：讀的一端可以一直不說讀完，等的 thread 就停到通道結束。
- child 裡收 region 的是 host 那條通道的端點，用它的是直接通道的端點，兩個可以在不同的 thread 上：中間經過一個信箱，直接通道的端點下一輪拿走。還沒做成端點時來的先留著。

和 `channel_end` 的差別：那一種的另一端是 host 自己，它能附 handle、建 region、開管道，child 信任它。

## `file`

跟著訊息過去、給對方讀的檔案（Chromium 的 `base::File` 放在 `mojo_base.mojom.ReadOnlyFile` 裡）：給自己不能開檔案的 process（sandbox 裡的 renderer）讀字型檔這一類的東西。

```rust
// 能附 handle 的一端（Browser）
let file = ReadOnlyFile::open(&path)?;
link.send(destination, &Fonts { files: vec![file] })?;   // 訊息的值裡就是它

// 另一端：解碼出來的值裡有它自己的 handle
let Fonts { files } = message.decode()?;
let bytes: MappedFile = files.into_iter().next().unwrap().map().unwrap();
&bytes[..];                                               // map 成唯讀的位元組
```

- **只有能附 handle 的一端送**（`Config::may_attach`）：另一端送是 `SendError::Refused`。一則訊息最多 `MAX_HANDLES`（16）個，多的整則送不出去（`Refused`），通道照常。收的一端也只從能附的一端收（`peer_may_attach`）：只能附 `PlatformHandle` 的 child 送來的、值說是檔案的是壞訊息（`Rejected`），所以 map 的一定是可信的一端給的。
- **送出去的值還是這一端的**：對方拿到的是自己的 handle，兩邊各自關。
- **拿到的是 map 好的位元組，不是路徑**：`map` 只 map 一般的檔案，長度 0 的是空的。`MappedFile` 拿著檔案，map 多久就開多久。
- **map 著的期間沒有人寫它**：Windows 上 `open` 開檔時只允許別人讀和刪除（改名、刪除後原本的位元組不變），這在檔案的任何一個 handle 還開著時都成立，兩端的 handle 是同一個檔案物件。macOS 和 Linux 上沒有這種開法，是假設（交的是系統的字型）。為什麼重要在 `crates/ipc/soundness.md` 的 K11。
- **哪個平台交得了**：Windows（`platform::windows::channel`，host 往 child）、macOS（`platform::macos::fileport`，包成 port 跟著訊息搬過去）、Linux（`platform::linux::channel`，fd 跟著訊息過去）和同一個 process 裡的 `local`。
- 給上層的訊息帶的 handle，值沒拿走的跟著訊息關掉，不是壞訊息。

## `platform_handle`

跟著訊息過去、給對方轉交、不給它讀的 handle（Chromium 的 `mojo::PlatformHandle`，mojom 的 `handle<platform>`）：child 交給 host、要 host 交給別人的東西，例如 GPU process 畫好 frame 的 buffer，Browser 交給 compositor。

```rust
// child，在讓它附的通道上（Config::child_attaches_platform_handles，兩端都設）
let buffer: PlatformHandle = OwnedFd::from(dmabuf).into();
link.send(destination, &Created { id, buffer })?;        // 值留著自己的 fd，對方拿到另一個

// host：解碼出來的值裡是它自己的 handle，只能交出去
let Created { id, buffer } = message.decode()?;
let fd: OwnedFd = buffer.into();                          // 或 buffer.as_fd()
```

- **和 `ReadOnlyFile` 不同，可以來自不被信任的對端**：所以它沒有任何讀它的方法（不能 map），只有 handle 本身（macOS 和 Linux 上是 `AsFd` 和 `OwnedFd`）。它是什麼由送的一方決定（buffer、socket、pipe），用它的那一層自己驗它適不適合；上層不要在 IO thread 上讀它（對方給的 pipe 可以讓讀的一方一直等）。
- **誰送得出**：能附 handle 的一端（host）在任何通道上都送得出；child 只在 `Config::child_attaches_platform_handles` 的通道上、而且平台讓它附時（Linux、`local`）。另外的是 `SendError::Refused`，通道照常。一則訊息最多 `MAX_HANDLES`（16）個，和檔案、通道的一端算在一起。
- **收的一端只當成它**：codec 用自己的名字和自己的 thread-local 交接，值說是檔案的 handle 不會變成 `PlatformHandle`，反過來也不會。
- **送出去的值還是這一端的**：對方拿到的是同一個東西的另一個 handle（Linux 上是 `SCM_RIGHTS` 給的另一個 fd），兩邊各自關。
- **哪個平台交得了**：host 往 child 和檔案一樣（三個平台和 `local`）；child 往 host 只有 Linux（fd 只經過 `SCM_RIGHTS`，kernel 搬的）和 `local`。macOS 上 right 也是 kernel 搬的，但現在沒有人要 child 交東西給 host，先不開；Windows 上 handle 是 host 寫進 child 的數值，child 的位元組沒有附 handle 的表頭，要 host 從 child 複製出來，這一層沒有做。

## `channel_end`

（host 讓兩個 child 直接講話用的是 `endpoint::DirectEnd`，見「直接通道：兩個互不信任的對端」。）

跟著訊息過去的通道的一端（Mojo 在訊息裡帶的 message pipe handle：`PendingRemote`、`PendingReceiver`）：host 在一條通道旁邊再開一條到同一個對端的，自己留一端，另一端交給對端。給不能排在別的訊息後面、要由另一條 thread 讀的東西用。

```rust
// host：自己的一端（能附 handle 的那一端）是通道，對端的一端放進訊息
let (channel, theirs) = to_renderer.channel_to_peer().unwrap();
to_renderer.send(0, &ToRenderer::Connect(theirs))?;
let (link, endpoint) = ipc::endpoint::endpoint(channel, config);   // 交給另一條 thread 的 IoLoop

// 收的一端：解碼出來的值裡是它的那一端，變成一個端點
let ToRenderer::Connect(end) = message.decode()? else { /* ... */ };
let (link, endpoint) = ipc::endpoint::endpoint(end.into_channel().unwrap(), config);
io.serve(endpoint, handler);
```

- **只有 host 開得了**：`Link::channel_to_peer` 只在這一端能附 handle（`Config::may_attach`）時回兩端，另外的回 `None`；對端拿到的那一端交不出去（`SendError::Refused`，那一端跟著丟掉）。
- **能附 handle 的一端從來不過去**：回來的是 host 自己的通道，不是放得進訊息的值。兩個 child 之間要通道時，兩端都不能附（`Link::direct_channel`）。
- **兩條各走各的**：一條結束了另一條照常。
- **同一個 process 裡的也有**：`ipc::platform::channel_to_self` 回的和 `channel_to_peer` 一樣（這一端的通道、要交出去的一端），兩端都在這個 process 裡。給有時是自己的 process、有時是這個 process 的 thread 的對端用：拿到之後兩種走同一段程式。
- **新的通道和第一條一樣**：host 那一端能附 handle、建 region、開管道，用 `may_attach` 的 `Config` 建端點，對端不能；訊息、region、管道兩個方向都走，信任誰也和第一條一樣（`crates/ipc/soundness.md` 的「信任誰」）。
- **一端只過去一次**：值裡的那一端交給訊息之後就不在值裡了，別的序列化器（JSON、純 postcard）拿不到它，值留著那一端。收的一端的值裡是它自己的一端，`into_channel` 一次變成那個平台的通道。
- **在路上沒了也聽得到**：一端在 host 的佇列裡、在 kernel 裡、在收的一端的值裡（沒變成通道就丟掉），那一端沒了的時候，另一端都收到「對方不在了」一次；host 不留一份，所以它活著不會讓那條通道看起來還在。macOS 上 child 還沒向 rendezvous 拿它自己那一端就結束時，送給它的一端在 host 替它留著的 port 的佇列裡，host 說 child 不在了（`child_gone`）時才跟著放掉。
- **一端佔幾個 handle 看平台**：Linux 和 `local` 一個；macOS 兩個（它的 port 的 receive right 和通往對方的 send right）；Windows 一個（pipe 的一端）。都算在一則訊息最多 `MAX_HANDLES`（16）個裡。
- **哪個平台交得了**：三個平台（`platform::linux::channel`、`platform::macos::channel`、`platform::windows::channel`）和同一個 process 裡的 `local`。

## `getter`

留在送的一端、收的一端要時才拉的位元組（Chromium 的 `network.mojom.DataPipeGetter`，`blink::BlobDataItem` 放在上傳的 body 裡的那一種）：renderer 送給 Browser 的大內容（上傳的 body、`Blob`）不放進訊息，Browser 每一次要時（每一次嘗試送出請求、存進 blob storage）拉一次。

```rust
// renderer：位元組留在這裡，訊息裡只有編號和長度
link.send(destination, &Upload { body: Getter::new(bytes) })?;

// Browser：每一次要時拉一次，拿到一條管道
let Upload { body } = message.decode()?;
let mut consumer = body.read(0, body.len())?;   // 或任何一段：body.read(offset, len)
// 讀到 Done 之後比對讀到的量和 body.len()
```

- **同一個 `Getter` 可以拉很多次、拉任何一段**：每一次是一條新的管道，各自從頭讀那一段。拉的範圍不在 getter 裡面是 `ReadError::OutOfRange`，拉取用的 ring 到了上限是 `ReadError::Refused`。
- **自己做的 `Getter`**（`Getter::new`）拉的是自己的位元組：不經過通道，回來的是已經寫好、結束的管道。renderer 那一側測試和同一個 process 的路用它。它的位元組也拿得到（`Getter::own_bytes`，對方的是 `None`），給要在送的一端看內容的人（DevTools 的 `postData`）。
- **相等是同一個 getter**：一個和它的 clone 相等，同樣位元組的兩個 getter 不相等（各自放掉）。訊息的型別因此可以照樣 derive `PartialEq`。
- **對方的 `Getter` 不能再送出去**：序列化會被拒絕（它的位元組在對方那裡，這一端沒有）。
- **只有 `codec` 序列化得了**：別的格式序列化或讀出它會被拒絕。做法同 `data_pipe::Consumer`：保留的名字（`$ipc::getter::Getter`）加上一個 thread-local。
- 過通道的那一段在 `endpoint` 的「getter」。

## `relay_bytes`

一個對端經過這一端送給另一個對端的位元組（`postMessage` 的內容：renderer 送給 Browser、Browser 轉給另一個 renderer）。有 region 時走 region，沒有時不排在任何訊息的佇列裡：送的 renderer 留著（getter），Browser 轉的時候給它一個號碼，之後由上一層把內容用一條自己的管道、在另一則提到那個號碼的訊息裡送，收的 renderer 等那則訊息。Chromium 的 `BigBuffer` 每次在一塊新的共用記憶體裡過去，沒有上限；這裡只用通道已有的 region，沒有就不在佇列裡等。

```rust
// renderer：照樣送，有 region 就在 region，沒有就留在這裡（getter），同時要一塊
link.send(destination, &Post { data: RelayBytes::from(bytes) })?;

// Browser：每條到 renderer 的通道一個 pender（只能設一次）
link.set_pender(pender.clone());
link.send(destination, &post)?;   // 沒有空的 region 時交給 pender，訊息裡是號碼
// pender.sent(&[id]) 之後：在另一則訊息裡送 pended.open()? 這條管道

// 收的 renderer：post.data.pending() 是 Some(id) 時，等提到 id 的那則訊息
```

- **`RelayBytes` 是四種之一**：這個 process 的位元組、region 裡的（`buffer()` 是 `Some`）、對方的 getter（`is_pulled()`，只在 Browser）、之後才到的（`pending()` 是號碼，只在 renderer）。`len()` 四種都有。之後才到的不能再送出去，getter 只能轉給 pender；`postcard` 這種別的格式只寫得了這個 process 的位元組（寫成位元組）。
- **`Pender`**（`Link::set_pender`）：Browser 為一條通道設。`pend` 收下一段位元組、回號碼，或把它還回來（那則訊息裡的 region 就放進訊息、getter 就送不出去）；`unpend` 是那則訊息沒送出去，還回那個號碼收下的；`sent` 是那則訊息送出去了，那些號碼的內容從現在起可以送。前兩個在通道的鎖底下被呼叫：只能記下來，不能送訊息、不能等、不能放掉位元組（放掉會告訴它的對端）；還回來的由 `endpoint` 在放開鎖之後放掉。`sent` 在放開鎖之後。
- **`Pended`**：一段收下的位元組（對方寫的 region，或對方的 getter）。`len()`、`from()`（它從哪一條通道來：那條的 `Link::unique`，排程照它分）、`is_pulled()`（getter 的；region 的在那個對端不在之後也讀得到，這一端 map 著）、`open()`（一條讀它的管道：region 的照上面 `data_pipe` 說的，一次最多 512 KiB；getter 的是一次拉取，可能 `ReadError::Refused`）。可以打開很多次，每條都是全部；管道自己拿著它要的（region、拉取在對端的那一段），`Pended` 放掉之後照樣讀得完。`clone()` 很便宜（同一段位元組）：最後一份放掉時才告訴對端可以放掉，所以要對端在拉取讀完之前不放（例如它結束前等它的 getter）的，讓管道拿著一份。
- **只有 Browser 給號碼**：renderer 收到 getter 是壞訊息（同 `getter`），Browser 收到「之後才到」的也是（`Resolve::pending` 回 `Rejected`）；號碼是誰的、有沒有重複由上一層管。
- **轉交用的 getter 另外算**（`Place::relay_getter`、`Resolve::relay_getter`，預設和 `getter` 一樣）：送的一端 `Link::relay_getters()` 是其中對方還沒放掉的幾個，`Link::wait_relay_getters(deadline)` 等到它們都被放掉、通道結束或到期限（回還剩幾個）；收的一端 `Link::relay_getters_held()` 是它手上的幾個。renderer 結束前等它們（Browser 拉完它最後送出的內容），Browser 在它卸載時、手上還有時多等它；上傳的 body 這種別的 getter 不算，不讓關掉的分頁的上傳繼續。

## `local`

同一個 process 裡的 `Platform`：兩端各在一條 thread 上，一端寫的原樣交給另一端，region 是一般配置的記憶體（`HeapMemory`），handle 是 region、開著的檔案或通道的一端本身（`local::Handle`）。端點的測試和 fuzzer 跑在它上面，Miri 也跑得起來。`pair(room)` 的 `room` 是一端最多堆多少位元組沒讀（測傳輸沒有空間的情況）。`LocalWaiter` 是它的 `Waiter`：等好幾個這樣的一端，輪流看，一條很忙的不會讓別條一直等。`poll` 是不等、只看一端的版本，測試用它一步一步推（叫醒不經過它：手動推的測試自己用 `Link::on_wake` 接）。`Child` 是一個 host 的對端，只收 host 交給它的直接通道的一端（那一端要跨過它自己的通道，才做得成端點）：測直接通道上面的東西的用它當兩個 child（`protocol`、`viz`、`browser` 的測試和 fuzzer）。

## `platform`

每個作業系統為通道做的事（Chromium 的 `mojo/core/platform` 和 `base/memory/platform_shared_memory_region_*`）：搬位元組和 handle、等、建和 map 共用記憶體。裡面沒有判斷，薄到可以逐行看：系統呼叫是工具看不進去的。

host 和 child 怎麼各拿到一端，每個平台都是同樣的三個函式：

```rust
// host
let (child, channel) = ipc::platform::spawn(&mut command)?;   // channel：ipc::platform::Channel
let (link, endpoint) = ipc::endpoint::endpoint(channel, config);
// ...看到 child 結束時：
ipc::platform::child_gone(child.id());

// child
let channel = ipc::platform::inherited()?;
```

- `spawn` 啟動 child，回來 child 和 host 這一端。child 那一端怎麼過去是平台的事：macOS 上 child 繼承不了 port，所以留在這個 process 的 rendezvous server（`Server::global()`）等它來拿；Linux 上 child 繼承那一端的 fd（下面的 `platform::linux::channel`）。`spawn` 用過的 `Command` 不要再拿來啟動別的。Windows 上 child 也不會活得比這個 process 久（下面的 `platform::windows::channel`）；另外兩個平台上 child 要自己聽到通道斷了而結束（下一條）。
- `spawn_with_pipe` 和 `inherited_pipe`（`platform/pipe.rs`；Chromium 的 `DevToolsPipeHandler`、`AdoptPipes` 和 `LaunchOptions::fds_to_remap`）：被一條 pipe 驅動的 process（像 Chrome 的 `--remote-debugging-pipe`）怎麼拿到兩端，和通道無關。macOS 和 Linux 上是 fd 3（它讀的）和 4（它寫的）：`spawn_with_pipe` 用 `std::io::pipe()` 建兩對（close-on-exec），號碼是 3 或 4 的先搬到 5 以上，在 `pre_exec` 裡 `dup2` 到 3、4（新的號碼沒有 close-on-exec，原本的在 exec 時關掉），啟動完關掉自己手上 child 的那兩端；Node、Python 的 `pass_fds` 和 shell 的 `3<&N 4>&M` 也一樣交給它。Windows 上是 `--remote-debugging-io-pipes=<讀>,<寫>` 指名的兩個可繼承的 handle：`spawn_with_pipe` 把這個開關加在 `Command` 的參數最後，設成可繼承、啟動、關掉自己的那一份，這一段和通道的 `spawn` 共用一把鎖。`inherited_pipe(io_pipes)` 收呼叫的人解析好的開關的值（只有 Windows 看它，macOS 和 Linux 照 Chromium 不管它說什麼，照樣讀 3、4），一個 process 只問一次（不管結果）：確認兩端是 pipe（macOS 和 Linux 上 socket 也算：Node 的 stdio 是 socketpair），收下、設成 close-on-exec 或不可繼承，之後啟動的 process 都拿不到；不成時回 `InheritError` 說為什麼（沒開著、不是 pipe、Windows 上沒有或不對的開關、問過了）。macOS 和 Linux 上要在這個 process 開任何東西之前呼叫：3、4 沒開著時，之後開的東西會拿到這兩個號碼。上面說什麼是呼叫的人的事。
- `available_disk_space`（`platform/unix.rs`、`platform/windows/disk.rs`；Chromium 的 `base::SysInfo::AmountOfFreeDiskSpace`）：路徑所在的磁碟這個使用者還能用多少 bytes。macOS 和 Linux 是 `statvfs` 的 `f_bavail` 乘 `f_frsize`（`rustix`，沒有自己的 `unsafe`），Windows 是 `GetDiskFreeSpaceExW` 給呼叫的人的那個數（算進 quota）。給 `net` 的 HTTP cache 照 Chromium 的 `PreferredCacheSize` 算它的大小；和通道無關，放在這裡是因為系統呼叫只在這一層。`total_disk_space`（`AmountOfTotalDiskSpace`）是同一個呼叫說的總共多大（`f_blocks`；Windows 也算進 quota），給 `navigator.storage.estimate()` 的 `quota` 和 IndexedDB 縮檔前看空間夠不夠。
- `raise_thread_for_audio`（`platform/macos/thread.rs`、`platform/windows/thread.rs`；Chromium 的 `ThreadType::kRealtimeAudio`）：聲音在等的 thread 一開始呼叫，之後電腦再忙，一被叫醒就跑。macOS 是即時的（`THREAD_TIME_CONSTRAINT_POLICY`：每 10 ms 用 1 ms、3 ms 內做完），Windows 是 `THREAD_PRIORITY_TIME_CRITICAL`，都不用權限；系統不肯時記一筆、照原本的跑。Linux 上什麼都不做。這種 thread 每次只能做很少的事：別的都在等它。
- `terminate_current_process_immediately`（`platform/unix.rs` 的 `_exit`、`platform/windows/process.rs` 的 `TerminateProcess`；Chromium 的 `base::Process::TerminateCurrentProcessImmediately`）：當場結束這個 process，給 host 不在了的 child 從它的 IO thread 呼叫（macOS 和 Linux），也是 machopo 的 Browser 和 renderer process 收尾完之後結束的方法，和 V8 用完記憶體時結束 process 的方法（`bindings` 的 `oom`）。不 unwind、不跑 exit handler、不 flush 緩衝區，所以其他 thread 在做什麼都沒關係（卡在不會結束的迴圈裡的也一樣）；`std::process::exit` 會在其他 thread 還在跑的時候跑 exit handler，不能用在這裡。child 自己關掉通道時（`Gone::Closed`）不要呼叫它：那是 child 正常收尾的路。
- `process_memory`（`platform/process_memory.rs`；Chromium 的 `os_metrics_*.cc`）：一個 process（給 pid）現在佔系統多少記憶體，和它最高的時候；不在了是 `None`。macOS 是 `phys_footprint`（「活動監視器」的那一種），Linux 是 `RssAnon` 加 `VmSwap`，Windows 是 private bytes。三個平台的定義不同，不拿來互相比。由 Browser 讀：在 sandbox 裡的 process 讀不到別人的。
- `on_shutdown_signals`（`platform/unix.rs`；Chromium 的 `InstallShutdownSignalHandlers` 和 `ShutdownDetector`）：從現在起收到的每個 SIGTERM、SIGINT、SIGHUP，在自己的 thread 上呼叫 callback。handler 只把訊號的號碼寫進一對 socket 的一端（nonblocking；滿了就丟），thread 讀另一端；繼承來就是忽略的不接；一個 process 只能呼叫一次。Windows 上什麼都不做（console 的 Ctrl+C 照舊立刻結束）。
- `child_gone`：child 還沒拿它那一端就結束時，macOS 的 kernel 不會告訴 host（那一端還替它留著），要 host 自己說；說了之後 host 這一端就收到「對方不在了」。拿過的 child、kernel 自己會說的平台（Linux：host 在 child 啟動之後就不拿著它那一端），它什麼都不做。
- **平台要自己守的一條**（`Platform` 的說明）：交給端點的 handle 一定是 kernel 為這則訊息搬進來的，不能是對方寫的數值。handle 以數值走在位元組裡的平台（送的一方把它複製進收的一方），對方不能附 handle 時，那個數值不看、一個 handle 都不交上去，說自己有 handle 的訊息由核心拒絕（壞訊息）：數值指的是這個 process 自己的 handle，而且是對方挑的。

### `platform::macos::fileport`

開著的檔案在 Mach 訊息裡是一個 fileport：代表那個開著的檔案的 port（Chromium 的 `ChannelMac` 也這樣交 descriptor）。`make_port(&file)` 給一個 send right，訊息把它搬給對方；對方 `make_file(&right)` 拿到自己的 descriptor（kernel 設好 close-on-exec）。port 自己拿著開著的檔案：送的一方的 descriptor 關掉、檔案改名或刪掉都不影響，開的方式照原本的（只能讀的就只能讀）。不是 fileport 的 right（region 的 memory entry）做不出檔案，fileport 也 map 不成 region。兩個函式是 kernel 的私有 API（`<sys/fileport.h>` 不在 SDK 裡），自己宣告。

### `platform::macos::memory`

共用記憶體是 Mach 的 memory entry：一個 port 代表那塊記憶體，沒有名字、沒有檔案描述子，也不能改大小。

```rust
// 建的一端寫、對方只能讀（Chromium 的 ReadOnlySharedMemoryRegion）
let (mine, handle) = memory::create(len, false)?;   // mine 可寫；handle 只有讀的權限
// 對方寫（Chromium 的 UnsafeSharedMemoryRegion）
let (mine, handle) = memory::create(len, true)?;    // mine 只 map 成唯讀；handle 可寫
// 一個對端寫、另一個對端讀（通道）
let (mine, writers, readers) = memory::create_lane(len)?;  // mine 唯讀；writers 可寫；readers 只有讀的權限
// 收到 handle 的一端
let theirs = memory::map(&handle, len, writable)?;
```

- 一般的 region 只有前兩種。Chromium 的第三種（可寫、能轉成唯讀一次）不做：只有 Browser 建 region，沒有那種轉手。
- **只能讀的 handle** 是對建的一端自己的 mapping 另建的、只有讀權限的 entry；kernel 不讓它 map 成可寫。能寫的那個 right 不離開 `create`。
- **唯讀的 mapping 一直是唯讀的**：map 時最大的保護就是現在的保護，之後改不成可寫。
- **通道的 region**（`create_lane`）：一塊新的記憶體，可寫的 entry 給寫的對端，host 自己 map 成唯讀，從那一份另建只有讀權限的 entry 給讀的對端。權限是每個 entry 自己的（Linux 的 seal 是整個檔案的），所以三樣一次建好，讀的那個 entry 只是等寫的對端說 map 好了才交出去；host 的那一份和讀的對端的一樣，之後改不成可寫。
- **長度要是整頁**（region 的那幾種長度都是）：kernel 會把長度進位，進位過的不是要的那一塊，不建。map 可以少於整塊（它的開頭），不能多。
- `Mapping`：drop 時解除，實作 `Memory`。region 的 handle 是一個 `SendRight`（下面）。

### `platform::macos::port`

這個 task 拿著的 Mach port 的 right，每一種 drop 時放掉：忘了放的 handle 是一個永遠不死的 port，對方就永遠不知道通道結束了。

- `SendRight`：送訊息的對象，也是 region 和檔案的 handle。
- `SendOnceRight`：回一次答案用的。沒用就 drop 的話，kernel 會告訴那個 port 的主人「不會有答案了」。
- `ReceiveRight`：一個 port 本身。`new` 建一個、`make_send` 做出通往它的 send right、`tell_when_no_senders` 請 kernel 在沒有 send right 剩下時通知、`raise_queue_limit` 把佇列從 5 則開到 1024 則。drop 時 port 就死了，通往它的 send right 變成 dead name。
- `SendRight` 的兩種通知：`tell_when_dead`（那個 port 死了；對已經死掉的名字登記會失敗）、`tell_when_sendable`（那個 port 的佇列有空間了）。dead-name 的通知會多給那個名字一個計數，`dead_name_told` 放掉它。
- `PortSet`：好幾個 port 當成一個來收。
- `Right`：訊息從一個 task 帶到另一個 task 的 right（`Send` 或 `Receive`）。
- `into_raw` 給要把 right 搬進訊息的地方；`from_raw` 是 `unsafe`。

### `platform::macos::message`

一則 Mach 訊息，手動排出來、拆開（kernel 的結構是 4 bytes 對齊的，`#[repr(C)]` 排不出來）：header；帶 right 時是 descriptor 的數量和每個 right 一個 port descriptor；然後是 body（長度加位元組，補到 4 的倍數）。

```rust
let mut buffer = message::Buffer::for_body(max_body);
message::send(&mut buffer, To::Port(&to), reply, id, body, rights, timeout)?;
let received = message::receive(&mut buffer, port.name(), timeout)?;
// received.id、received.reply、received.rights、received.sender.pid()、buffer.body(&received)
```

- **誰送的是 kernel 說的**：每一則收到的訊息都帶 audit token，`Sender::pid()` 是送的那個 process，kernel 自己是 0。送的一方改不了。
- **right 不會掉**：送出去的歸 kernel；沒送成的（對方的 port 死了、佇列滿了又不等、太大）當場放掉。收到的歸收的一方，包成會自己放掉的型別。
- **排法不對的訊息整則毀掉**：body 聲稱比訊息長、out-of-line 的記憶體或 port 陣列、不是 send 也不是 receive 的 right、超過 16 個 right、不是「回一次」的 reply right，都是 `Malformed`，它帶來的 right 和記憶體全部放掉（`mach_msg_destroy`），不會先拿一半。
- **body 內嵌或 out-of-line**：`Buffer::for_body(n)` 只收發內嵌的，上限就是 `n`。`Buffer::with_out_of_line(inline, most)` 的 body 超過 `inline` 時走 out-of-line，最多 `most`：body 先複製進只裝這一則的記憶體（`mach_vm_allocate`），kernel 把那一塊 map 進收的一方，送完就從送的一方解除。不直接 map 呼叫的人的記憶體（Chromium 的 `ChannelMac` 是直接 map）：map 出去過的記憶體，它所在的那一整塊之後用 `MADV_FREE_REUSABLE` 還不掉（呼叫成功，但什麼都沒還），mimalloc 的一塊是 128 MiB，等於送一則大訊息，那一塊裡之後空出來的都留到 process 結束。收到超過 `most` 的、兩塊的、內嵌和 out-of-line 同時有的，都是 `Malformed`。收到的那一塊是收的一方自己的（送的一方之後改不到），跟著 `Received` 一起解除。
- **`try_send`**：不等的送，send right 用複製的，receive right 用搬的（它沒有複本）。送出去了，right 都是訊息的，給的 vector 清空。佇列滿了回 `TimedOut`，right 都還是呼叫的人的，照原來的順序留在 vector 裡。kernel 在送失敗時會把訊息「退回」成收到的樣子（每個 right 多一個計數、搬的 right 在這個 task 裡重新取名字、out-of-line 的記憶體重新 map 一份）：receive right 照退回的訊息上的名字包回來、在訊息裡改成空的名字，再對緩衝區呼叫 `mach_msg_destroy`，把其餘退回來的放掉。對方的 port 已經死了時 kernel 什麼都沒拿，訊息原樣，receive right 還是原來的名字；`mach_msg_destroy` 不放複製的 right。
- 比緩衝區長的訊息：kernel 從 port 上拿掉、毀掉，回 `TooLarge`。
- `Received::port`：訊息到的是哪一個 port（在 port set 上收的時候用）。

### `platform::macos::channel`

通道的一端（Chromium 的 `ChannelMac`），實作端點要的 `Platform`：這一端的 receive port，加上通往對方的 send right。

```rust
// host：child 啟動之後
let (channel, rights) = Channel::pair(child.id())?;
server.register(child.id(), rights);
let (link, endpoint) = ipc::endpoint::endpoint(channel, config);

// child
let rights = rendezvous::fetch(host_pid, wait)?;
let channel = Channel::from_rights(rights, host_pid)?;
```

- **核心的一則訊息是一則 Mach 訊息**，整則或沒有：64 KiB（`INLINE_MAX`）以下內嵌，以上 out-of-line。從這個長度起兩種一樣快（2027-01-02 在 Apple M4 上量，送出、收到、讀完一次：64 KiB 8.0 和 8.6 µs，1 MiB 都是 98 µs），所以內嵌的不用再長：每個收送的緩衝區都和它一樣大。不切。handle 是 `Right`：send right（region 的 memory entry、檔案的 fileport、一端通往對方的 right），或一端的 port（receive right）。
- **IO thread 等一個 port set**（`PortWaiter`，這個平台的 `Waiter`）：每條通道這一端的 port（對方的訊息和 kernel 關於它的通知都到這裡）都加進去，再加一個只有自己能寫的叫醒用的 port。收到的訊息說它到的是哪一個 port，就知道是哪一條通道的。叫醒是先設旗標、再送一則到叫醒的 port；每次等之前先看旗標，所以叫醒的 port 滿了也不會漏。接收的緩衝區整條 thread 一個。
- 比緩衝區長的內嵌訊息被 kernel 毀掉時不知道是哪一條通道的，略過；那條通道之後的訊息序號不連續，那時才關掉。只有惡意的對端會送（我們自己超過 64 KiB 的走 out-of-line）。
- **送不等**：佇列滿了（port 的佇列開到 1024 則）就回 `WouldBlock`，並請 kernel 在有空間時通知（`MACH_NOTIFY_SEND_POSSIBLE`；登記的當下已經有空間的話它立刻通知），通知到了是 `Event::Writable`。
- **對方不在了**：對方的 port 死了（dead-name）或通往這一端的 right 都沒了（no-senders），任一個都是 `Event::PeerGone`。
- **誰送的看 kernel**：只收對方的訊息。一開始照 pid，第一則到了之後記下它的整個 audit token，之後每一則都要一模一樣。從訊息來的一端不知道對方的 pid：第一則（kernel 的通知另外認）的 audit token 就是對方，和 Chromium 的 `ChannelMac` 記下 handshake 的送的人一樣。那個 port 唯一的 send right 是 host 建的、跟著對方那一端過去，搶先送的人只能是從對方拿到它的，對方自己也送得出一樣的東西。通知只認 kernel 送的（pid 是 0）；對方送一則 id 和通知一樣的訊息沒有任何效果。不是對方送的、id 不對的，都丟掉，通道照常。
- **不是訊息的東西**（比緩衝區長、排法不對）只有對方送得進來，當成對方不在了。
- 收到的 receive right 也是 handle，只有一端收它：region 和檔案只收 send right（`map`、`file` 對 receive right 回 `None`，是壞訊息），一端剛好是一個 receive right 再一個 send right（`end`）。
- **跟著訊息過去的一端**（`PendingEnd`）：`ends` 建兩個 port、各做一個 send right，交叉配成兩端，四個 right 都跟著兩端出去，host 不留；`send_end` 是它的 port 和通往對方的 right。變成通道時（`channel`）才登記兩種通知；對方的 port 已經死了（登記失敗）時，那條通道一開始就是對方不在了：IO thread 加入它時第一件事是 `PeerGone`（和 socket 一讀就讀到結尾一樣），寫入回 `Closed`。
- `shut` 放掉通往對方的 right 和自己的 port，對方的 kernel 各通知一次。

### `platform::macos::rendezvous`

child 怎麼拿到它的 port（Chromium 的 `MachPortRendezvous`）：child 繼承不了 Mach port，所以 host 向 launchd 的 bootstrap 登記一個 server，名字帶自己的 pid（`org.machopo.MachPortRendezvousServer.<pid>`）；child 用 parent 的 pid 拼出名字、查到、發問；server 照 kernel 給的 audit token（不是照 child 說的任何話）把登記在那個 pid 底下的 right 交出去，只交一次。

```rust
// host：一個 process 一個，一直開著
let server = rendezvous::Server::start()?;
let child = Command::new(exe).spawn()?;
server.register(child.id(), vec![Right::Receive(its_port), Right::Send(to_ours)]);

// child
let rights = rendezvous::fetch(std::os::unix::process::parent_id(), wait)?;
```

- **child 可以比登記早問**（host 要等 child 啟動了才知道它的 pid）：問題留著，`register` 時當場回答。
- **沒有登記的 process 什麼都拿不到**：它的問題一直等，`fetch` 逾時（`TimedOut`）。等著的問題最多 64 個，超過就拒絕最舊的；同一個 process 再問一次，前一個問題就被拒絕。
- **回答過的再問會被拒絕**（`Refused`），不是等。同一個 pid 重新 `register`（pid 被新的 child 重用）之後可以再回答。
- **只回答「問題」**：id 對、沒有內容、沒有帶 right、有回答用的 port。其他的丟掉，帶來的 right 放掉。
- `forget(pid)`：child 還沒問就不在了的時候，收回登記的 right。
- `fetch` 的錯誤：`NoServer`（查不到那個 host 的 server）、`Refused`、`TimedOut`、`Failed`。

### `platform::linux::channel`

通道的一端（Chromium 的 `ChannelPosix`）是一條 Unix stream socket：核心的訊息是串流裡的位元組，寫多少算多少、讀到多少交多少，訊息由核心自己切出來。handle 是 fd（region 的 memfd、開著的檔案、`PlatformHandle`），跟著它那一則的位元組走（`SCM_RIGHTS`）；child 也交得出 `PlatformHandle`（`CHILD_ATTACHES_PLATFORM_HANDLES`），因為 host 收到的 fd 一定是 kernel 搬進來的。對方拿到的是同一個開著的檔案（同一個 offset、同樣只能讀），不是路徑；收到的是 region 還是檔案，照 host 的值說的（和 Windows 一樣），不是檔案的 fd 在 `ReadOnlyFile::map` map 不成，不是 region 的（沒有封住不能縮短的）`map` 不收。

- **child 怎麼拿到它那一端**：`spawn` 用 `socketpair` 建兩端（都是 close-on-exec），在 `Command` 的 `pre_exec` 裡，也就是 fork 之後、exec 之前、只在 child 的 process 裡，拿掉 child 那一端的 close-on-exec，號碼放在環境變數 `MACHOPO_IPC_FD`。所以只有這個 child 繼承到，同時啟動的別的 child 拿不到；host 開著的別的東西（其他 child 的通道、region）它也拿不到。`inherited` 讀環境變數，確認那個號碼是 `AF_UNIX` 的 stream socket（0、1、2 不算），收下、重新設 close-on-exec；只拿一次。變數留在 child 的環境裡（在 Linux 上拿掉它只有沒有別的 thread 時才安全），它啟動的 process 看得到，但那個號碼在那裡是關著的，拿不到通道。
- **在自己的 user 和 network namespace 裡啟動**（`spawn_in`、`spawn_reading_errors` 給了 `Sandbox` 時：Linux 上它是 `sunaba::linux::Namespaces`）：同一個 `pre_exec` 裡，在拿掉 close-on-exec 之前呼叫 `Namespaces::enter`（只做事先備好內容的系統呼叫）；它失敗時 child 不 exec，`spawn` 回錯誤。能不能用是啟動的一方事先問 `Namespaces::available` 的。
  - 號碼不是秘密：fd 只在自己的 process 裡有意義。不放在命令列：child 可能是有自己參數的程式（測試的 child 就是）。
  - 不 dup2 到別的號碼：dup2 會悄悄關掉目標號碼上原本的 fd，來源和目標同號時又什麼都不做。
  - `pre_exec` 的 closure 留在 `Command` 裡，所以那個 `Command` 不能再用：再啟動一次，它會把那個號碼上當時的 fd 交出去。
- **寫**：`sendmsg`，不等（`MSG_DONTWAIT`），對方不在了不要 signal（`MSG_NOSIGNAL`）。寫進去多少回多少；fd 跟著第一個位元組走，寫進去了這一端的就關掉。一則最多 16 個 fd（核心的上限），多的不送。
- **等**：`EpollWaiter` 是一個 level-triggered 的 epoll，裡面是每條通道的 socket 和一個 eventfd（`interrupter` 寫它；寫幾次都只打斷一次）。`epoll_wait` 一次最多拿 16 個事件，每次 `wait` 交出一個、對那條通道做一次 `recvmsg`，讀進 waiter 的 256 KiB 的緩衝區借出去；沒讀完的 epoll 會再說。
- **「可寫」只在寫入被擋之後才等**：socket 幾乎一直有空間，一直等的話 epoll 不停地醒。`write` 碰到 `EAGAIN` 時，在當下那條 thread 上把這條 socket 在 epoll 裡的登記加上「可寫」；IO thread 被告知一次就拿掉。通道和 waiter 為此共用 epoll 的 fd（`Arc`：waiter 先結束時 fd 還在，寫的 thread 不會改到別人的 fd）。還沒有 waiter 的通道被擋過，加入時就帶著「可寫」。鎖的順序：`write` 是在核心的鎖裡被呼叫的，再拿通道自己的；所以拿著通道的鎖時不呼叫核心。
- **對方不在了**是讀到串流的結尾或讀出錯；不看 epoll 的 hang-up，所以對方關掉之前送的都先交出去。
- **收到的 fd** 帶 close-on-exec（`MSG_CMSG_CLOEXEC`）。一次讀到超過 16 個、或 kernel 說有 fd 放不下（`MSG_CTRUNC`），就當成對方不在了。控制資料的緩衝區大小不是那個上限：它會進位，多一兩個也放得下，所以另外數。
- **緩衝區用 kernel 的預設**：量過，Linux 上把 `SO_SNDBUF` 設大沒有差別，`SO_RCVBUF` 對 Unix socket 沒有作用。socket 也不設成 non-blocking：每次讀寫自己說不等。
- `shut` 是 `shutdown(SHUT_RDWR)`：對方讀到結尾，它的寫入被拒絕。一條通道只能有一個 waiter；shut 過的不能再加入。
- **交給 child 的通道的一端**（`Link::channel_to_peer`、`Link::direct_channel`）：`socketpair` 建的兩端，跟著訊息過去的是那一端的 fd 本身（一個 handle），寫出去之後這一端就關掉，host 不留一份；收的一端只收剛好一個 Unix stream socket 的 fd，其他的是 `Rejected`。還沒寫出去的在 host 的佇列裡，通道結束時跟著佇列丟掉；寫出去、對方還沒讀的由 kernel 拿著，收的 socket 關掉時跟著放掉。所以一端在路上的任何時候它沒了，另一端都讀到串流的結尾。
- `Channel::pair()`：同一個 process 裡的兩端，測試用。

### `platform::linux::memory`

共用記憶體是 memfd：一個沒有名字的檔案，建好就封住（seal）它的長度。API 和 macOS 的那一份同一個形狀，handle 是 `OwnedFd`：

```rust
let (mine, handle) = memory::create(len, false)?;   // mine 可寫；handle 從此誰都 map 不成可寫
let (mine, handle) = memory::create(len, true)?;    // mine 只 map 成唯讀；handle 可寫
let theirs = memory::map(handle.as_fd(), len, writable)?;
```

- **長度封住**（`F_SEAL_SHRINK`、`F_SEAL_GROW`，最後 `F_SEAL_SEAL` 讓 seal 不能再加）：碰到落在檔案結尾之外的 mapping 不是錯誤，是 process 被結束，所以拿著 fd 的對方不能把檔案縮短。
- **只能讀的 handle** 靠 `F_SEAL_FUTURE_WRITE`：建的一端先 map 好自己可寫的那一份，再封；之後這個檔案不管經過哪個 fd（對方收到的、經過 `/proc/self/fd` 重新開的）都 map 不成可寫、`write` 不進去，唯讀的 mapping 也 `mprotect` 不成可寫。這個 seal 要 Linux 5.1；更舊的 kernel 上 `create(_, false)` 回 `None`。Chromium 交出去的是重新開成唯讀的 fd，靠 sandbox 不讓 renderer 碰 `/proc`；這裡不靠 sandbox。
- **不能執行**（`MFD_NOEXEC_SEAL`，Linux 6.3）：能寫 region 的對方不能在裡面寫一個程式再執行它。kernel 不認得這個旗標（回 `EINVAL`）時不帶它再建一次；不記住，region 很少建。
- **`map` 只 map「不能縮短」的檔案**，並且先確認它夠長（memmap2 給了長度就不看檔案的大小）：先看 seal、再量長度，量到的就不會再變短。所以不管 fd 是誰給的，`map` 不會留下會讓 process 結束的 mapping。長度 0 不 map。
- **通道的 region**（`create_lane`、`seal_for_reader`）：建好時只封長度，host map 一份唯讀的，同一個檔案的 fd 給寫的對端 map 成可寫；它說 map 好了之後才封 `F_SEAL_FUTURE_WRITE`，再把 fd 交給讀的對端。封之前 map 的照舊可寫，之後誰都 map 不成可寫。
- `mmap` 和 `munmap` 經過 memmap2 的 `MmapRaw`（安全的 API，drop 時解除）；其餘是 rustix 的安全呼叫。這一份自己的 `unsafe` 只有 `Mapping` 的 `Memory`。

### `platform::windows::memory`

共用記憶體是 page file 的 section：沒有名字、沒有檔案，也不能改大小。函式和 macOS 的那一組一樣（`create`、`create_lane`、`map`、`Mapping`），region 的 handle 是 std 的 `OwnedHandle`。

- **交出去的 handle 只有 map 的權限**：kernel 給的第一個 handle 還有別的（查詢、刪除、讀存取清單），它不離開 `create`；交出去的是用 `DuplicateHandle` 複製的，對方只能讀的那一種只有 `FILE_MAP_READ`，kernel 不讓它 map 成可寫。
- **換不成權限更多的 handle**：要的權限比來源多時 kernel 照 section 的存取清單檢查，所以 section 建立時給一份誰都不允許的清單，其中一項不讓擁有者改清單（不寫的話擁有者不看清單就能改，而同一個使用者的 process 都是擁有者）。Chromium 的清單是空的，靠 sandbox。
- **收到的 handle 不檢查是哪一種 section**：只有 child 收 handle，給的是 host。之後 child 也能送時，要加 Chromium 做的兩個檢查（不是 image section、權限和說的一致），交出去的 handle 也要留查詢的權限。
- **唯讀的 mapping 一直是唯讀的**：map 成唯讀的 view 之後改不成可寫。改得成 copy-on-write（`PAGE_WRITECOPY`），只能讀的 handle 也 map 得成 copy-on-write 的 view（`FILE_MAP_COPY`），寫進去的都是那個 process 自己的複本，別人讀不到。
- **通道的 region**（`create_lane`）：一個新的 section，從 kernel 給的第一個 handle 複製兩個：可寫的給寫的對端，只有 `FILE_MAP_READ` 的給讀的對端；host 自己 map 成唯讀。權限是每個 handle 自己的（Linux 的 seal 是整個檔案的），所以三樣一次建好，讀的那個 handle 只是等寫的對端說 map 好了才交出去。交出去的時候和別的 handle 一樣，由送的那條通道 duplicate 進讀的對端的 process。
- **不能執行**：section 建成可讀寫的、不可執行的，交出去的 handle 也沒有執行的權限，所以能寫 region 的對方不能在裡面寫一個程式，再讓自己或讀的一方執行它。
- **長度要是整頁**：kernel 建得出任何長度的 section，這裡不建不是整頁的。map 可以少於整塊（它的開頭），不能多；長度 0 在 kernel 是「整塊」的意思，這裡不 map。
- 建立時就向系統預訂整塊的記憶體（commit）；訂不到時沒有 region。
- 交出去的 handle 不被 child 繼承。

### `platform::windows::channel`

通道的一端是一條 named pipe 的一端（Chromium 的 `mojo/core/channel_win.cc`）：讀和寫都是 overlapped 的，完成的通知到 IO thread 的 completion port（`IocpWaiter`，這個平台的 `Waiter`），一個 port 等這個 process 所有的通道。

```rust
let (server, client) = channel::pipe()?;            // 兩端都在這裡建；client 那一端之後交給 child
let host = Channel::host(server, child_process)?;   // child_process：child 的 process handle（借用）
let child = Channel::child(client);                 // 在 child 裡
```

- **為什麼要 completion port**：pipe 滿了的時候寫入在 `write` 回來之後還在 kernel 裡進行，而 Windows 在 thread 結束時取消它發出的 I/O，除非 handle 在 completion port 上。任何 thread 都會送，送完就結束的 thread 不能把訊息帶走。
- **交給迴圈之前不寫**：pipe 要到 `add` 才在 port 上，在那之前 `write` 回 `WouldBlock`，訊息留在核心的佇列；加入時被拒絕過的那一端收到 `Writable`。一個通道只能加入一個 waiter、一次。
- **寫**：一次最多 64 KiB（`RECORD_MAX`，pipe 的緩衝區，host 的連表頭），其餘的核心留著。pipe 有空間時寫入在呼叫裡就完成，下一筆可以馬上寫，不用等 IO thread（pipe 設了「當場完成的不到 port」）；沒有空間時那一筆在 kernel 裡進行，這段時間 `write` 回 `WouldBlock`，它的通知被 IO thread 從 port 取走時，被拒絕過的收到 `Writable`。量過：每筆都等 port 的話，連續送慢 2 倍（一條通道）到 8 倍（四條）。
- **handle 只從 host 往 child**（region 的 section、值裡的開著的檔案和通道的一端）：host 的每次寫入前面有這一層的表頭（後面幾個位元組、幾個 handle，各 `u32`；每個 handle 一個 8 位元組的數值）。host 寫入當下把 handle 複製進 child 的 process（它留的 process handle 只有 `PROCESS_DUP_HANDLE`），數值是 handle 在 child 裡的值；寫入沒發出去時把放進去的從 child 裡關掉。child 那一端照表頭把數值包成 handle（信任 host），handle 跟著那一次寫入的位元組借出去。
- **child 往 host 沒有表頭**：寫的就是核心的位元組，host 讀到什麼原樣借給核心。host 這一側沒有任何一行把位元組變成 handle；child 的訊息說它有 handle 時由核心當成壞訊息。child 那一端被交了 handle 時放掉它們。
- **交給 child 的通道的一端**：`pipe()` 建的一端，不帶任何 process handle（`PendingEnd` 沒有地方放）。**host 的第二條通道**（`Link::channel_to_peer`）：server 那一端是 host 自己的，另外拿一份 host 對這個 child 留的 process handle（一樣只有 `PROCESS_DUP_HANDLE`），照 host 那一端寫和讀；client 那一端交給 child，照 child 那一端。**直接通道的兩端**（`Link::direct_channel`）：兩端都不寫也不解這一層的表頭，不然對方寫的數值會變成自己的 handle。它和第二條通道的 client 那一端都是一個 pipe，看不出來，所以由訊息說是哪一種（`direct_end`）。過去的是那個 handle 本身，host 寫入當下複製進收的 child、自己那一份關掉，不留；收的一端只收剛好一個 pipe，其他的是 `Rejected`。一端還沒寫出去時在 host 的佇列裡，通道結束時跟著丟掉；寫出去了就在收的 child 裡，它結束時 kernel 關掉；寫入沒發出去時 host 從 child 裡關掉。所以一端在路上的任何時候它沒了，另一端的讀都會失敗。
- **讀**：每條通道一塊 64 KiB 的緩衝區（一次寫入的上限），讀在 IO thread 上發出；資料已經在的話當場拿到，不在的話等 port 的通知。child 那一端一次借出一次寫入的位元組（一次讀到好幾筆時一筆一筆借，切到一半的等下一次讀接起來）。
- **一條很忙的通道不讓別條等**：借出一筆之後，下一輪換別條已經有東西的通道；連續 8 輪都在處理已經讀到的之後，一定看一次 port（只看、不等），所以別條通道在 port 裡的通知最多等 8 輪。
- **對方不在了**：讀失敗、讀到 0 個位元組、寫入失敗或少寫、child 收到不合理的表頭（長度 0、超過一次寫入、handle 超過 16 個、數值是 0 或 -1），都是 `Event::PeerGone`，一條通道只報一次。自己 `shut` 的那一端之後什麼都不報。
- **進行中的操作拿著通道**：沒有當場完成的讀寫，kernel 手上有它的 `OVERLAPPED` 和緩衝區，直到它的通知從 port 取走；所以每筆進行中的操作拿著通道內部狀態的一份 `Arc`，waiter 取到通知時才放掉（Chromium 的 `pending_read_`、`pending_write_`）。當場完成的不拿。通道關掉、離開迴圈之後遲到的通知照樣取走、釋放，不報出來。waiter 丟掉時還在進行的不收，那幾塊記憶體不釋放（洩漏是安全的）；`shut` 關掉所有 handle，留下的只有記憶體。
- **`Channel` 的值丟掉就是 `shut`**：waiter 可能還拿著它的內部狀態，handle 不等它。
- **打斷等待**：一個旗標加 `PostQueuedCompletionStatus`，叫很多次只放一筆。
- **child 怎麼拿到它那一端**：`spawn` 建好兩端，把 client 那一端設成可繼承、把它的數值放進 child 的環境變數 `MACHOPO_IPC_CHANNEL`、啟動、關掉自己的那一份；這一段在一把整個 process 共用的鎖底下（`starting_a_child`，`spawn_with_pipe` 也用它），同時啟動的兩個 child 不會互相繼承到對方的。啟動完把變數從呼叫的人的 `Command` 拿掉。`inherited` 讀變數、確認它指的是一個 pipe、把 handle 設回不可繼承、把變數從自己的環境拿掉；一個 process 只拿得到一次。拿掉環境變數在 Windows 上任何時候都可以（系統的呼叫本身容許別的 thread 同時讀）。`child_gone` 什麼都不做：child 結束時它那一端跟著關掉，host 的讀就失敗。
- **繼承的缺口**：標準庫啟動 process 時沒辦法只繼承指定的 handle，所以啟動的那一小段裡，這個 process 在別處（不經過 `spawn`）啟動的 process 也會拿到 client 那一端：它能讀寫通道，而且 child 當掉時 pipe 不斷。現在沒有別處會啟動 process。
- **child 由 `sunaba` 啟動**（`spawn`、`spawn_in`、`spawn_reading_errors`、`spawn_handing`）：`spawn_handing` 另外把幾個開著的檔案交給 child（child 在 sandbox 裡開不了、又要寫的；它用 `inherited_file` 照命令列說的值接手），也可以從空的環境啟動 child、只放命令上設的變數（標準庫的 `Command` 說不出它的環境清空了，所以由呼叫的人說；Chromium 的 `LaunchOptions::clear_environment`）。`sunaba::windows::Command` 自己呼叫 `CreateProcessW`，child 只繼承通道的那一端和 stdout、stderr（標準庫啟動時每個可繼承的 handle 都會被繼承）；`spawn_in` 帶 `Sandbox` 時 child 從一開始就在裡面。所以這裡的 `Child` 是 `sunaba` 的，不是標準庫的（`id`、`kill`、`wait`、`try_wait`）；命令上對 stdout、stderr 的設定不照做，要讀 child 的 stderr 用 `spawn_reading_errors`。`spawn_with_pipe` 還是經過標準庫，兩者之間有鎖（通道的一端要暫時設成可繼承）。
- **child 不比 host 活得久**（`platform/windows/job.rs`；Chromium 的 `sandbox_win.cc` 的 `CreateUnsandboxedJob`）：在 sandbox 裡的 child 有自己的 job，`Child` 丟掉時結束；其餘的 `spawn` 把 child 放進這個 process 的 job（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），job 唯一的 handle 一直不關、不被繼承，所以 host 不管怎麼結束，kernel 都把 child 結束掉（結束的代碼是 0），不需要 child 配合。不經過 `spawn` 啟動的 process 不在裡面。通常只有一個 job；host 在第一個 child 之後被別人放進另一個 job 時，原本的收不了新的 child，這時再建一個，舊的留著。child 已經結束或正在結束時不算錯（被拒絕時最多等 1 秒）；還在跑而放不進去的，`spawn` 結束它、回報錯誤。
- **pipe 的兩端**（`pipe()`）：名字是 pid、序號和亂數，只在函式裡；名字第一次用、只有一個 instance、不收別台機器的、client 那一端沒有再建 instance 的權限、server 不能冒用 client，建好後確認 client 連著；失敗就換名字，最多試 8 次。兩端都不被 child 繼承。

## 複製在 trace 裡

每一處複製訊息的位元組的地方，trace 收 `TRACE` 的 span 時是一個 span，名字是往哪裡複製、`bytes` 欄位是幾個位元組（`src/trace.rs` 的 `copy_span!`：沒開 trace 時只有一次讀取和一個分支，什麼都不建，和 `trace_event` 一樣）。這個 crate 直接用 `tracing`，不依賴 `trace_event`：它將來是自己的 repo（`sanity.py spans` 只放行這一個檔案）。數一條路複製了幾次、複製了多少，就數這些 span。

| span | 在哪裡 |
| --- | --- |
| `ipc::CopyToFrame` | 訊息的位元組放進 frame（`core::channel` 的送出）：每一則訊息都有，多半只有幾十個位元組 |
| `ipc::CopyToMessage` | 值裡的位元組寫進訊息（`codec` 的 inline 的位元組；轉送時從 region 讀出來的） |
| `ipc::CopyFromMessage` | 訊息裡的位元組讀進值（`codec`） |
| `ipc::CopyToRegion` | 位元組放進 region（`core::region` 的 `put`、`put_from`） |
| `ipc::CopyToRing` | 管道的位元組寫進它的 ring（`core::region` 的 `Rings::write`） |
| `ipc::CopyFromRegion` | region 裡的讀出來（`Table::read`；轉送時） |
| `ipc::CopyFromRing` | 管道的位元組從 ring 讀出來（`core::region` 的 `copy_out_of_ring`），在讀那條管道的 thread 上 |
| `ipc::CopyFromSharedBuffer` | `SharedBuffer` 的內容複製出來（`copy_to`、`chunks`） |

一段大的位元組過通道的路是兩次複製（放進 region、讀出來），留在訊息裡的是三次（放進訊息、放進 frame、讀出來）；管道的位元組是兩次（寫進 ring、讀出來）；`SharedBuffer` 是寫的一端直接寫進 region，讀的一端要的時候才複製。

同一種 span 還有建 ring 和放掉 ring 的兩個（不是複製，`bytes` 是 ring 的長度）：`ipc::NewRing`（建一塊管道的 ring）、`ipc::DropRing`（空著的超過備用的量，放掉一塊）。數一個工作量建了幾塊 ring，就數它們。

## `unsafe` 的論證

在 `crates/ipc/soundness.md`：要保證的性質、信任誰、對 kernel 的假設、不變式、每一處 `unsafe` 為什麼安全、修改時要審查什麼。新增或改動一處 `unsafe` 時，程式裡的 `// SAFETY:` 和那份文件一起改。

## 測試

```sh
cargo test -p ipc
```

`src/core/frame.rs` 的單元測試：開頭的每個欄位在哪裡；三則訊息（有 handle 的、空的、兩個 handle 的）一次餵完、在每一個位置切成兩段、一次一個位元組，交出來的都一樣；只留沒到齊的那一則；長度的上限只看開頭就擋（剛好在上限的不擋）；謊報的長度不佔記憶體；長的訊息分很多段到時不會每一段都搬一次，到齊之後接它的緩衝區不留；序號跳號和重複；沒有權限的一端留不下任何 handle（開頭說有、開頭說沒有但附了、開頭說有但沒附）；handle 太多（一則的、堆著沒認領的）和不夠；壞訊息之後什麼都不留、答案不變；最後一個序號之後沒有下一則；`Encoder` 擋掉的不佔序號；兩條 thread 經過一個隨意切位元組的假傳輸（`core/fake.rs`，只在測試裡），收到的照順序、各一次。

`src/core/channel.rs` 的單元測試（用一個記下寫了什麼、照給的空間收的假傳輸）：收得下的當場寫；收不下的照順序等、從停下來的地方接著寫，之後送的排在後面；`flush` 寫到沒有空間為止；一次 `write` 只有一則訊息；佇列剛好到上限可以、超過就關（等著的和 handle 丟掉、IO thread 被叫醒、只聽到一次）；寫的時候對方不在了；這一端自己的錯不動通道；大訊息的緩衝區不留；收到的照順序、帶目的地；不認得的目的地、`sink` 拒絕的、框架擋下來的都關掉通道，後面的不交出去；結束只報告一次、理由是第一個。

```sh
python3 scripts/test.py ipc models   # 通道的 thread 共用的東西在 loom 和 shuttle 底下
```

`core::sync` 在 `--cfg ipc_loom`、`--cfg ipc_shuttle` 時把鎖換成 loom 和 shuttle 的（不用 `loom` 這個 cfg：`ipc` 依賴的 tokio 自己也認它，會拿掉幾個模組、換掉幾處實作，測到的就不是平常編出來的那個 tokio）。loom 的模型（`loom_tests`，每一種交錯都試）：兩條 thread 同時送、第三條補空間和 `flush`，每則各寫一次、完整、序號照順序；送的同時對方不在了，結束只聽到一次、之後送不出去、沒有東西留著；兩條同時送而佇列只放得下一則，剛好一條被拒絕、理由是 `QueueFull`。shuttle 的模型（`shuttle_tests`，隨機的排程各 10000 次）：3 條 thread 各送 12 則長短不一的訊息，傳輸一次只收幾個位元組，一條 thread 補空間和 `flush`，全部寫出來、每條 thread 自己的照順序；同樣的情況中途關掉通道，結束只聽到一次，寫出去的是完整的訊息加上最多一則的開頭，沒有「被告知沒送出去」的訊息。

`src/core/region.rs` 的單元測試（記憶體是 `HeapMemory`，Miri 底下也跑）：長度對到哪一種 region；寫進去的就是對方讀到的；放進最短的放得下的空塊；出去了的在對方讀完之前不會再被寫、被拒絕的那一筆沒有碰到它；還一塊沒出去的、還兩次、不是這個池子的都是壞訊息；`take` 的那一塊到 `give_back` 之前是拿的人的；被拿著的那一塊對方說讀完是壞訊息、交給訊息（`lend`）只能一次、之後才由對方還，`put` 的和還回去的不算被拿著，別的 region 離開池子時「拿著」跟著它自己的那一塊；拿的人寫的 slice 就是對方讀到的，訊息提到的編號和長度只檢查不讀（`named`），任何一段都複製得出來、超出去的不行（`copy_out`），一段一段以值讀的也是（`chunks_out`：段數乘長度溢位的、最後一段超出去的都不給）；不在表裡的編號、超過那一塊的長度（多一個位元組、`u32::MAX`）不讀，整塊和零個位元組可以；從表拿掉的不能再提、號碼被佔的不換掉原來那一塊；池子只收合法長度、不重複、總量以內的（剛好到上限可以）；只有空的拿得走、拿走之後其他的編號和狀態不變。

```sh
python3 scripts/test.py ipc verus    # core/fit.rs、credit.rs、ring.rs、getter.rs 的證明（cargo verus verify -p ipc）
```

要裝 Verus（版本和裝法見 `test.py ipc -h`）；它用自己的 toolchain 編整個 crate，約一秒，第一次約一分鐘。

`tests/it/codec.rs`：沒有位元組的值寫出來和 postcard 一模一樣（serde 的每一種形狀各有）；每一種形狀裡的位元組都回得來；大的位元組不管巢狀在哪裡都走 region、訊息只剩一點、讀的順序照值裡的順序；對方讀完之後那一塊再用；沒有空塊、或比最大的還長時留在訊息裡，用著的那一塊沒被蓋掉；寫在 `out` 原有的內容後面；序列化到一半失敗的值不留下放進去的 region 和寫了一半的位元組；不是對方的 region、太長、沒有 region 的一端被提到 region、不認得的 variant 都是壞訊息，回報的是第一個錯；多一個位元組、少一段、聲稱比訊息還長的位元組都是壞訊息；六種巢狀的方式各自剛好到上限可以、多一層是 `TooDeep`，一百萬層的不會真的走進去；又寬又淺的值不受影響。

`tests/it/pipe_in_message.rs`（值裡的管道，用一個記下開了哪些管道的假的一端）：`Consumer` 在 struct、`Option`、`Vec`、map、enum 的兩種 variant 裡都照值的順序各開一條、訊息裡只有編號，值留下的是結束的管道而原本的管道還開著，另一端解出來的是它自己那幾條的 `Consumer`；同一個值只能過一次；值在開了管道之後失敗時那些管道被結束、來源放掉、`out` 不變；不開管道的一端送不出帶管道的值，開到一半開不了時前面開的收回；編號不是等著的管道、提兩次、沒有管道的一端都是 `UnknownPipe`；JSON 和純 postcard 都不能序列化或讀出 `Consumer`，被拒絕的值管道還在；冒用那個名字的型別送的時候拿不到管道、收的時候它提到的那一條被放掉、不留給下一個值。

`tests/it/region_fuzz.rs`：fuzzer 跑的另一段檢查（`fuzz/fuzz_targets/region.rs`）。輸入當成三樣東西：一則提到 region 的訊息的內容（不管它寫什麼編號和長度，讀都留在 region 裡面，ASan 看著；解得出來的值再寫、再讀要一樣）、一則 `Control`（解得出來的再寫要是同樣的位元組）、一串對池子和表的操作（加、放、拿、交給訊息、還、對方還、拿掉、讀），每一步都對著一個簡單的模型：結果一樣、放進的是最短的放得下的、出去了的那一塊的內容沒有變、被拿著還沒交給訊息的那一塊對方還不了、總量不超過上限。重播 `fuzz/regressions/region/`。

`src/core/control.rs` 的單元測試：十六種訊息都讀得回來、種類的位元組各不相同、每個欄位在哪裡；沒有人會寫的 32 種內容都是壞訊息。

`src/core/getter.rs` 的單元測試：拉取的範圍整段在 getter 裡面才給（剛好到結尾的可以、多一個、位置在外面、相加溢位都不行），長度 0 的到結尾也可以。

`src/getter.rs` 的單元測試：自己做的 getter 拉任何一段都是那一段、拉很多次一樣、超出去的是 `OutOfRange`；只有 codec 序列化得了；和自己的 clone 相等、和同樣位元組的另一個不相等，自己的位元組拿得到。

`tests/it/getter.rs`（兩個端點接在 `local` 上，加上一個亂送的 child）：child 的 getter 由 host 建的 ring 拉過來、內容一樣，host 手上沒有它的位元組；同一個 getter 再拉一次用同一塊 ring、拉一段和尾巴；host 放掉 getter 之後 child 那裡也放掉；讀的一端走了拉取就停，ring 給下一次拉取；同時拉的各有一塊 ring、到上限的拉不了、空著的留到 spare 那麼多；沒送出去的訊息的 getter 被放掉；解碼的值冒用 getter 的名字、沒拿走它時當場放掉，不留給下一個值；只有 child 送 getter、對方的 getter 不能再送出去；通道在拉取途中結束時（child 回了一部分、或還沒回）讀到短的結尾；child 送 host 不會送的（`RingGranted`、`GetterRead`、`GetterReleased`、重複的編號）、寫超過拉取的空間或要的量（一次、或分幾次）、寫一條沒拉過的管道都關掉通道；child 這一側也一樣，host 送它不會送的（getter、提到沒有的 getter 或 ring、範圍在外面、正被用著的 ring、重開的管道）是壞訊息。跨 process 的一個（`getter::process`）：真的 child process 的 getter 經過平台的「對方寫」的共用記憶體拉兩次、拉一段，每次讀完 ring 都回到池子，host 放掉之後 child 不再留著。

`src/data_pipe.rs` 的單元測試（整段已經在的位元組的管道和跟著管道走的東西）：一段一段讀得完、`read_into` 接在後面，回報的量對；容量不超過內容、也不是 0，空的直接是結尾；一開始就可讀。`keep` 的東西在管道被丟掉時放掉、再給一次時前一個當場放掉，管道從值裡取走之後跟著管道走、不跟著值。

`tests/it/relay_bytes.rs`（host 的兩條通道接著兩個 child，加上亂送的一端）：child 沒有 region 時位元組留在它那裡、同時要一塊，下一則就放在要到的 region 裡，短的在訊息裡，host 放掉之後 child 都不再留著；host 轉的時候沒有空的 region，getter 和對方的 region 都交給 pender，收的 child 拿到號碼和長度、訊息送出去之後才告訴 pender，打開來讀到的一樣，region 讀完才還給寫的 child；交給 pender 的 region 和 getter 開成管道放在訊息裡過去，跨通道時 ring 不超過 512 KiB，讀完時 `keep` 的東西在 host 那裡放掉；host 有空的 region 時對方的 region 複製進去，getter 還是交給 pender；沒有 pender、或 pender 還回來時，region 放進訊息、getter 送不出去且被放掉；沒送出去的訊息（值寫到一半失敗、通道結束）收回號碼、不告訴 `sent`；轉交用的 getter 兩端各自另外算（上傳那種 getter 不算），放掉時等著的當場醒來，通道結束時不再等；之後才到的不能再送出去，別的格式寫不了 getter 和之後才到的；child 送「之後才到」、host 送 getter、讀成 `SharedBuffer` 的值收到這兩種，都關掉通道。

`tests/it/shared_buffer.rs`（兩端經過同一個 process 裡的平台，手動推）：拿一塊 region 直接寫、送出去，對方讀到的就是寫的，訊息裡沒有那些位元組、也沒有為它新建 region；對方拿到的不是自己的記憶體（`as_bytes` 是 `None`），任何一段都複製得出來、以值一段一段拿也一樣，超過訊息說的長度的不行（region 比它長也不行）；對方（和它的 clone）還拿著時送的一端不能再寫那一塊，放掉之後才能；拿了沒送的、變成 `SharedBuffer` 沒送的都回到池子；一塊 region 只過去一次、只經過自己的通道（純 postcard、別的通道、送第二次、clone 都被拒絕，前兩種之後還送得出去），對方寫的可以再送出去、是複製一份到這條通道自己的 region；訊息沒送成時 region 當場還、之後 `SharedBuffer` 被丟掉不會再還一次（那時已經是別人拿著）；通道結束之後 region 都放掉、訊息被拒絕；自己的位元組夠長時複製進 region、對方拿到的是 region，短的留在訊息裡，Browser 那一端送的也一樣，對方放掉才再用；`Writer` 和 `SharedBuffer` 活得比通道久；child 沒有空的 region 時大的位元組放在訊息裡、同時要一塊，要到的照長度的種類算、加上 host 自己給的不超過上限，有空的或太短的不要，不是我們的 host 送 `Wanted` 是壞訊息；不是我們的 host 在 child 還拿著一塊 region 寫的時候說「讀完了」是壞訊息，訊息提過之後才可以、說兩次也是壞訊息；不是我們的 child 的訊息提到的 region 超過長度、不是給它的，都是壞訊息；沒有通道的 `local::shared_buffer`、`local::writer`。

`src/core/pipe.rs` 的單元測試：送的不超過空間、被拒絕的不算數；回報的比送的多是壞訊息；一則最多一個 chunk，容量 0 的管道放得下一個位元組；每條管道有自己的編號和額度；給結束的管道的回報和取消丟掉、給沒開過的是壞訊息；讀的一端每讀一半回報一次（奇數的容量、最小的幾種）；六種容量乘六種讀法，寫的一端額度用完之後一定等得到回報；讀的一端分得出結束的和沒開過的；編號不重開；從前面、後面、中間結束或取消之後，其餘的每一條照編號都還找得到（兩半各一）。

`tests/it/pipe_fuzz.rs`：fuzzer 跑的第三段檢查（`fuzz/fuzz_targets/pipe.rs`）。寫的一端、讀的一端（真的 `data_pipe`）和中間編成位元組的訊息，照輸入的步驟走：送、結尾、把一則交給對方、讀、取消、和輸入編出來的回報。照規矩的讀的一端：手上不超過容量、讀到的就是寫的、照順序、兩端都不把對方當成壞的，最後一定讀得完。編出來的回報：寫的一端只接受不超過它送的。重播 `fuzz/regressions/pipe/`。

```sh
python3 scripts/test.py ipc tla      # crates/ipc/tla/ 的六個 TLA+ 模型（TLC）
```

`tla/Channel.tla`（通道的一端：佇列的上限、結束只報告一次、理由是第一個、之後不交出訊息、沒有東西留著等）、`tla/Regions.tla`（region 給哪個 peer、先告知再提到、寫進去、對方真的讀到那則訊息時才還、peer 不在了之後不轉給別人）、`tla/Lanes.tla`（通道：region 只屬於一個讀者、寫的對端只在被告知的通道裡寫、port 的另一端離開前要等寫的對端回覆、回覆帶序號）、`tla/Direct.tla`（直接通道的 region：三條通道互相沒有先後時，提到的一定是讀的一端已經有的、寫進去的是它讀完的、寫的一端 map 好了才變成唯讀、讀的一端先送就沒有一塊會掉、還沒 map 的有上限、等的一方不會等不到）、`tla/Pipe.tla`（管道的額度、回報的門檻、結尾和取消在路上交錯、不會卡住；ring 是寫的一端的、是讀的一端的（拉取）兩種，各自配上亂送的另一端：亂回報的讀的一端、寫超過的寫的一端；ring 只在讀的一端不再讀它之後才給下一條）、`tla/Getter.tla`（getter：編號只收一次、放掉只一次而且在每一次拉取之後、拉取拿到的是它要的全部、放掉之後送的一端不再留著，配上亂送的送的一端）。`tla/check.py` 用 TLC 檢查每個模型成立，再把每一部分拿掉（模型的 `Mutation`），確認 TLC 找得到列出來的那個反例。TLC 的 jar 第一次跑時下載（釘住版本和 SHA-256，放在 `target/tla/`），要有 Java。

`src/platform/macos/memory.rs` 的單元測試（只在 macOS；同一個 process 裡把 handle 再 map 一次當成對方）：建的一端寫的、對方讀得到，而且是同一塊記憶體、不是當時的複本（handle 建好、map 好之後才寫的也看得到）；只能讀的 handle map 成可寫會失敗；對方寫的、建的一端讀得到；唯讀的 mapping 改不成可寫（對方的、建的一端對「對方寫」那一塊的、可寫的 region 唯讀 map 的）；有 mapping 在，放掉 handle 記憶體還在；map 超過長度失敗、少於可以；不是整頁的長度不建；kernel 拒絕的呼叫不給 handle；不是 region 的 port map 不了；handle drop 就是放掉 right、`into_raw` 之後不放；mapping drop 就是解除（map 又 drop 4 GiB，位址空間沒有長大；留著的時候有長大）；池子和表接在真的 region 上；通道的 region：寫的對端寫的、讀的對端和 host 讀得到（讀的 map 好之後才寫的也是），同一塊另有可寫的 entry 在時讀的對端用 handle map 成可寫、mapping 改成可寫、remap 之後改成可寫、從它的 mapping 或 entry 建可寫的 entry 都失敗（同樣的呼叫對寫的那一份成功），host 那一份改不成可寫，寫的 entry 在讀的 map 之後照樣 map 得成可寫，host 的 mapping 和兩個 handle 都放掉之後兩個對端照樣共用，不是整頁的長度不建、map 超過長度失敗。這一組重複跑 300 次、整組單元測試平行跑 50 次都過。

`src/platform/linux/memory.rs` 的單元測試（只在 Linux；同一個 process 裡把 handle 再 map 一次當成對方）：通道的 region 在封住之前 map 的照舊可寫、它寫的讀的一方讀得到，讀的一方怎麼拿都寫不了，交給讀的一方之前沒封、之後 seal 齊全；建的一端寫的、對方讀得到，而且是同一塊記憶體；只能讀的 handle map 成可寫會失敗，`write` 不進去，經過 `/proc/self/fd` 重新開成可寫的也一樣；對方唯讀的 mapping `mprotect` 不成可寫；兩端各自只把自己寫的那一種 map 成可寫（看 `/proc/self/maps`）；對方寫的、建的一端讀得到；兩種 region 都不能縮短、加長、再加 seal，seal 就是該有的那幾個；kernel 有 `MFD_NOEXEC_SEAL` 時 region 不能改成可執行；kernel 不認得旗標時不帶它再問一次，別的拒絕不再問，認得的只問一次（用假的 `memfd_create`）；有 mapping 在，放掉 handle 記憶體還在；map 超過長度和長度 0 失敗、少於可以；還能縮短的檔案、`/dev/null`、socket 都不 map；mapping drop 就是解除（數 `/proc/self/maps` 裡這個 memfd 的 mapping）；池子和表接在真的 region 上。

`src/platform/macos/message.rs` 的單元測試（同一個 process 裡自己送給自己）：幾種長度的 body 原樣到、送的人是這個 process；沒有訊息時逾時；right 照順序到、各自還是原來那一種（對它送的訊息從原來的 port 出來）；回答送到發問的人指定的 port；沒回答就丟掉時 kernel 會通知（送的人是 0）；送到死掉的 port 送不出去、帶的 right 被放掉；收到又丟掉的 right 被放掉、receive right 丟掉 port 就死了；超過緩衝區的 body、超過 16 個 right 不送，right 被放掉；比緩衝區長的訊息被拒絕並且從 port 上拿掉；佇列滿了、不等的送會被拒絕，讀走一則就有位置；排法不對的六種（太長的 body、out-of-line 的記憶體、out-of-line 的 port、send-once 的 right、太多 right、不是回一次的 reply）都被拒絕、帶來的被放掉，之後 port 照常。

`src/platform/windows/memory.rs` 的單元測試（只在 Windows；同一個 process 裡把 handle 再 map 一次當成對方）：和 macOS 的那一組同樣的情況（建的一端寫的對方讀得到、是同一塊記憶體；只能讀的 handle map 成可寫會失敗；對方寫的建的一端讀得到；唯讀的 mapping 改不成可寫；有 mapping 在，放掉 handle 記憶體還在；map 超過長度失敗、少於可以、長度 0 不 map；不是整頁的長度不建；kernel 拒絕的呼叫不給 handle；不是 region 的 handle（一個檔案的）map 不了；mapping drop 就是解除；池子和表接在真的 region 上），加上：只能讀的 handle 換不成權限更多的（可寫的、全部的、改清單的都要不到），兩種 handle 都只有 map 的權限（查詢、刪除、讀清單的也要不到）；交出去的 handle 不被 child 繼承；4000 塊建了又放，process 的 handle 沒有變多，留著時一塊一個；通道的 region：寫的對端寫的、讀的對端和 host 讀得到（讀的 map 好之後才寫的也是），同一個 section 另有可寫的 handle 在時讀的對端 map 成可寫、view 改成可寫、複製出權限更多的 handle 都失敗（同樣的呼叫對寫的那一份成功），copy-on-write 的 view 和改成 copy-on-write 的 view 寫得進去、但寫的對端和 host 讀不到，讀的對端沒寫過的地方照樣讀得到寫的對端之後寫的，host 那一份改不成可寫，寫的 handle 在讀的 map 之後照樣 map 得成可寫，host 的 mapping 和所有 handle 都放掉之後兩個對端照樣共用，不是整頁的長度不建、map 超過長度失敗，2000 條建了又放 handle 沒有變多、留著時一條兩個；三種 region 的 handle 都 map 不成可執行的 view，view 也改不成可執行。

`src/platform/windows/channel.rs` 的單元測試（兩端在同一個 process 裡，各有自己的 `IocpWaiter`，host 的「child」是這個 process；每個測試自己設 10 秒的時限）：一端寫的另一端拿到；長的訊息一次只收一次寫入放得下的（host 的少一個表頭），一段一段照順序到；pipe 有空間時兩個方向各連寫 20 筆都不用等、也不在 port 留下東西；pipe 滿了才有一筆在進行，這時再寫被拒絕，對方讀走、通知取走時收到 `Writable`，沒被拒絕過的不收；交給迴圈之前的寫入被拒絕、加入時被告知、之後寫得出去；0 個位元組什麼都不寫；handle 跟著訊息、送出去之後不在寫的人手上、照順序、各是原本的權限、不被繼承、map 得到同一塊；2000 則帶 handle 的送完 process 的 handle 沒有變多；對方不在時 2000 次送不出去，handle 還在寫的人手上、child 裡一個都沒留；child 被交的 handle 被放掉、host 一個都沒收到，child 寫的像表頭的位元組（數值是 host 自己的 pipe）host 當成位元組、那個 handle 還開著；host 的三筆寫入在一次讀裡，各借出去一次；最長的寫入兩筆；一個位元組一個位元組到的表頭和內容接得起來，一筆之後跟著半筆也不掉；六種不合理的表頭都是對方不在了、之前合理的照樣借出去；打斷 20 次只報一次、之後下一件事照常、另一條 thread 打斷得了；一個 waiter 等四條通道分得出各是哪一條（加入之前就到的也收得到），一條的對方不在了只有那一條被告知，關掉的、已經加入過的加不進去；拿掉的那一端有位元組、被拒絕過、或加入前被拒絕過，都不再報；關掉的一端送不出去，對方先收到關之前送的、再被告知一次，自己那一端被取消的讀什麼都不報；值丟掉就是對方不在了；讀和寫都失敗時也只報一次；host 留的 process handle 問不到 process 的狀態；送的 thread 結束之後它還在進行的寫入照樣到；300 條通道用過放掉之後 process 的 handle 沒有變多（留著時有）；進行中的讀、進行中的寫各自讓通道的內部狀態活著、通知取走之後才釋放，當場完成的讀寫不拿著它（值丟掉就釋放）；一條通道一次讀到 1000 筆要借出去時，另一條通道的訊息最多等 9 筆就輪到，那 1000 筆的順序不亂；關掉之後 pipe 和 child 的 process handle 都不在了；第二條通道只有 host 那一端開得了，交給 child 的只有一個 pipe，沒有、一個檔案、一塊 region、一個 process、pipe 旁邊再一個 process（兩種順序）、兩個 pipe 都不是一端（直接通道的也一樣），是的那個變成通道之後，host 把檔案放進 child 的 process、child 讀得到內容，child 寫的沒有表頭；pipe 的兩端不被繼承、第二個 client 連不上、每條的名字不同；變數指到的不是 pipe（空的、0、不是數字、一個開著的檔案）就沒有通道、那個檔案還開著；拿到的那一端被設回不可繼承、變數清掉，再設一次也拿不到第二次。
`src/platform/windows/job.rs` 的單元測試（child 是 `cmd.exe`）：兩個 child 在同一個 job，job 開著時活著、關掉時都結束；job 的 handle 不被繼承；job 收不了的 child 拿到另一個，原本的留著，全部關掉時都結束；已經結束的、正在結束的 child 不是錯、結束的代碼不變、不多留 job；還在跑而放不進去的是錯誤。

`src/platform/macos/message.rs` 另外為 out-of-line 和不等的送：長的 body 走 out-of-line、到的一樣；送出去之後送的一方再改，收的一方那一份不變；不收 out-of-line 的緩衝區、上限比較小的緩衝區都拒絕，剛好到上限的收；收了又丟、被拒絕的各 2 GiB 之後位址空間沒有長大；送過一則之後，呼叫的人那塊記憶體照樣整塊還得掉（訊息還在路上時、收走之後，問 kernel 每一頁還算不算這個 process 的）；送出去的那一塊有自己的 tag，不會和配置器的接成一塊；送到死掉的 port 64 次、每次 16 MiB，位址空間沒有長大、呼叫的人的內容不變；佇列滿時帶著 right 和 16 MiB 的 body 連送 64 次，位址空間和 right 都不變，有空間之後同一個呼叫送得出去；佇列滿時帶著 receive right 連送 64 次，每次它都回到呼叫的人手上、是同一個 port（送給它的收得到），有空間之後送得出去，收的一方拿到那個 port，呼叫的人手上不留；這個 task 沒有那個 port 的別的 right 時（名字跟著它走），每次回來的都是這個 task 的 receive right、用得了；送到死掉的 port 時 receive right 還是呼叫的人的，放掉一次 port 就死了；kernel 在有空間時通知、佇列開到 1024 則、port 死掉時通知（在 port set 上也收得到，知道是哪一個 port）。

`src/platform/macos/channel.rs` 的單元測試（兩端在同一個 process 裡，各有自己的 `PortWaiter`；每個測試自己設 10 秒的時限）：一個 `PortWaiter` 等四條通道，分得出各是哪一條的（加入之前就到的也收得到），一條的對方不在了只有那一條被告知，拿掉之後到它的 port 的不算，關掉的一端加不進去；還沒加入迴圈的一端叫醒沒有作用；一端寫的另一端整則拿到（內嵌和 out-of-line 的長度都有）；handle 跟著訊息、送出去之後不在寫的人手上、收的一端 map 得到同一塊；叫醒 20 次只報一次、之後下一件事照常；關掉的一端送不出去、對方先收到關之前送的、再被告知；一端 drop 就是對方不在了；佇列滿了回 `WouldBlock`、帶的 handle 還在、對方讀走一則就收到 `Writable`、同一個寫入成功；只有對方的 port 死了、或只有通往這一端的 right 都沒了，各自都是對方不在了；dead-name 通知多給的計數有放掉；收到的 receive right 也是 handle（照順序在 send right 後面，是送的那個 port、只在這裡），但 map 不成 region、變不成檔案；right 的形狀不對、host 先走了，都建不起一端；交給兩個對端的一端在對方已經不在時變成的通道，第一件事是對方不在了、寫不出去，等之前就從 waiter 拿掉的不算，對方在時兩個方向都通、一個 drop 另一個聽到。

`tests/it/process_channel.rs`（兩個真的 process 之間，不分平台：只用 `ipc::platform` 的 `spawn`、`inherited`、`child_gone` 和 `Platform` 的函式，每個平台的那一層都要原樣通過，現在是 macOS、Linux 和 Windows；host 是測試裡真的端點，child 是測試把自己再執行一次；自己動手寫位元組的 child 先等它那一端、再寫，因為有的平台在有 thread 服務之前不寫）：訊息來回；host 的大資料走它建的 region、child 的在沒有 region 時放在訊息裡、給了 region 之後走 region；3 MiB 的字串來回；700 KiB 的管道；child 自己關、host 關、child 直接結束、child 被 kill，另一端都知道，理由對；child 還沒拿它那一端就結束，host 說了 `child_gone` 之後收到對方不在了；child 先睡 1.5 秒不讀，host 連送 3000 則（超過傳輸放得下的），全部照順序回來；child 自己附 handle、送不是訊息的位元組，通道都關掉、什麼都沒交給上層；child 把 host 送的 region map 成可寫會失敗；通道的 region 在兩個 child 之間（三個 process）：寫的 child map 成可寫、寫滿之後說一聲，host 自己那一份讀得到它寫的，之後交給讀的 child 的 handle map 成唯讀讀到的一樣、map 成可寫會失敗；一條 IO thread（一個迴圈）同時服務四個 child：各自的訊息照順序、大資料各走各的 region，kill 掉一個只有那一條結束，迴圈停下來時其餘的都關掉、child 各自結束。

`tests/it/inherited_pipe.rs`（被 pipe 驅動的 process 的兩端，兩個真的 process 之間；測試把自己再執行一次當成 child，參數以 `--` 結尾，Windows 上加在最後的開關是多的一個測試名稱，不是測試框架不收的選項）：child 讀寫得到它的兩端，host 關掉輸入時 child 結束、host 兩秒內讀到結尾；問第二次是 `Taken`；child 啟動一個活得比它久的 child 之後結束，host 兩秒內讀到結尾（孫 process 沒有繼承到）；八條 thread 同時啟動八個 child，各自只聽到自己的、各自在 child 結束時讀到結尾。macOS 和 Linux 另外：shell 用 `3<&0 4>&1` 交的 pipe 和 socketpair 都收；3、4 沒開著、是 `/dev/null` 時各自回對的原因（由 shell 關掉或接上，不管測試自己開著什麼）；3、4 是空的 process（新的 pipe 就建在 3、4）照樣啟動得了有 pipe 的 child；給了 handle 的開關照樣讀寫 3、4。Windows 另外：沒有開關、不是兩個數字、指的不是 pipe、輸出那一端不是 pipe、兩端是同一個 handle，各自回對的原因；通道的 child 和 pipe 的 child 從好幾條 thread 同時啟動時，通道的 child 拿不到 pipe 的兩端（兩邊共用 `starting_a_child` 的鎖；靠撞上時序，漏抓時是測試通過，不會誤報）。

`tests/it/windows_channel.rs`（只有 Windows 的通道有的：child 怎麼拿到它那一端、不比 host 活得久；測試把自己再執行一次當成 child；另有一個平常不跑的量測 `measure`，在真的通道上量小訊息、連續送、四個 child、放在訊息裡和走 region 的大資料）：child 拿到一次、環境裡沒有那個變數了、第二次拿不到；`spawn` 之後 `Command` 不再帶那個變數，用它再啟動的 child 拿不到；變數是空的、0、不是數字、-1、太大、沒有這個 handle 的數值、沒設，都拿不到；child 啟動一個活得比它久的 child 之後結束，host 兩秒內被告知對方不在了（孫 process 沒有繼承到那一端）；host 之後另外啟動的 process 活著時 child 被 kill，host 兩秒內被告知；八條 thread 同時啟動八個 child，逐一 kill 都馬上被告知（沒有互相繼承）；host 被 kill 時，它的兩個不看通道的 child 都跟著結束（host 活著時不會），它不經過 `spawn` 啟動的不受影響。

`tests/it/disk_space.rs`：暫存資料夾的磁碟剩下的空間是正的，macOS 和 Linux 上和 `df -kP` 說的差不到 1%（加 64 MiB，測試期間別人寫的）；不在的路徑是錯誤。

`tests/it/unix_exit.rs`（只有 macOS 和 Linux；測試把自己再執行一次當成 child）：child 的一條 thread 卡在迴圈裡、stdout 的緩衝區裡還有沒寫出去的字時，另一條 thread 呼叫 `terminate_current_process_immediately`：process 以給的代碼結束，緩衝區裡的沒有被寫出去。

`src/platform/linux/channel.rs` 的單元測試（只在 Linux；同一個 process 裡的兩端，各有自己的 waiter）：一端寫的另一端照順序讀到，比一次讀的量長的分好幾次、位元組一樣；沒有位元組的寫入不帶走 handle；handle 跟著它那一則到、寫的一端的關掉了、收到的帶 close-on-exec、map 得到同一塊記憶體；送的檔案在對方是同一個開著的檔案（共用 offset）、只能讀、帶 close-on-exec，名字已經刪掉的也一樣；16 個 handle 照順序到；17 個不送；對方一次送 17 個和 64 個都當成對方不在了；「可寫」只在寫入被擋之後說一次，沒被擋不說，有 waiter 之前被擋的加入之後說，和位元組同時來時兩個都說；對方不在了排在它送的東西後面，之後的寫入被拒絕（process 沒有被 signal 結束）；shut 的一端對方知道、兩邊都寫不進去、不能再被等；一個 waiter 分得出三條通道，移掉的不再說、它被擋的寫入不動原本的 waiter、可以換一個 waiter；移掉的 socket 真的離開 epoll（看 `/proc/self/fdinfo`）；一條通道只有一個 waiter；打斷叫五次只說一次、從別的 thread 打斷正在等的；waiter 先結束，通道的寫入照常被擋。整個單元測試的 binary 重複跑 3000 次都過。

`tests/it/linux_channel.rs`（只有 Linux 的通道有的：child 怎麼拿到它那一端）：child 只多拿到一個 fd，就是它的通道，host 開著的別的通道和 region 都不在它手上，拿的時候沒有多開或少開 fd，拿到的帶 close-on-exec，第二次拿不到；`Command` 活得比 child 久，host 照樣知道 child 結束了；環境變數沒有、不是數字、是 0 到 2（連 stdin 就是一條 Unix stream socket 時）、沒開著、開著但是 memfd、datagram 的 Unix socket、TCP 和 UDP 的 socket，都拿不到；是 Unix stream socket 就拿得到。交給兩個 child 的通道的兩端是 close-on-exec 的 Unix stream socket，沒有、兩個、開著的檔案、memfd、datagram 和 TCP 的 socket 都不是一端，是的那兩個一端寫的另一端讀得到。

`tests/it/platform_handle_in_message.rs`（值裡給對方轉交的 handle，用記下附了哪些 handle、各是什麼的假的一端，和接在 `local` 上手動推的端點）：`PlatformHandle` 在 struct、`Option`、`Vec` 裡都照值的順序當成它附上（不當成檔案），訊息裡只有編號，值留著自己的、解出來的是同一個檔案的另一個 handle；值說是它的 handle 不會被當成檔案讀，值說是檔案的也不會被當成它讀；JSON 序列化不了、讀不出，不附 handle 的一端送不出去。child 在讓它附的通道上交得出、host 拿到的是同一個檔案，child 留著自己的；host 在任何通道上都交得出；不讓它附的通道上 child 送不出去（`Refused`），讓它附的通道上 child 照樣送不出檔案；child 那一端說可以、host 那一端說不行時，host 的通道以 `HandlesNotAllowed` 結束。不是我們的 child 在讓它附的通道上：說是 `PlatformHandle` 的檔案收下；說是 `PlatformHandle` 的 region、說是檔案的檔案、說是通道的一端的一端、帶 region 的 `Granted`（可寫和唯讀）和 `RingGranted`，host 的通道都以 `Rejected` 結束，region 和拉取用的 ring 一塊都沒留。真的 child（三個平台）交一個它自己建的檔案的 handle 給 host：Linux 上 host 讀到 child 寫的內容；macOS 和 Windows 上 child 送不出去（`Refused`）、通道照常。

`tests/it/end_in_message.rs`（值裡的通道的一端，用記下附了哪些一端的假的一端，和接在 `local` 上手動推的端點）：一端在 struct、`Option`、`Vec`、enum 裡都照值的順序附上、訊息裡只有兩個數，值裡不再有，解出來的是同一條通道的那一端；JSON 序列化不了、讀不出，值留著那一端；同一個值送第二次、不附 handle 的一端都送不出去（後者那一端跟著丟掉、另一端聽到）；提兩次、沒有 handle 的是 `UnknownHandle`。child 開不了新的通道，被給的一端送不出去，另一端聽到對方不在了；說是一端的 handle 是 region、或是兩個時是 `Rejected`；一端還在 host 的佇列裡時那個 child 走了，另一端也聽到。host 對自己的 child 開第二條（`channel_to_peer`）：child 還沒拿到它那一端之前送的，拿到之後收得到；大位元組兩個方向都走 host 建的 region；第一條什麼都沒收到，兩條各自結束、另一條照常；child 開不了。

`tests/it/second_channel.rs`（三個平台；測試把自己再執行一次當成 child）：host 對自己的 child 開的第二條：文字、大位元組和管道都對，由 host 的另一條 thread 讀；host 關掉它，child 聽到、第一條照常；child 被 kill 時兩條都聽到，child 從不讀、還沒拿到那一端就被 kill（host 看到它結束、說了 `child_gone`）也是；child 在第二條上附 handle，只關第二條。兩端都在這個 process 裡的（`channel_to_self`）：另一端變成通道之前送的收得到，大位元組兩個方向都走 region，關掉時另一端聽到。

`tests/it/mach_channel.rs`（只有 macOS 的通道有的）：child 假冒四種 kernel 的通知和一種別的 id（都帶著像樣的內容），沒有任何效果；child 送超過 128 MiB 的 out-of-line，通道關掉；host 以為對方是另一個 process 時，child 送的全部被忽略、通道也不關。交給兩個對端的一端是一個 port 再一個通往另一端的 right，不是這個形狀的（沒有、只有一個、順序反了、兩個同一種、多一個）都不是一端，是的那兩個一端寫的另一端收到、一個 drop 另一個聽到；從訊息來的一端以第一個送的 process 為對方：這個 process 先送、之後拿到同一個 right 的 child 送的下一則像樣的訊息沒有任何效果，通道也不關。這兩組加 rendezvous 的重複跑 30 次都過。

`src/platform/macos/rendezvous.rs` 的單元測試：不是問題的訊息（id 不對、沒有回答用的 port、有內容）不被回答、回答的 right 被放掉，登記的東西還在；真的問題拿得到，而且只有一次。

`tests/it/rendezvous.rs`（只在 macOS；測試把自己再執行一次當成 child，用環境變數告訴它做什麼）：child 照順序拿到登記的 right，而且真的能用（它寫到測試的 port，kernel 說寫的人是 child 的 pid；搬給它的 receive right 收得到測試送的，它看到送的人是 host）；比登記早問的，登記時拿到；回答過的再問被拒絕；沒登記的 process 拿不到（同時有別的 child 登記著也一樣）；登記之後收回，child 拿不到、right 被放掉；同一個 process 的第二個問題擠掉第一個；沒有 server 的 host 是 `NoServer`；一個 process 只能有一個 server。這一組重複跑 30 次、整個整合測試 15 次都過。

`src/endpoint.rs` 的單元測試：序列化用的緩衝區短的訊息之後留著，長的送出去之後、序列化到一半失敗之後都不留。

`tests/it/endpoint.rs`（兩個端點接在 `local` 上，一端是能建 region 的 host、一端是 child）：訊息照順序到各自的目的地；host 的大位元組走它自己建的 region、對方讀完再用、同時送兩筆就多一塊；到了上限就放在訊息裡；child 不建 region、拿到 host 給的之後才用；管道的位元組照順序、讀的一端不讀就只送容量那麼多、讀了才繼續；讀的一端走了來源就停、通道照常；傳輸沒有空間時什麼都不會永遠卡住；關掉之後兩端都結束、送不出去、放進 region 的還回來。亂送的 child（一條裸的通道，送什麼由測試決定）：不認得的目的地、解不出來的值、還沒寫過或還兩次的 region、提到沒給過它的 region、超過長度、自己附 handle、沒有 handle 的 `Granted`、開管道、對沒開過的管道回報取消送資料、回報超過、提到沒有的管道、不是 `Control` 的內容，host 都關掉通道、說出理由，之後不再交出任何訊息。亂送的 host 對 child 也一樣（超過容量的資料、重開的編號、長度不對或重複的 region）。兩個迴圈各在一條 thread 上、各管一端（端點交給迴圈之前送的也到），三條 thread 同時送訊息和大位元組、加一條 900 KiB 的管道，全部到齊之後 host 關掉，兩邊的 `handler` 各被告知一次，理由是 `Closed` 和 `PeerClosed`。一個迴圈管五條通道（另一個迴圈管它們的另一端）：每條通道自己的訊息照順序到、互不相干，大資料各走各的 region；關掉其中一條只有那一條的兩端被告知，其他的照常；迴圈停下來時剩下的每一條都關掉、各被告知一次。端點交給迴圈之前做的事（開了管道、餵完、結束；關掉通道）那時叫醒不了誰，交給迴圈時才做：管道的位元組到對方、兩端各被告知結束。這三個測試自己設 30 秒的時限。一步一步推的那幾個測試自己接叫醒（`Link::on_wake`）。

`tests/it/direct_channel.rs`（直接通道，host 和兩個 child 接在 `local` 上手動推）：寫的一端寫的內容讀的一端都讀得到，host 除了給 region 什麼都沒經手；沒有空的時放在訊息裡、同時要一塊；一個讀的對端有好幾個寫的對端的通道；region 在讀的一端有了之後寫的一端才用得到；做成端點之前來的先留著；總量和還沒 map 的塊數有上限；要一次沒有給的，之後再要；等的一方在有新的一塊、讀完一塊、通道結束時醒來。不是我們的對端：寫的一端對 host 說沒給過的 region、別條通道、說兩次；兩端對彼此說只有 host 或 child 對 host 才說的每一種、附 handle、還沒給過的 region、超過長度。一端只交一次、只交給建它的那條通道的對端、讀的先；不能附 handle 的一端建不出一對。哪一端、哪條通道結束時，帳和信箱都清掉。

`tests/it/direct_between_children.rs`（三個平台；測試把自己再執行兩次當成兩個 child）：host 給兩個真的 child 一條直接通道，寫的一端等到 region、寫進去，讀的一端讀到的一樣；讀的一端拿到的 handle map 不成可寫；任何一端附 handle 時只關那一條通道，兩個和 host 的通道照常；一個被 kill 時另一個聽到，它和 host 的通道照常，寫的一端從不讀、還沒拿到它那一端就被 kill 也是；host 沒送出去就丟掉的一端，另一端也聽到。

`tests/it/endpoint_fuzz.rs`：fuzzer 跑的第四段檢查（`fuzz/fuzz_targets/endpoint.rs`）。每個輸入跑兩次：一次 child 什麼 handle 都不能附，一次通道讓它附 `PlatformHandle`（`child_attaches_platform_handles`）。host 的端點對一個照輸入送任何 frame 的 child（任何目的地、有沒有 handle，handle 是 region 或通道的一端，第二次也有檔案），host 自己同時送大位元組、開管道、給 region、拉 child 送的 getter（任何一段，或放掉它），把 child 送給另一個 child 的位元組（`RelayBytes`）轉過去（沒有 region 的交給 pender，再打開來讀：從 region 讀、或拉）。不能 panic、不能讀到 region 外面；說了通道結束之後不再交出訊息；host 交出的值裡沒有 child 給的檔案或通道的一端，`PlatformHandle` 只在第二次；region 和拉取用的 ring 的總量不超過上限、空著的不超過 spare；一次拉取讀到的不比要的多。重播 `fuzz/regressions/endpoint/`。

`tests/it/direct_fuzz.rs`：fuzzer 跑的第五段檢查（`fuzz/fuzz_targets/direct.rs`）。每個輸入跑兩次：一條直接通道的寫的一端是 fuzzer、讀的一端是我們的，再反過來。fuzzer 的那一端對 host 和對另一端照輸入送任何 frame（核心的訊息也有照格式組的），中間 host 給 region，我們的那一端送、讀、放掉。不能 panic；host 和我們的那個 child 的通道不能斷，不管 fuzzer 說了什麼；它給的 handle 到不了我們的那一端；host 給的和我們 map 的都不超過上限；結束之後不再交出訊息。

`tests/it/frame_fuzz.rs`：fuzzer 跑的那一段檢查（`fuzz/fuzz_targets/frame.rs` 直接引用這個檔案），輸入是對端可能送的任何位元組、怎麼切、每一段旁邊附幾個 handle。任何輸入都不能 panic；同樣的位元組不管怎麼切，交出來的訊息和結局一樣；序號從 0 連續；沒有權限的一端的 handle 一個也到不了上層；留著的不比到了的多；每個 handle 不是在 `Decoder` 手上就是已經關掉。測試跑一組種子，並重播 `fuzz/regressions/` 裡 fuzzer 找到過的輸入。

```sh
python3 scripts/test.py ipc fuzz [--minutes M]   # cargo-fuzz，每個 target 跑 M 分鐘（預設 5）
python3 scripts/test.py ipc miri                 # 核心的單元測試和端點資料量小的測試在 Miri 底下
```

兩者用 `fuzz/rust-toolchain.toml` 釘的 nightly（和 elise 的同一個）。fuzzer 失敗時會印出輸入在哪裡：連同修正放進 `fuzz/regressions/`，取一個說明它找到什麼的名字。

`tests/it/data_pipe.rs`：寫進去的照順序讀出、一次最多讀 `max`、寫的一段比空間大時只放得下的進去、讀走才放其餘的（polling 的結果是確定的，不靠 thread 和時間）、結尾在資料之後、consumer 不在了寫失敗（等著的 write 被喚醒）、watch 的通知在什麼時候、幾次；另外一支跨 thread 的：tokio 上的 producer 經過 4 KiB 的管道送 300 KB。

`tests/it/time_ticks.rs`：時鐘和 `Instant` 一起往前走、相差不到幾毫秒；讀數序列化之後不變；另一個 process（測試自己的執行檔）的讀數落在這個 process 前後兩次讀數之間。Windows 的那一支只在 CI 上編譯和執行。
