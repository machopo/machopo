# RFC 0185 的進度：`BlobRegistry`（Browser 側跨行程 Blob 儲存與串流讀取底座）

- 開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol::blob` 與獨立 `blob_storage` crate 核心 | 待辦 | — |
| 第 2 段：`StoragePartition`／`IoThreadHost`／worker IPC 路由與 `dom::BlobData` `Remote` backing | 待辦 | — |
| 第 3 段：6 處 `dom_api` 消費者接線、端對端／突變測試與文件定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 儲存核心與串流 | `protocol::blob` 與獨立 `blob_storage` crate（`BlobId`、per-`RendererId` capability refcount + `forget_renderer`、RAII `BlobLease`、扁平 `Arc<[BlobItem]>`［`Bytes`/`File`］展平與上限、`Broken` 狀態、背景讀取執行緒串流至 `ipc::data_pipe::Producer` 含錯誤／截斷偵測與 `closed_by`） | 待第 1 段 |
| IPC 與 `BlobData` | `StoragePartition` 持有與關閉、`IoThreadHost` 直接處理註冊／讀取／釋放／斷線清理、worker `post_to_worker` 直送、`dom::BlobData` `InMemory \| Remote { handle, range }`、零 IPC 本地 `slice()`、composite `new Blob([...])` fire-and-forget 註冊與釋放通知 | 待第 2 段 |
| 消費者接線 | `blob.rs`、`file_reader.rs`（含 `abort()` 取消）、`canvas.rs`（`createImageBitmap`）非同步串流讀取；`url.rs` 與 `net::BlobUrlRegistry` 以 `BlobLease` 直讀（含 `206 Range`）；`body.rs`／`form_data.rs`（`request.rs`/`response.rs`/`xhr.rs`/`forms.rs`）結構化 `BodyPart` 上傳免回傳 renderer（零 `ReadBlobSync`） | 待第 3 段 |

## 做過的檢查

- 2026-12-10：草稿定案並排程（確認方案 A 與 `0-1A`、`0-2A`、`0-3A`、`0-4A`，分 3 段落地；基準 `main` `23179cea`）。
