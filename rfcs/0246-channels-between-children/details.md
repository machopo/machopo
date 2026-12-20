# RFC 0246 的細節

這份放設計依據的事實和每個平台的細節。選了什麼、為什麼在 `README.md`。

**這些事實怎麼來的**（2026-12-19）：讀 `crates/ipc/README.md`、`crates/ipc/soundness.md` 和下面列的程式。標【沒查證】的是推論：machopo 自己的都在實作時確認了（最後一節），還標著的是別家的程式，不影響這份的設計。三家的做法來自 RFC 0245 的 `details.md`（讀原始碼的報告），標「照記憶」的沒有讀；Windows 和 macOS 的 Chromium 是那兩段開始時讀的。

## 做之前的樣子

- **拓樸是星狀**：通道只在 host 和每個 child 之間。child 之間的訊息由 host 的 IO thread 解開再送；64 KiB 以上的內容可以寫進通道（lane）的 region（host 建的、一個 child 寫、另一個讀），host 轉送時只帶編號。
- **角色是通道的設定，不是 process 的種類**（`crates/ipc/src/endpoint.rs` 的 `Config`）：`may_attach` 的一端附 handle、建 region、替兩個方向的 region 編號、建 data pipe 的 ring、拉 getter；另一端不能附 handle，它送的每個位元組被當成惡意的。程式裡分角色的地方都看 `config.may_attach`，沒有「這個 process 是 Browser」的假設。
- **一個 process 可以有很多條通道，角色可以不同**：
  - `IoLoop` 服務很多條（Browser 的每個 renderer 一條）；renderer 的 child 用的是同一個 `IoLoop`（`crates/renderer/src/child_process.rs`），`join` 可以在啟動之後呼叫。
  - `SharedBuffer` 記著它是哪個端點的（`owner_id`）：這一端寫的 region 只被它自己那條通道的 codec 收下，別條的 codec 不收、region 還是它的；別條通道的對端寫的 region 在這條通道上是複製（或通道的編號）。所以一個 process 有兩條通道時不會把 region 放錯通道（`crates/ipc/src/shared_buffer.rs` 的 `Serialize`）。
  - 端點用流水號認（I13），thread-local 的交接只在一次序列化或解碼裡（I9、I11、I12、I15、I16）。
- **child 拿它那一端只有啟動時一次**：Linux 是 `MACHOPO_IPC_FD` 指的 fd（`inherited` 確認是 `AF_UNIX` 的 stream socket）；macOS 是向 host 的 rendezvous server 要（照 audit token 認人，每個 process 只答一次）；Windows 是繼承的 pipe handle（`MACHOPO_IPC_CHANNEL`）。
- **跟著訊息走的 handle**：region（host 建的共用記憶體）和開著的檔案（`ReadOnlyFile`）。值在 payload 裡寫的是「第幾個 handle」，收的一端照值說的種類去變；不是那一種的變不成（region 的 `map` 不收、檔案的 `map` 不成）。一則最多 16 個。

## 每個平台的一端

### Linux

- 通道的一端是 `OwnedFd`（Unix stream socket），`Channel::new(socket)`；`Channel::pair()` 已經有（測試用，同一個 process 的兩端）。handle 的型別就是 `OwnedFd`，所以一端當 handle 不用改型別。
- 交：`sendmsg` 的 `SCM_RIGHTS`，寫進去之後送的一方的 fd 就關掉（現在對 region 的 fd 就是這樣）。
- 收：`MSG_CMSG_CLOEXEC`；變成一端之前確認是 `AF_UNIX` 的 `SOCK_STREAM`（`inherited` 的檢查搬出來共用）。
- 建一對不需要知道兩個 child 是誰（socket 沒有名字）。

### macOS

- 通道的一端是「這一端的 receive right」加「通往對方的 send right」；`Channel::from_rights(rights, peer_pid)` 已經是「別的 process 給的兩個 right 變成一端」（child 從 rendezvous 拿到之後用它）。
- 原本通道的 handle 型別是 `SendRight`，收到 receive right 會丟掉（那則訊息的 handle 就比它說的少，核心拒絕）。訊息層（`platform/macos/message.rs`）搬得動兩種 right（rendezvous 在用）。改的是通道層：handle 改成兩種 right 都能放（`Right`）；region 和檔案只收 send right，一端收一個 receive 加一個 send。
- host 建一對：兩個 port、各一個 send right，交叉配成兩端，四個 right 都搬出去，host 手上不留。
- 認對方：和 host 的通道一開始照 pid，第一則訊息到了之後記下整個 audit token。兩個 child 互相不知道對方的 pid。草稿打算由 host 寫在值裡；2026-12-20 改成從訊息來的一端記下第一則訊息的 audit token、不比 pid（`README.md` 的已決定的事項第 6 條）。
- **Chromium 的做法**（2026-12-20 讀 `mojo/core/channel_mac.cc`）：handle 都用搬的（send right 是 `MACH_MSG_TYPE_MOVE_SEND`、receive right 是 `MACH_MSG_TYPE_MOVE_RECEIVE`）；送的時候 timeout 是 0，`MACH_SEND_TIMED_OUT` 時留著送的緩衝區（裡面是整則退回的訊息），排一次重送、下次先送它，right 不拿回來；其餘的失敗 `mach_msg_destroy`。對方是誰：`ReceiveHandshake` 記下 handshake 那則訊息的 audit token（`MACH_RCV_TRAILER_AUDIT`），之後的訊息整個 `memcmp`，不是它的丟掉（留記錄、不關通道），沒有預期的 pid。【沒查證】一端從訊息裡來時怎麼認對方（那段沒讀到）。
- **佇列滿時的 receive right**：send right 送的是複本（`COPY_SEND`），送失敗時 kernel 把訊息退回成收到的樣子、每個 right 多一個計數，`mach_msg_destroy` 放掉多出來的（K6）。receive right 只能搬，送的那一刻就離開這個 process，退回時名字可能不同；照原本的寫法會被 `mach_msg_destroy` 毀掉，重送時 handle 少一個，收的一端的核心把它當成壞訊息、關掉 host 對它的通道。所以從退回的訊息裡拿回來（已決定的事項第 5 條）。
- **對方已經不在的一端**：`Channel::new` 登記 dead-name 時，對方的 port 已經死了就失敗（`tell_when_dead` 回 `false`，現在 `from_rights` 遇到 host 已經不在時就是這樣）。host 送出一端之後馬上丟掉另一端（`an_end_never_sent_is_its_peer_gone`）時常常是這樣（已決定的事項第 7 條）。
- 通知（dead-name、no-senders）由拿到 right 的那一端自己登記，`from_rights` 現在就是這樣。

### Windows

- 通道的一端是 named pipe 的一端。兩端不對稱：host 那一端的每次寫入前面有表頭（幾個位元組、幾個 handle、每個 handle 在 child 裡的數值），寫入當下用它留的 child 的 process handle（只有 `PROCESS_DUP_HANDLE`）把 handle 複製進 child；child 那一端寫的是核心的位元組、沒有表頭，host 這一側沒有把位元組變成 handle 的程式。
- host 建一對：`pipe()` 已經在同一個 process 裡建好兩端。server 那一端複製進拿能附的一端的 child，client 那一端複製進另一個。
- **能附的那一端要對方的 process handle**（`Channel::host(pipe, child)`）。拿到它的 child 沒有。兩個做法，選了第一個（`README.md` 的已決定的事項第 4 條）：
  - host 把另一個 child 的 process handle（只有 `PROCESS_DUP_HANDLE`）也複製給它。這個權限能把那個 process 的任何 handle 複製出來，包括它自己的 process 的 handle，等於完全控制它。2026-12-19 在 Windows 11（10.0.26300）上實測：對一個 process 只開 `PROCESS_DUP_HANDLE`，`GetProcessId` 和 `TerminateProcess` 都是 `ERROR_ACCESS_DENIED`；用它 `DuplicateHandle` 那個 process 的 pseudo handle（`-1`）、`DUPLICATE_SAME_ACCESS`，拿到的 handle `GetProcessId` 得到、`TerminateProcess` 結束得了它。Microsoft 的「Process Security and Access Rights」也寫了這件事。
  - handle 由 host 代為複製：拿能附的一端的 child 把要附的 handle 先交給 host，host 複製進另一個 child、把數值告訴它。要 child 往 host 交 handle（現在沒有）和一段多出來的協定。
- **Chromium 的做法**（2026-12-19 讀 `mojo/core/ipcz_driver/transport.cc`、`transport.h`、`invitation.cc`、`third_party/ipcz/src/ipcz/node.cc`、`node_link.cc`、`node_messages_generator.h`）：
  - 一條 transport 能不能直接傳 handle 看 `CanTransmitHandles`：一端是 broker，或手上有對方的 process handle、而且被對方信任。由誰複製看 `handle_owner`：送的一方把 handle 複製進收的一方（`kRecipient`），或只送數值、收的一方從送的一方拉出來（`kSender`）。`EncodeHandle`、`DecodeHandle` 都不收 pseudo handle。
  - broker 介紹兩個 process 時（`Node::IntroduceRemoteNodes`）建一對 transport、各給一個，不帶對方的 process handle（broker 到 child 的 transport 不信任對方，`ShouldSerializeProcessHandle` 是 false）。所以 renderer 和 GPU process 之間不直接傳 handle。
  - 傳不了時，parcel 裡的 handle 經過 broker 轉（`AcceptParcelDriverObjects`：broker 從送的一方拉出來，用它對收的一方的 process handle 複製進去），其餘的直接送（`AcceptParcelWithoutDriverObjects`）；收的一方照 `(sublink, sequence_number)` 把兩半合起來，先到的等後到的。整則訊息轉送時（`NodeLink::Transmit` 的 `RelayMessage`）也靠序號排回順序。
  - 【沒查證】browser 給 child 的 process handle 有哪些權限、`Message::CanTransmitOn` 的內容。
- **Firefox 的做法**（同一天讀 `ipc/chromium/src/chrome/common/ipc_channel_win.cc`）：只有 privileged 的那一端（`MODE_SERVER`）用對方的 pid `OpenProcess(PROCESS_DUP_HANDLE)`，送的時候複製進對方、收的時候從對方拉出來（`DUPLICATE_CLOSE_SOURCE`）；另一端只寫、只收數值。content process 和 GPU process 之間哪一端是 privileged【沒查證】。

## 一端在路上的時候

K4（對方不在了一定會知道）和 K5（通道的另一端只有對方）現在的論證假設「host 建好之後一端自己留著、一端在啟動時交給 child」。一端在訊息裡時，每個時候是誰拿著：

| 時候 | Linux | macOS | Windows |
| --- | --- | --- | --- |
| host 建好、還沒送 | host 的兩個 fd | host 的四個 right | host 的兩個 handle |
| 在 host 的佇列裡（還沒寫出去） | host 的 fd；通道結束時佇列丟掉，fd 關掉 | host 的 right；同左 | host 的 handle；同左 |
| 寫出去了、child 還沒讀 | kernel 在那則訊息裡拿著；child 的 socket 關掉時跟著放掉（`an_end_that_a_child_never_read_is_its_peer_gone`） | 在 child 的 port 的佇列裡；port 死掉時訊息連同 right 被毀掉。child 還沒向 rendezvous 拿它的 port 就結束時，port 在 host 的 rendezvous 裡，host 說了 `child_gone` 才放掉（同一個測試；它第一次在 macOS 上跑時沒說 `child_gone`，等了 20 秒失敗） | 已經複製進 child 的 process，process 結束時關掉；寫入沒發出去時 host 從 child 裡關掉（現在對 region 的做法） |
| child 讀到、變成通道 | child 的 | child 的 | child 的 |
| child 讀到、沒變成通道（值被丟掉） | `ChannelEnd` drop 時關掉 | 同左 | 同左 |

每一格的結果都要是：那一端沒了的時候，另一端聽到「對方不在了」一次。host 自己不留任何一份，所以 host 活著不會讓一條兩邊都不在了的通道看起來還在。

K5：一端只經過 host 的兩條通道過去，每條通道的另一端只有那個 child（現在的 K5）；拿到不能附的一端的 child 不能把它再交給別人（它在哪條通道上都不能附 handle）。拿到能附的一端的 child 是被信任的（它本來就能對另一端做任何事）。

## 哪些論證要改

| | 現在 | 這份之後 |
| --- | --- | --- |
| 信任誰 | host 不信任 child；child 信任 host；兩個 child 互不信任 | 多一條：拿到不能附的一端的 child 信任拿到能附的一端的 child；反過來不信任 |
| G3 | 每個 handle 最多變成值裡的一個檔案 | 檔案，或通道的一端的一部分 |
| G5 | 會等對方的只有 `wait_region`，renderer 等 Browser | renderer 也會等拿能附的一端的 child（GPU process）：它卡住時 renderer 等到它的通道結束為止 |
| I5 | child 信任 host 的那幾處 | 同樣的幾處對拿能附的一端的 child 也成立；多一處：child 把 host 給的 handle 變成通道的一端 |
| I7 | 端點交給迴圈時是搬進去的 | 多一條：`ChannelEnd` 變成通道時被消耗掉 |
| K4、K5 | 見上一節 | 加上「在路上」的每一格，各有測試 |
| G1、G2、G4、G6 到 G11 | 對一條通道的兩端寫的 | 不變：這條通道的兩端一個能附、一個不能，和 host 對 child 的一樣 |

核心的協定（`core/` 裡的訊息、順序、region、pipe、credit、ring）不改，Verus 的四塊證明和 TLA+、loom 的模型不用動。codec 多認一種值，`endpoint` 的 fuzzer 要加這種 handle。

## 實作時確認的

草稿列成沒確認的三件：

- 寫出去了、child 還沒讀就結束時，Linux 和 macOS 的 kernel 會放掉訊息裡的 fd 和 right：上表那兩格，各有測試。
- macOS 的通道層 handle 改成兩種 right 之後，「收到的 receive right 不是 handle，放掉」的測試換成 `a_receive_right_is_a_handle_but_no_region_nor_file`：receive right 照順序到、是送的那個 port，但 map 不成 region、變不成檔案（2026-12-20）。
- 一則訊息最多 16 個 handle：一端在 macOS 上佔兩個、Windows 上能附的那一端佔兩個，寫進了 `crates/ipc/README.md` 的 `channel_end`。
