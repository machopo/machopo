//! What crosses the process boundary between the browser, the renderer and
//! Viz can be serialized, so the renderer could be a process of its own
//! later: checked when this compiles. A data pipe in a message is one of
//! them (it crosses with the message, by `ipc`'s codec alone). What a
//! message between the browser and Viz, which share a process, may still
//! carry that `#[serde(skip)]` drops is listed by `python3
//! scripts/sanity.py boundary`.

use serde::Serialize;
use serde::de::DeserializeOwned;

use protocol::blob::{BlobClientEvent, BlobHostRequest};
use protocol::bounded::{MAX_MESSAGE_WIRE_LEN, ROUTED_ENVELOPE_MAX_LEN, WireBudgetError};
use protocol::broadcast_channel::{BroadcastChannelEvent, BroadcastChannelHostRequest};
use protocol::gpu_channel::{GpuInit, ToClient, ToGpu, VSyncTick};
use protocol::gpu_raster::{
    BatchImage, BatchTile, CanvasRead, CanvasRows, DrawnOver, GpuRasterClientMsg, GpuRasterMsg,
    LentPicture, LentVideo, MAX_BATCH_IMAGES, MAX_BATCH_LENT, MAX_BATCH_TILES, MAX_BATCH_VIDEOS,
    MAX_IMAGES, MAX_READ_BYTES, PictureForWebGl, PictureOfWebGl, PresentedCanvasId,
    PresentedPicture, RasterRecorder, TileBatch, TilePart, ToGpuRaster,
};
use protocol::indexed_db::{
    BoundedIdbDatabases, BoundedIdbMetadata, BoundedIdbName, BoundedIdbOp, BoundedIdbOpResult,
    BoundedIdbScope, IdbClientEvent, IdbHostRequest, IdbKeyPath, IdbKeyRange, IdbString,
    IdbWireError, IdbWireOp, MAX_IDB_ERROR_MESSAGE_BYTES, MAX_IDB_KEY_PATH_ITEMS,
    MAX_IDB_NAME_UTF16_UNITS, MAX_IDB_SCOPE_STORES,
};
use protocol::input::{ClipboardToken, MAX_IME_TEXT_BYTES, bounded_ime_text};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    BoundedStorageAreaItems, ClipboardPayload, ClipboardReadResult, CompositorMsg,
    FrameReplicationState, MAX_CLIPBOARD_INLINE_BYTES, MAX_CLIPBOARD_TOTAL_BYTES,
    OpenedStorageArea, RendererHostMsg, RendererMsg, Routed, TextInputState,
};
use protocol::video_decoder::{
    DecodedBy, DecodedPictureInfo, FromVideoDecoder, MAX_EXTRA_DATA_BYTES, MAX_PACKET_BYTES,
    PictureSamples, ToVideoDecoder, VideoCodec, VideoDecoderClientMsg, VideoDecoderConfig,
    VideoDecoderMsg,
};
use protocol::viz::{
    AggregatedHitTestRegion, AggregatedHitTestRegions, BeginFrameArgs,
    CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, CopyOutputRequestId, CopyOutputResult,
    DecodedPictureId, DisplayMsg, FrameSinkClient, FrameSinkId, GpuInfo, HeldForRaster,
    HitTestFlags, I420Layout, LocalSurfaceId, MAX_AGGREGATED_HIT_TEST_REGIONS,
    MAX_COPY_OUTPUT_BYTES, MAX_GPU_TEXT_BYTES, MAX_VIDEO_IMAGE_BYTES, Mailbox, PlaneLayout,
    SharedImageFormat, SharedImageLimits, ShownVideoFrame, ToSink, VideoDecoderId,
    VideoFramesShown, VideoStreamId, VizHostMsg, VizInit, VizMsg, YuvColorSpace, YuvMatrix,
    YuvRange, gpu_text,
};
use protocol::webdriver::WebDriverCommand;
use protocol::webgl::{
    ActiveInfo, Answer, Awaited, BytesOf, CanvasConversion, CanvasForWebGl, Command, Compiled,
    Created, DrawingBufferAttributes, Extension, FromWebGl, Limits, Linked, Log, MAX_BATCH_BYTES,
    Numbers, Pixels, PixelsOf, PresentedRows, ProgramId, QueryId, Question, ShaderId, SyncId, Text,
    TextOf, ToWebGl, UniformBlock, UniformPlace, VideoConversion, WebGl2Limits, WebGlAsk,
    WebGlClientMsg, WebGlContextId, WebGlMsg, WebGlPictureId, WebGlVersion, commands, push,
};
use protocol::websocket::{WebSocketClientEvent, WebSocketHostRequest};
use protocol::{
    BigBuffer, BoundedBigBuffer, BoundedString, BoundedVec, DevToolsFrameToken, FrameToken,
    LocalFrameToken, MaxWireLen, PageToken, RemoteFrameToken,
};

/// A message that may go to another process.
fn crosses<T: Serialize + DeserializeOwned + Send + 'static>() {}

/// A cross-process wire message that also carries a compile-time `MaxWireLen`.
fn crosses_wire<T: Serialize + DeserializeOwned + MaxWireLen + Send + 'static>() {}

#[test]
fn the_messages_across_the_boundary_can_be_serialized() {
    // Identity types, replicated state, and prescan results.
    crosses_wire::<LocalFrameToken>();
    crosses_wire::<RemoteFrameToken>();
    crosses_wire::<FrameToken>();
    crosses_wire::<DevToolsFrameToken>();
    crosses_wire::<PageToken>();
    crosses_wire::<FrameReplicationState>();
    crosses_wire::<ScriptEngineKind>();
    // Browser -> renderer's main thread, and back (routed envelopes).
    crosses_wire::<Routed<RendererMsg>>();
    crosses_wire::<Routed<RendererHostMsg>>();
    // Browser and Viz -> renderer's compositor thread.
    crosses_wire::<Routed<CompositorMsg>>();
    // Sub-protocol root enums.
    crosses_wire::<IdbHostRequest>();
    crosses_wire::<IdbClientEvent>();
    crosses_wire::<BlobHostRequest>();
    crosses_wire::<BlobClientEvent>();
    crosses_wire::<WebSocketHostRequest>();
    crosses_wire::<WebSocketClientEvent>();
    crosses_wire::<BroadcastChannelHostRequest>();
    crosses_wire::<BroadcastChannelEvent>();
    crosses_wire::<WebDriverCommand>();
    // Compositor -> Browser IO thread -> Viz.
    crosses_wire::<ToSink>();
    crosses_wire::<CompositorFrameSinkMsg>();
    // Viz -> the client, by the client's end.
    crosses_wire::<CompositorFrameSinkClientMsg>();
    // Renderer <-> its videos' decoders in the GPU process.
    crosses_wire::<ToVideoDecoder>();
    crosses_wire::<FromVideoDecoder>();
    crosses_wire::<PictureSamples>();
    // Renderer <-> its WebGL contexts in the GPU process.
    crosses_wire::<ToWebGl>();
    crosses_wire::<FromWebGl>();
    // Renderer <-> what draws its tiles in the GPU process.
    crosses_wire::<ToGpuRaster>();
    crosses_wire::<GpuRasterClientMsg>();
    crosses_wire::<CanvasRows>();
    // Viz -> browser.
    crosses_wire::<VizHostMsg>();
    crosses_wire::<CopyOutputRequestId>();
    // Browser -> Viz, as it starts.
    crosses_wire::<VizInit>();
    // Browser <-> a GPU process.
    crosses_wire::<GpuInit>();
    crosses_wire::<ToGpu>();
    crosses_wire::<VSyncTick>();
    crosses_wire::<ToClient>();
    crosses_wire::<DisplayMsg>();
    // In-process browser <-> Viz queue (holds the clients' ends, which are
    // `#[serde(skip)]`).
    crosses::<VizMsg>();
}

/// What a renderer sends a decoder of its in the GPU process, and what that
/// says, come as they were sent; a packet that is too long doesn't, nor do more
/// samples than any picture has.
#[test]
fn what_a_videos_decoder_is_sent_and_says_round_trips() {
    let decoder = VideoDecoderId(5);
    let size = gfx::Size::new(1920, 1080);
    let packet = |time, data: &[u8]| VideoDecoderMsg::Decode {
        time,
        data: BoundedBigBuffer::try_copy_from_slice(data).unwrap(),
    };
    let at = std::time::Duration::from_micros(41_708);
    let config = |by, codec, extra_data: &[u8]| VideoDecoderConfig {
        by,
        codec,
        extra_data: BoundedBigBuffer::try_copy_from_slice(extra_data).unwrap(),
        size,
    };
    for msg in [
        VideoDecoderMsg::Create(config(DecodedBy::Software, VideoCodec::H264, &[1, 0x64])),
        VideoDecoderMsg::Create(config(DecodedBy::Hardware, VideoCodec::Vp9, &[])),
        packet(Some(at), &[0, 0, 0, 1, 0x65]),
        packet(None, &[]),
        VideoDecoderMsg::Finish,
        VideoDecoderMsg::Reset,
        VideoDecoderMsg::Release { picture: 6 },
        VideoDecoderMsg::Read { picture: 6 },
        VideoDecoderMsg::Close,
    ] {
        let sent = ToVideoDecoder { decoder, msg };
        // Nothing compares them but what they say of themselves.
        assert_eq!(format!("{:?}", round_trip(&sent)), format!("{sent:?}"));
    }
    let info = DecodedPictureInfo {
        size,
        pixel_aspect: Some((4, 3)),
        matrix: 1,
        is_full_range: true,
    };
    for msg in [
        VideoDecoderClientMsg::Taken { packets: 3 },
        VideoDecoderClientMsg::Picture {
            epoch: 2,
            picture: 6,
            time: at,
            info,
        },
        VideoDecoderClientMsg::Finished { epoch: 2 },
        VideoDecoderClientMsg::Lost,
    ] {
        let said = FromVideoDecoder { decoder, msg };
        assert_eq!(round_trip(&said), said);
    }
    let picture = DecodedPictureId { decoder, number: 6 };
    for samples in [None, Some(vec![16; 6])] {
        let samples = samples.map(|samples| BoundedBigBuffer::try_new(samples).unwrap());
        let said = PictureSamples { picture, samples };
        assert_eq!(round_trip(&said), said);
    }
    for (extra, is_taken) in [(0, true), (1, false)] {
        let samples = BigBuffer::from(vec![0; MAX_VIDEO_IMAGE_BYTES + extra]);
        let wire = encode(&(picture, Some(samples)));
        assert_eq!(decode::<PictureSamples>(&wire).is_ok(), is_taken);
    }

    /// `VideoDecoderMsg` as it is on the wire, without its limits.
    #[derive(Serialize)]
    enum Unchecked {
        Create {
            /// Which ones, of those that there are.
            by: u32,
            codec: u32,
            extra_data: BigBuffer,
            size: gfx::Size,
        },
        Decode {
            time: Option<std::time::Duration>,
            data: BigBuffer,
        },
    }
    let taken = |msg: &Unchecked| {
        let wire = encode(&(decoder, msg));
        decode::<ToVideoDecoder>(&wire).is_ok()
    };
    let create = |by, codec, len| Unchecked::Create {
        by,
        codec,
        extra_data: vec![0; len].into(),
        size,
    };
    for (which, is_taken) in [(0, true), (1, true), (2, false)] {
        assert_eq!(taken(&create(which, 0, 0)), is_taken, "{which}");
        assert_eq!(taken(&create(0, which, 0)), is_taken, "{which}");
    }
    for (extra, is_taken) in [(0, true), (1, false)] {
        assert_eq!(taken(&create(0, 0, MAX_EXTRA_DATA_BYTES + extra)), is_taken);
        let data = vec![0; MAX_PACKET_BYTES + extra].into();
        assert_eq!(taken(&Unchecked::Decode { time: None, data }), is_taken);
    }
}

/// What a renderer sends a WebGL context of its in the GPU process, and what that says,
/// come as they were sent; more commands than one message may have don't.
#[test]
fn what_a_webgl_context_is_sent_and_says_round_trips() {
    let context = WebGlContextId(5);
    let mut batch = Vec::new();
    let cleared = Command::Clear { mask: 1 << 14 };
    push(&mut batch, &cleared).unwrap();
    let batch = BoundedBigBuffer::try_new(batch).unwrap();
    let size = gfx::Size::new(300, 150);
    let create = |version, local_root| WebGlMsg::Create {
        version,
        size,
        buffer: DrawingBufferAttributes::default(),
        local_root,
    };
    for msg in [
        create(WebGlVersion::One, None),
        create(WebGlVersion::Two, Some(LocalFrameToken([0xA5; 16]))),
        WebGlMsg::Commands(batch),
        WebGlMsg::Video {
            picture: DecodedPictureId {
                decoder: VideoDecoderId(u64::MAX),
                number: 3,
            },
            conversion: VideoConversion {
                color_space: YuvColorSpace {
                    matrix: YuvMatrix::Bt709,
                    range: YuvRange::Full,
                },
                rotation: gfx::VideoRotation::ThreeQuarters,
                is_flipped: true,
            },
        },
        WebGlMsg::Canvas {
            picture: CanvasForWebGl(u64::MAX),
            size: gfx::Size::new(300, 150),
            conversion: CanvasConversion {
                is_flipped: true,
                is_unpremultiplied: false,
            },
        },
        WebGlMsg::Show(9),
        WebGlMsg::Copy(u64::MAX),
        WebGlMsg::Present,
        WebGlMsg::Submit,
        WebGlMsg::ReadPresented { from: u32::MAX },
        WebGlMsg::Finish,
        WebGlMsg::Ask(Question::Error),
        WebGlMsg::Ask(Question::Integers(Numbers::OfContext { name: 0x0C10 })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfBuffer {
            target: 0x8892,
            name: 0x8764,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::OffsetOfAttribute {
            index: 3,
            name: 0x8645,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfPrecision {
            shader: 0x8B31,
            precision: 0x8DF2,
        })),
        WebGlMsg::Ask(Question::Floats(Numbers::OfAttribute {
            index: 3,
            name: 0x8626,
        })),
        WebGlMsg::Ask(Question::Floats(Numbers::OfUniform {
            program: ProgramId(2),
            location: 7,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfTexture {
            target: 0x0DE1,
            name: 0x2801,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfRenderbuffer { name: 0x8D42 })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfAttachment {
            target: 0x8CA9,
            attachment: 0x8CE0,
            name: 0x8CD0,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::StatusOfFramebuffer {
            target: 0x8CA9,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfRenderbufferFormat {
            format: 0x8058,
            name: 0x80A9,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfIndexed {
            name: 0x8A29,
            index: 71,
        })),
        WebGlMsg::Ask(Question::Integers(Numbers::OfUniformBlock {
            program: ProgramId(2),
            block: 1,
            name: 0x8A3F,
        })),
        WebGlMsg::Ask(Question::BufferBytes(BytesOf {
            target: 0x8892,
            offset: i64::MIN,
            bytes: u32::MAX,
        })),
        WebGlMsg::Ask(Question::Done(
            BoundedVec::try_new(vec![
                Awaited::Query(QueryId(u32::MAX)),
                Awaited::Fence(SyncId(4)),
            ])
            .unwrap(),
        )),
        WebGlMsg::Ask(Question::Pixels(PixelsOf {
            x: i32::MIN,
            y: -1,
            width: 3,
            height: i32::MAX,
            format: 0x1908,
            kind: 0x1401,
            bytes: u32::MAX,
        })),
        WebGlMsg::Ask(Question::IsEnabled(0x0C11)),
        WebGlMsg::Ask(Question::Compiled(ShaderId(1))),
        WebGlMsg::Ask(Question::Linked(ProgramId(2))),
        WebGlMsg::Ask(Question::IsCompiled(ShaderId(1))),
        WebGlMsg::Ask(Question::IsLinked(ProgramId(2))),
        WebGlMsg::Ask(Question::Text(TextOf::Renderer)),
        WebGlMsg::Ask(Question::Text(TextOf::Shader(ShaderId(1)))),
        WebGlMsg::Close,
    ] {
        let sent = ToWebGl { context, msg };
        let came = round_trip(&sent);
        assert_eq!(came, sent);
        if let WebGlMsg::Commands(batch) = came.msg {
            let read: Vec<_> = commands(&batch).collect();
            assert_eq!(read, [Ok(cleared)]);
        }
    }
    let [attribute, uniform, varying] = [
        ("position", 1, 0),
        ("lights[0].at", 4, -1),
        ("moved", 1, -1),
    ]
    .map(|(name, size, location)| ActiveInfo {
        name: BoundedString::try_new(name).unwrap(),
        kind: 0x8B50,
        size,
        location,
    });
    let created = Created {
        limits: Limits {
            max_viewport_dims: [32768, 16384],
            aliased_point_size_range: [0.125, 8191.875],
            ..Limits::LEAST
        },
        extensions: [Extension::ALL[0], Extension::WebglPolygonMode]
            .into_iter()
            .collect(),
        webgl_2: Some(WebGl2Limits {
            max_element_index: 0xFFFF_FFFF,
            max_texture_lod_bias: 15.5,
            ..WebGl2Limits::LEAST
        }),
        has_astc_hdr: true,
        has_coherent_planes: true,
        is_antialiased: true,
    };
    let log = Log::new("ERROR: 0:1: 'x' : syntax error");
    let place = UniformPlace {
        block: 0,
        offset: 16,
        array_stride: 32,
        matrix_stride: -1,
        is_row_major: true,
    };
    let block = UniformBlock {
        name: BoundedString::try_new("Lights[1]").unwrap(),
        size: 64,
        in_vertex_shader: false,
        in_fragment_shader: true,
        uniforms: BoundedVec::try_new(vec![0]).unwrap(),
    };
    for msg in [
        WebGlClientMsg::Taken { bytes: 1 << 20 },
        WebGlClientMsg::Answer(Answer::Created(Box::new(created))),
        WebGlClientMsg::Answer(Answer::Error(0x0502)),
        WebGlClientMsg::Answer(Answer::Integers(
            BoundedVec::try_new(vec![-1, 0, 300, 150]).unwrap(),
        )),
        WebGlClientMsg::Answer(Answer::Floats(BoundedVec::try_new(vec![0.5]).unwrap())),
        WebGlClientMsg::Answer(Answer::IsEnabled(true)),
        WebGlClientMsg::Answer(Answer::IsDone(true)),
        WebGlClientMsg::Answer(Answer::Text(Text::new("SPIR-V"))),
        WebGlClientMsg::Answer(Answer::Compiled(Compiled {
            is_ok: false,
            log: log.clone(),
        })),
        WebGlClientMsg::Answer(Answer::Linked(Linked {
            is_ok: true,
            is_valid: false,
            log,
            attributes: BoundedVec::try_new(vec![attribute]).unwrap(),
            uniforms: BoundedVec::try_new(vec![uniform]).unwrap(),
            places: BoundedVec::try_new(vec![place]).unwrap(),
            blocks: BoundedVec::try_new(vec![block]).unwrap(),
            varyings: BoundedVec::try_new(vec![varying]).unwrap(),
            varyings_mode: 0x8C8D,
        })),
        WebGlClientMsg::Answer(Answer::BufferBytes(None)),
        WebGlClientMsg::Answer(Answer::Done(
            BoundedVec::try_new(vec![None, Some(u32::MAX)]).unwrap(),
        )),
        WebGlClientMsg::Answer(Answer::BufferBytes(Some(
            BoundedBigBuffer::try_new(vec![3, 2, 1]).unwrap(),
        ))),
        WebGlClientMsg::Answer(Answer::Pixels(Pixels {
            columns: 1,
            rows: u32::MAX,
            bytes: BoundedBigBuffer::try_new(vec![1, 2, 3]).unwrap(),
        })),
        WebGlClientMsg::Presented(None),
        WebGlClientMsg::Presented(Some(PresentedRows {
            size,
            is_premultiplied: true,
            color_space: gfx::PredefinedColorSpace::DisplayP3,
            bytes: BoundedBigBuffer::try_new(vec![4, 5, 6]).unwrap(),
        })),
        WebGlClientMsg::Lost,
    ] {
        let said = FromWebGl { context, msg };
        assert_eq!(round_trip(&said), said);
    }

    /// `WebGlMsg` as it is on the wire, without its limit.
    #[derive(Serialize)]
    enum Unchecked {
        #[expect(dead_code, reason = "so that the next has its number")]
        Create,
        Commands(BigBuffer),
    }
    for (extra, is_taken) in [(0, true), (1, false)] {
        let batch = vec![0; MAX_BATCH_BYTES + extra].into();
        let wire = encode(&(context, Unchecked::Commands(batch)));
        assert_eq!(decode::<ToWebGl>(&wire).is_ok(), is_taken);
    }
}

/// Tiles that a renderer has the GPU draw come as they were sent, and so does
/// whether it does; more of them than a batch has don't.
#[test]
fn what_a_renderers_tiles_are_drawn_with_round_trips() {
    let batch = TileBatch {
        sink: Some(FrameSinkId {
            client_id: 4,
            sink_id: 2,
        }),
        tiles: BoundedVec::try_new(vec![
            BatchTile {
                mailbox: Mailbox(7),
                size: gfx::Size::new(256, 128),
                over: DrawnOver::Nothing,
            },
            BatchTile {
                mailbox: Mailbox(u64::MAX),
                size: gfx::Size::new(3, 2),
                over: DrawnOver::Part(TilePart {
                    of: Mailbox(7),
                    rect: gfx::Rect::new(2, 1, 1, 1),
                }),
            },
            BatchTile {
                mailbox: Mailbox(1),
                size: gfx::Size::new(8192, 5),
                over: DrawnOver::Picture(LentPicture {
                    picture: Mailbox(8),
                    image: u64::MAX,
                }),
            },
        ])
        .unwrap(),
        images: BoundedVec::try_new(vec![BatchImage {
            image: u64::MAX,
            size: gfx::Size::new(5, 9),
            after: 1,
        }])
        .unwrap(),
        lent: BoundedVec::try_new(vec![LentPicture {
            picture: Mailbox(6),
            image: u64::MAX - 1,
        }])
        .unwrap(),
        videos: BoundedVec::try_new(vec![LentVideo {
            picture: DecodedPictureId {
                decoder: VideoDecoderId(5),
                number: u64::MAX,
            },
            conversion: VideoConversion {
                color_space: YuvColorSpace {
                    matrix: YuvMatrix::Bt601,
                    range: YuvRange::Full,
                },
                rotation: gfx::VideoRotation::Half,
                is_flipped: true,
            },
            image: u64::MAX - 2,
        }])
        .unwrap(),
        words: 7,
        // Those go in regions, which only a channel has.
        commands: Default::default(),
    };
    let GpuRasterMsg::Draw(came) = round_trip(&GpuRasterMsg::Draw(batch.clone())) else {
        panic!("not what was sent");
    };
    assert_eq!((came.sink, came.words), (batch.sink, batch.words));
    assert_eq!(came.tiles, batch.tiles);
    assert_eq!(came.images, batch.images);
    assert_eq!(came.lent, batch.lent);
    assert_eq!(came.videos, batch.videos);
    let gone = BoundedVec::try_new(vec![3, u64::MAX]).unwrap();
    let GpuRasterMsg::LetGoOfImages(came) = round_trip(&GpuRasterMsg::LetGoOfImages(gone.clone()))
    else {
        panic!("not what was sent");
    };
    assert_eq!(came, gone);
    for (msg, is_it) in [
        (
            GpuRasterMsg::Begin,
            (|msg| matches!(msg, GpuRasterMsg::Begin)) as fn(_) -> _,
        ),
        (GpuRasterMsg::LetGo, |msg| {
            matches!(msg, GpuRasterMsg::LetGo)
        }),
        (GpuRasterMsg::DestroyPicture(Mailbox(u64::MAX)), |msg| {
            matches!(msg, GpuRasterMsg::DestroyPicture(Mailbox(u64::MAX)))
        }),
        (GpuRasterMsg::DestroyPictures(Mailbox(u64::MAX)), |msg| {
            matches!(msg, GpuRasterMsg::DestroyPictures(Mailbox(u64::MAX)))
        }),
    ] {
        assert!(is_it(round_trip(&msg)), "{msg:?}");
    }
    let of_webgl = PictureOfWebGl {
        mailbox: Mailbox(u64::MAX),
        picture: WebGlPictureId {
            context: WebGlContextId(3),
            number: u64::MAX,
        },
        size: gfx::Size::new(300, 150),
    };
    let GpuRasterMsg::WebGl(came) = round_trip(&GpuRasterMsg::WebGl(of_webgl)) else {
        panic!("not what was sent");
    };
    assert_eq!(came, of_webgl);
    let for_webgl = PictureForWebGl {
        mailbox: Mailbox(u64::MAX),
        picture: CanvasForWebGl(5),
    };
    let GpuRasterMsg::ForWebGl(came) = round_trip(&GpuRasterMsg::ForWebGl(for_webgl)) else {
        panic!("not what was sent");
    };
    assert_eq!(came, for_webgl);
    let presented = PresentedPicture {
        canvas: PresentedCanvasId(u64::MAX),
        mailbox: Mailbox(6),
        size: gfx::Size::new(300, 150),
    };
    let GpuRasterMsg::Present(came) = round_trip(&GpuRasterMsg::Present(presented)) else {
        panic!("not what was sent");
    };
    assert_eq!(came, presented);
    for recorder in [RasterRecorder::Tiles, RasterRecorder::Canvases] {
        let msg = GpuRasterMsg::LetGo;
        let came = round_trip(&ToGpuRaster { recorder, msg });
        assert_eq!(came.recorder, recorder);
        assert!(matches!(came.msg, GpuRasterMsg::LetGo));
    }
    let on = GpuRasterClientMsg::On {
        image_bytes: 1 << 28,
        canvas_bytes: 1 << 30,
    };
    for told in [on, GpuRasterClientMsg::Off] {
        assert_eq!(round_trip(&told), told);
    }
    let read = CanvasRead {
        picture: Mailbox(9),
        from: 11,
    };
    let GpuRasterMsg::Read(came) = round_trip(&GpuRasterMsg::Read(read)) else {
        panic!("not what was sent");
    };
    assert_eq!(came, read);
    for (len, is_taken) in [
        (3, true),
        (MAX_READ_BYTES, true),
        (MAX_READ_BYTES + 1, false),
    ] {
        let rows = vec![5; len];
        // As it is on the wire, without its limit.
        let wire = encode(&(read, Some(BigBuffer::from(rows.clone()))));
        let came = decode::<CanvasRows>(&wire);
        assert_eq!(came.is_ok(), is_taken, "{len}");
        if let Ok(came) = came {
            assert!(came.read == read && came.rows.unwrap().as_bytes()[..] == rows[..]);
        }
    }
    let none = CanvasRows { read, rows: None };
    assert_eq!(round_trip(&none), none);

    /// `GpuRasterMsg` as it is on the wire, without its limits.
    #[derive(Serialize)]
    enum Unchecked {
        #[expect(dead_code, reason = "so that the next has its number")]
        Begin,
        LetGoOfImages(Vec<u64>),
        #[expect(dead_code, reason = "so that the next has its number")]
        Images,
        Draw {
            sink: Option<FrameSinkId>,
            tiles: Vec<BatchTile>,
            images: Vec<BatchImage>,
            lent: Vec<LentPicture>,
            videos: Vec<LentVideo>,
            words: u32,
            commands: Vec<Vec<u8>>,
        },
    }
    for (extra, is_taken) in [(0, true), (1, false)] {
        let tiles = vec![batch.tiles[0]; MAX_BATCH_TILES + extra];
        let images = vec![batch.images[0]; MAX_BATCH_IMAGES + extra];
        let lent = vec![batch.lent[0]; MAX_BATCH_LENT + extra];
        let videos = vec![batch.videos[0]; MAX_BATCH_VIDEOS + extra];
        let draw = |tiles, images, lent, videos| Unchecked::Draw {
            sink: batch.sink,
            tiles,
            images,
            lent,
            videos,
            words: 0,
            commands: Vec::new(),
        };
        for msg in [
            draw(tiles, Vec::new(), Vec::new(), Vec::new()),
            draw(Vec::new(), images, Vec::new(), Vec::new()),
            draw(Vec::new(), Vec::new(), lent, Vec::new()),
            draw(Vec::new(), Vec::new(), Vec::new(), videos),
            Unchecked::LetGoOfImages(vec![7; MAX_IMAGES + extra]),
        ] {
            let taken = decode::<GpuRasterMsg>(&encode(&msg));
            assert_eq!(taken.is_ok(), is_taken);
        }
    }
}

/// `value`, encoded as a message is and decoded again.
fn round_trip<T: Serialize + DeserializeOwned>(value: &T) -> T {
    let mut wire = Vec::new();
    ipc::codec::encode(value, &mut ipc::codec::NoRegions, &mut wire).unwrap();
    ipc::codec::decode(&wire, &mut ipc::codec::NoRegions).unwrap()
}

#[test]
fn what_viz_tells_the_client_and_the_browser_round_trips() {
    let sink = FrameSinkId {
        client_id: 3,
        sink_id: 7,
    };
    let local_surface_id = LocalSurfaceId::default();
    for msg in [
        CompositorFrameSinkClientMsg::OnBeginFrame(BeginFrameArgs {
            sequence: 9,
            frame_time: 16.5,
            interval_ms: 8.25,
            seen_at: ipc::TimeTicks::now(),
        }),
        CompositorFrameSinkClientMsg::SharedImagePixelsReturned(Mailbox(11)),
        CompositorFrameSinkClientMsg::ContextLost,
        CompositorFrameSinkClientMsg::VideoFramesShown(VideoFramesShown {
            frames: BoundedVec::try_new(vec![ShownVideoFrame {
                stream: VideoStreamId(12),
                image: Mailbox(13),
            }])
            .unwrap(),
            at: ipc::TimeTicks::now(),
        }),
    ] {
        assert_eq!(round_trip(&msg), msg);
    }
    let region = AggregatedHitTestRegion {
        frame_sink_id: sink,
        flags: HitTestFlags::MINE,
        rect: gfx::RectF::new(1.0, 2.0, 30.0, 40.0),
        child_count: 0,
        transform: gfx::Transform::IDENTITY,
        device_scale_factor: 2.0,
        sorting_context_id: 0,
    };
    for msg in [
        VizHostMsg::FirstSurfaceActivation(sink),
        VizHostMsg::FrameTokenChanged(sink, 42, local_surface_id),
        VizHostMsg::AggregatedHitTestRegionListUpdated(
            AggregatedHitTestRegions::new(std::sync::Arc::from([region, region])).unwrap(),
        ),
        VizHostMsg::BadMessage(
            protocol::viz::ChildProcessId(4),
            protocol::viz::FrameSinkBadMessage::UnknownFrameSink,
        ),
        VizHostMsg::BadMessage(
            protocol::viz::ChildProcessId(4),
            protocol::viz::FrameSinkBadMessage::Invalid(
                protocol::viz::InvalidFrameSinkMsg::EmbedsSurface,
            ),
        ),
        VizHostMsg::BadMessage(
            protocol::viz::ChildProcessId(4),
            protocol::viz::FrameSinkBadMessage::SharedImagesPastLimit,
        ),
        VizHostMsg::BadMessage(
            protocol::viz::ChildProcessId(4),
            protocol::viz::FrameSinkBadMessage::VideoDecoder,
        ),
        VizHostMsg::BadMessage(
            protocol::viz::ChildProcessId(4),
            protocol::viz::FrameSinkBadMessage::WebGl,
        ),
        VizHostMsg::BadMessage(
            protocol::viz::ChildProcessId(4),
            protocol::viz::FrameSinkBadMessage::GpuRaster,
        ),
        VizHostMsg::DecodesVideos(true),
        VizHostMsg::OpensWebGl(true),
        VizHostMsg::AsksForWebGl {
            ask: WebGlAsk(u64::MAX),
            process: protocol::viz::ChildProcessId(4),
            local_root: Some(LocalFrameToken([0x5A; 16])),
        },
        VizHostMsg::AsksForWebGl {
            ask: WebGlAsk(1),
            process: protocol::viz::ChildProcessId(4),
            local_root: None,
        },
        VizHostMsg::WebGlBroke(WebGlAsk(2)),
        VizHostMsg::WebGlGone(WebGlAsk(2)),
        VizHostMsg::CopyOutputResult(
            CopyOutputRequestId(7),
            CopyOutputResult::new(gfx::Size::new(2, 1), vec![1, 2, 3, 4, 5, 6, 7, 8]),
        ),
        VizHostMsg::CopyOutputResult(CopyOutputRequestId(8), None),
        VizHostMsg::GpuFailed(gpu_text("no adapter")),
        VizHostMsg::GpuInfo(GpuInfo {
            vendor_id: 0x1002,
            device_id: 0x150e,
            device_string: gpu_text("AMD Radeon 890M"),
            driver_vendor: gpu_text("radv"),
            driver_version: gpu_text("Mesa"),
            adapter_type: gpu_text("IntegratedGpu"),
            backend: gpu_text("Vulkan"),
        }),
    ] {
        assert_eq!(round_trip(&msg), msg);
    }
}

/// What a GPU process tells the browser past its limits isn't read: a
/// hit-test list longer than Viz makes one, text longer than Viz cuts its
/// own to.
#[test]
fn what_viz_tells_the_browser_past_its_limits_isnt_read() {
    let region = AggregatedHitTestRegion {
        frame_sink_id: FrameSinkId {
            client_id: 1,
            sink_id: 1,
        },
        flags: HitTestFlags::MINE,
        rect: gfx::RectF::default(),
        child_count: 0,
        transform: gfx::Transform::IDENTITY,
        device_scale_factor: 1.0,
        sorting_context_id: 0,
    };
    let regions = vec![region; MAX_AGGREGATED_HIT_TEST_REGIONS];
    let longest = VizHostMsg::AggregatedHitTestRegionListUpdated(
        AggregatedHitTestRegions::new(std::sync::Arc::from(regions.clone())).unwrap(),
    );
    assert_eq!(round_trip(&longest), longest);
    let mut longer = regions;
    longer.push(region);
    assert!(AggregatedHitTestRegions::new(std::sync::Arc::from(longer.clone())).is_none());
    let wire = encode(&Unchecked::HitTest(longer));
    assert!(decode::<VizHostMsg>(&wire).is_err());

    let longest = "é".repeat(MAX_GPU_TEXT_BYTES / 2);
    assert_eq!(gpu_text(&longest).as_str(), longest);
    assert_eq!(gpu_text(&format!("{longest}é")).as_str(), longest);
    // Cut at a character's end.
    assert_eq!(
        gpu_text(&format!("a{longest}")).len(),
        MAX_GPU_TEXT_BYTES - 1
    );
    let wire = encode(&Unchecked::GpuFailed(format!("{longest}é")));
    assert!(decode::<VizHostMsg>(&wire).is_err());
    let wire = encode(&Unchecked::GpuFailed(longest.clone()));
    assert_eq!(
        decode::<VizHostMsg>(&wire).unwrap(),
        VizHostMsg::GpuFailed(gpu_text(&longest))
    );

    // A copy's pixels are no more than a message holds: an output past
    // them has no copy.
    let size = gfx::Size::new(1, 1);
    assert!(CopyOutputResult::new(size, vec![0; MAX_COPY_OUTPUT_BYTES]).is_some());
    assert!(CopyOutputResult::new(size, vec![0; MAX_COPY_OUTPUT_BYTES + 1]).is_none());
}

/// `VizHostMsg`'s variants as they are on the wire, without their limits:
/// what a GPU process that doesn't keep to them sends.
#[derive(Serialize)]
enum Unchecked {
    #[expect(
        dead_code,
        reason = "a variant before the ones sent, for their indices"
    )]
    FirstSurfaceActivation,
    #[expect(
        dead_code,
        reason = "a variant before the ones sent, for their indices"
    )]
    FrameTokenChanged,
    HitTest(Vec<AggregatedHitTestRegion>),
    #[expect(
        dead_code,
        reason = "a variant before the ones sent, for their indices"
    )]
    BadMessage,
    #[expect(
        dead_code,
        reason = "a variant before the ones sent, for their indices"
    )]
    CopyOutputResult,
    GpuFailed(String),
}

/// `value`, encoded as a message is.
fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    let mut wire = Vec::new();
    ipc::codec::encode(value, &mut ipc::codec::NoRegions, &mut wire).unwrap();
    wire
}

fn decode<T: DeserializeOwned>(wire: &[u8]) -> Result<T, ipc::core::frame::BadMessage> {
    ipc::codec::decode(wire, &mut ipc::codec::NoRegions)
}

/// A message to Viz crosses to a GPU process as it is but a sink's
/// client's end, which stays in the browser, and a shared image's pixels,
/// which go as bytes; read there, it is the message again, with the
/// GPU process's own client's end.
#[test]
fn what_the_browser_tells_a_gpu_process_is_its_message() {
    let sink = FrameSinkId {
        client_id: 2,
        sink_id: 5,
    };
    let other = FrameSinkId {
        client_id: 3,
        sink_id: 1,
    };
    let across = |msg: VizMsg| {
        let (wire, client) = ToGpu::from_viz_msg(msg).unwrap();
        let read: ToGpu = round_trip(&wire);
        let mut made_for = None;
        let msg = read.into_viz_msg(|sink, process| {
            made_for = Some((sink, process));
            FrameSinkClient::new(|_| {})
        });
        (
            msg,
            client.map(|(sink, _)| sink),
            made_for.map(|(sink, _)| sink),
        )
    };
    // The client's end is made in the GPU process for the sink's process,
    // whose own channel there it may be told by.
    let process = protocol::viz::ChildProcessId(6);
    let read: ToGpu = round_trip(
        &ToGpu::from_viz_msg(VizMsg::RegisterFrameSinkId(
            sink,
            process,
            FrameSinkClient::new(|_| {}),
        ))
        .unwrap()
        .0,
    );
    let mut made_for = None;
    let msg = read.into_viz_msg(|sink, process| {
        made_for = Some((sink, process));
        FrameSinkClient::new(|_| {})
    });
    assert!(matches!(msg, VizMsg::RegisterFrameSinkId(s, p, _) if s == sink && p == process));
    assert_eq!(made_for, Some((sink, process)));
    let (msg, kept, made) = across(VizMsg::RegisterFrameSinkId(
        sink,
        protocol::viz::ChildProcessId::BROWSER,
        FrameSinkClient::new(|_| {}),
    ));
    assert!(matches!(msg, VizMsg::RegisterFrameSinkId(s, _, _) if s == sink));
    assert_eq!((kept, made), (Some(sink), Some(sink)));
    // A video's picture's layout and colors cross with it.
    let plane = |offset| PlaneLayout { offset, stride: 1 };
    let format = SharedImageFormat::I420(I420Layout {
        y: plane(0),
        u: plane(2),
        v: plane(3),
        color_space: YuvColorSpace {
            matrix: YuvMatrix::Bt601,
            range: YuvRange::Full,
        },
    });
    let (msg, kept, made) = across(VizMsg::FrameSink(
        sink,
        CompositorFrameSinkMsg::CreateSharedImage {
            mailbox: Mailbox(9),
            size: gfx::Size::new(1, 2),
            format,
            pixels: protocol::RegionBuffer::from(bytes::Bytes::from_static(&[1; 8])),
        },
    ));
    assert!(matches!(
        msg,
        VizMsg::FrameSink(s, CompositorFrameSinkMsg::CreateSharedImage { mailbox: Mailbox(9), size, format: came, pixels })
            if s == sink
                && size == gfx::Size::new(1, 2)
                && came == format
                && pixels.as_bytes().is_some_and(|bytes| bytes[..] == [1; 8])
    ));
    assert_eq!((kept, made), (None, None));
    // A renderer process's doesn't cross: it goes by the renderer's own
    // channel to the GPU process, not the browser's, which the GPU process
    // trusts.
    for msg in [
        VizMsg::FrameSinkFrom(
            process,
            sink,
            CompositorFrameSinkMsg::CreateSharedImage {
                mailbox: Mailbox(9),
                size: gfx::Size::new(1, 2),
                format,
                pixels: protocol::RegionBuffer::from(bytes::Bytes::from_static(&[1; 8])),
            },
        ),
        VizMsg::FrameSinkFrom(
            process,
            sink,
            CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        ),
        VizMsg::RetiredAckFrom(process, 3),
        VizMsg::GpuRasterFrom(
            process,
            ToGpuRaster {
                recorder: RasterRecorder::Canvases,
                msg: GpuRasterMsg::LetGo,
            },
            HeldForRaster::default(),
        ),
        VizMsg::GpuRasterClient(process, None),
    ] {
        let before = format!("{msg:?}");
        assert!(ToGpu::from_viz_msg(msg).is_none(), "{before}");
    }
    let grants = [
        protocol::viz::SinkGrant::Own(sink),
        protocol::viz::SinkGrant::Retire {
            sink,
            epoch: Some(3),
        },
        protocol::viz::SinkGrant::Retire { sink, epoch: None },
        protocol::viz::SinkGrant::Embed {
            parent: sink,
            child: other,
            token: protocol::viz::EmbedToken([7; 16]),
            epoch: 2,
        },
        protocol::viz::SinkGrant::RevokeEmbed {
            parent: sink,
            child: other,
            epoch: 3,
        },
        protocol::viz::SinkGrant::RevokeAllEmbeds {
            parent: sink,
            epoch: 4,
        },
        protocol::viz::SinkGrant::HostGone,
        protocol::viz::SinkGrant::ChannelGone,
    ];
    for grant in grants {
        let (msg, kept, made) = across(VizMsg::Grant(process, grant));
        assert!(
            matches!(msg, VizMsg::Grant(p, g) if p == process && g == grant),
            "{grant:?}"
        );
        assert_eq!((kept, made), (None, None));
    }
    for (msg, expected) in [
        (
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(true)),
            "FrameSink",
        ),
        (
            VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::CreateDecodedImage {
                    mailbox: Mailbox(11),
                    picture: DecodedPictureId {
                        decoder: VideoDecoderId(12),
                        number: 13,
                    },
                    color_space: YuvColorSpace {
                        matrix: YuvMatrix::Bt709,
                        range: YuvRange::Limited,
                    },
                },
            ),
            "FrameSink",
        ),
        (
            VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::CreateWebGlImage {
                    mailbox: Mailbox(11),
                    picture: WebGlPictureId {
                        context: WebGlContextId(12),
                        number: 13,
                    },
                },
            ),
            "FrameSink",
        ),
        (
            VizMsg::Display(DisplayMsg::RequestCopyOfOutput(CopyOutputRequestId(3))),
            "Display",
        ),
        (VizMsg::InvalidateFrameSinkId(sink), "InvalidateFrameSinkId"),
        (
            VizMsg::RegisterFrameSinkHierarchy {
                parent: other,
                child: sink,
            },
            "RegisterFrameSinkHierarchy",
        ),
        (
            VizMsg::UnregisterFrameSinkHierarchy {
                parent: other,
                child: sink,
            },
            "UnregisterFrameSinkHierarchy",
        ),
    ] {
        let before = format!("{msg:?}");
        let (msg, kept, made) = across(msg);
        assert_eq!(format!("{msg:?}"), before);
        assert!(before.starts_with(expected));
        assert_eq!((kept, made), (None, None));
    }
    // A shared image larger than a video's picture doesn't cross.
    assert!(
        ToGpu::from_viz_msg(VizMsg::FrameSink(
            sink,
            CompositorFrameSinkMsg::CreateSharedImage {
                mailbox: Mailbox(10),
                size: gfx::Size::new(1, 1),
                format,
                pixels: protocol::RegionBuffer::from(bytes::Bytes::from(vec![
                    0;
                    MAX_VIDEO_IMAGE_BYTES
                        + 1
                ])),
            },
        ))
        .is_none()
    );
}

#[test]
fn what_viz_starts_with_round_trips() {
    let init = VizInit {
        root_frame_sink: FrameSinkId {
            client_id: 0,
            sink_id: 1,
        },
        shared_image_limits: SharedImageLimits {
            bytes_per_client: 1 << 30,
            video_bytes_per_client: 1 << 29,
            canvas_bytes_per_client: 1 << 28,
            images_per_client: 512,
            raster_image_bytes_per_client: 1 << 28,
            bytes: u64::MAX,
        },
    };
    assert_eq!(round_trip(&init), init);
}

#[test]
fn routed_and_to_sink_envelopes_fit_within_reserved_budget() {
    let mut routed_wire = Vec::new();
    ipc::codec::encode(
        &Some(LocalFrameToken([0xff; 16])),
        &mut ipc::codec::NoRegions,
        &mut routed_wire,
    )
    .unwrap();
    assert_eq!(routed_wire.len(), ROUTED_ENVELOPE_MAX_LEN);

    let mut sink_wire = Vec::new();
    ipc::codec::encode(
        &FrameSinkId {
            client_id: u32::MAX,
            sink_id: u32::MAX,
        },
        &mut ipc::codec::NoRegions,
        &mut sink_wire,
    )
    .unwrap();
    assert_eq!(sink_wire.len(), FrameSinkId::MAX_WIRE_LEN);
    const {
        assert!(FrameSinkId::MAX_WIRE_LEN <= ROUTED_ENVELOPE_MAX_LEN);
        assert!(
            MAX_MESSAGE_WIRE_LEN + ROUTED_ENVELOPE_MAX_LEN
                == ipc::core::frame::MAX_PAYLOAD_LEN as usize
        );
        assert!(LocalFrameToken::IS_FULLY_BOUNDED);
        assert!(FrameSinkId::IS_FULLY_BOUNDED);
        assert!(BeginFrameArgs::IS_FULLY_BOUNDED);
        assert!(ClipboardToken::IS_FULLY_BOUNDED);
        assert!(ClipboardPayload::IS_FULLY_BOUNDED);
        assert!(ClipboardPayload::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(ClipboardReadResult::IS_FULLY_BOUNDED);
        assert!(ClipboardReadResult::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(TextInputState::IS_FULLY_BOUNDED);
        assert!(WebSocketHostRequest::IS_FULLY_BOUNDED);
        assert!(WebSocketClientEvent::IS_FULLY_BOUNDED);
        assert!(WebSocketHostRequest::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(WebSocketClientEvent::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(IdbHostRequest::IS_FULLY_BOUNDED);
        assert!(IdbClientEvent::IS_FULLY_BOUNDED);
        assert!(IdbHostRequest::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(IdbClientEvent::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(OpenedStorageArea::IS_FULLY_BOUNDED);
        assert!(OpenedStorageArea::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(!Routed::<RendererMsg>::IS_FULLY_BOUNDED);
        assert!(!Routed::<RendererHostMsg>::IS_FULLY_BOUNDED);
    }
}

#[test]
fn clipboard_payload_splits_inline_and_large_and_caps_utf8() {
    let small = "a".repeat(MAX_CLIPBOARD_INLINE_BYTES);
    let inline = ClipboardPayload::from_utf8_capped(&small);
    assert!(matches!(inline, ClipboardPayload::Inline(_)));
    assert_eq!(inline.into_utf8().unwrap(), small);

    let big = "b".repeat(MAX_CLIPBOARD_INLINE_BYTES + 1);
    let large = ClipboardPayload::from_utf8_capped(&big);
    assert!(matches!(large, ClipboardPayload::Large(_)));
    assert_eq!(large.into_utf8().unwrap(), big);

    // Multi-byte UTF-8 boundary truncation never splits a scalar value.
    let over = format!("{}é", "c".repeat(MAX_CLIPBOARD_TOTAL_BYTES - 1));
    let capped = ClipboardPayload::from_utf8_capped(&over);
    assert_eq!(capped.len(), MAX_CLIPBOARD_TOTAL_BYTES - 1);
    assert_eq!(ClipboardPayload::try_from_utf8(&over), None);
    let longest = "c".repeat(MAX_CLIPBOARD_TOTAL_BYTES);
    let whole = ClipboardPayload::try_from_utf8(&longest).expect("it fits");
    assert_eq!(whole.len(), MAX_CLIPBOARD_TOTAL_BYTES);
    assert_eq!(
        capped.into_utf8().unwrap().len(),
        MAX_CLIPBOARD_TOTAL_BYTES - 1
    );

    // Bounded IME text caps at UTF-8 char boundaries without splitting.
    let over_ime = format!("{}中", "x".repeat(MAX_IME_TEXT_BYTES - 1));
    let capped_ime = bounded_ime_text(&over_ime);
    assert_eq!(capped_ime.len(), MAX_IME_TEXT_BYTES - 1);

    // TextInputState::sanitized drops non-finite/negative caret rects and enforces ime_enabled <= editable.
    let dirty = TextInputState {
        editable: false,
        ime_enabled: true,
        caret_rect: Some(gfx::RectF::new(1.0, 2.0, 1.0, 16.0)),
    }
    .sanitized();
    assert!(!dirty.ime_enabled);
    assert_eq!(dirty.caret_rect, None);

    let nan_rect = TextInputState {
        editable: true,
        ime_enabled: true,
        caret_rect: Some(gfx::RectF::new(f32::NAN, 0.0, 1.0, 16.0)),
    }
    .sanitized();
    assert!(nan_rect.editable && nan_rect.ime_enabled);
    assert_eq!(nan_rect.caret_rect, None);
}

#[test]
fn indexed_db_and_storage_wire_bounds_reject_oversized_and_corrupt_payloads() {
    // Track 1: BoundedIdbName / BoundedIdbScope / IdbWireError::Unknown caps.
    assert!(BoundedIdbName::try_new(vec![b'a' as u16; MAX_IDB_NAME_UTF16_UNITS]).is_ok());
    assert!(BoundedIdbName::try_new(vec![b'a' as u16; MAX_IDB_NAME_UTF16_UNITS + 1]).is_err());

    assert!(BoundedIdbScope::try_new(vec![1; MAX_IDB_SCOPE_STORES]).is_ok());
    assert!(BoundedIdbScope::try_new(vec![1; MAX_IDB_SCOPE_STORES + 1]).is_err());

    let over_msg = format!("{}中", "x".repeat(MAX_IDB_ERROR_MESSAGE_BYTES - 1));
    let IdbWireError::Unknown(capped_msg) = IdbWireError::unknown(&over_msg) else {
        panic!("expected Unknown");
    };
    assert_eq!(capped_msg.len(), MAX_IDB_ERROR_MESSAGE_BYTES - 1);

    // Key path bounds enforce both total UTF-16 units and sequence item count.
    assert!(
        IdbKeyPath::Single(IdbString(vec![b'a' as u16; MAX_IDB_NAME_UTF16_UNITS]))
            .is_within_bounds()
    );
    assert!(
        !IdbKeyPath::Single(IdbString(vec![b'a' as u16; MAX_IDB_NAME_UTF16_UNITS + 1]))
            .is_within_bounds()
    );
    let max_items: Vec<IdbString> = (0..MAX_IDB_KEY_PATH_ITEMS)
        .map(|_| IdbString::from_utf8("a"))
        .collect();
    assert!(IdbKeyPath::Sequence(max_items.clone()).is_within_bounds());
    let mut too_many_items = max_items;
    too_many_items.push(IdbString::from_utf8("a"));
    assert!(!IdbKeyPath::Sequence(too_many_items).is_within_bounds());

    // Untrusted wire deserialization rejects oversized BoundedIdbName and corrupt BoundedIdbOp.
    let oversized_name = vec![b'z' as u16; MAX_IDB_NAME_UTF16_UNITS + 1];
    let mut raw_name = Vec::new();
    ipc::codec::encode(&oversized_name, &mut ipc::codec::NoRegions, &mut raw_name).unwrap();
    assert!(ipc::codec::decode::<BoundedIdbName>(&raw_name, &mut ipc::codec::NoRegions).is_err());

    let corrupt_buf = protocol::BigBuffer::from(vec![0xFF_u8; 32]);
    let mut raw_wire = Vec::new();
    ipc::codec::encode(&corrupt_buf, &mut ipc::codec::NoRegions, &mut raw_wire).unwrap();
    let decoded_op: BoundedIdbOp =
        ipc::codec::decode(&raw_wire, &mut ipc::codec::NoRegions).unwrap();
    assert!(decoded_op.decode().is_err());

    // Oversized BoundedWire payloads fail cleanly with WireBudgetError::TooLong.
    let huge_op = IdbWireOp::Clear { store_id: 1 };
    let encoded_op = BoundedIdbOp::try_encode(&huge_op).unwrap();
    assert_eq!(encoded_op.decode().unwrap(), huge_op);

    let huge_items = vec![("k".to_owned(), "v".repeat(21 * 1024 * 1024))];
    assert!(matches!(
        BoundedStorageAreaItems::try_encode(&huge_items),
        Err(WireBudgetError::TooLong(_))
    ));

    // Verify all Track 2a aliases round-trip valid values cleanly.
    let items = vec![("a".to_owned(), "1".to_owned())];
    let wire_items = BoundedStorageAreaItems::try_encode(&items).unwrap();
    assert_eq!(wire_items.decode().unwrap(), items);

    let wire_dbs = BoundedIdbDatabases::try_encode(&Vec::new()).unwrap();
    assert!(wire_dbs.decode().unwrap().is_empty());

    let meta = protocol::indexed_db::IdbDatabaseMetadata {
        name: IdbString::from_utf8("db"),
        version: 1,
        next_store_id: 1,
        next_index_id: 1,
        object_stores: Vec::new(),
    };
    let wire_meta = BoundedIdbMetadata::try_encode(&meta).unwrap();
    assert_eq!(wire_meta.decode().unwrap(), meta);

    let wire_res =
        BoundedIdbOpResult::try_encode(&protocol::indexed_db::IdbWireOpResult::Count(7)).unwrap();
    assert_eq!(
        wire_res.decode().unwrap(),
        protocol::indexed_db::IdbWireOpResult::Count(7)
    );

    // Key range combined IPC budget helper.
    let range = IdbKeyRange::unbounded();
    assert!(range.is_within_ipc_limit());
}
