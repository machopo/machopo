//! Routing classification (`is_process_level`) and synchronous call refusal
//! (`refusal`) on `RendererHostMsg`, plus `CompositorFrameSinkSender::for_sink`.

use protocol::LocalFrameToken;
use protocol::control_channel::SendError;
use protocol::renderer::{
    CreateNewWindowReply, JavaScriptDialog, JavaScriptDialogReply, JavaScriptDialogType,
    RendererHostMsg, RendererMsg, StorageKind,
};
use protocol::viz::{CompositorFrameSinkMsg, CompositorFrameSinkSender, FrameSinkId, VizMsg};

#[test]
fn process_level_and_refusal_messages() {
    assert!(RendererHostMsg::RendererReady.is_process_level());
    assert!(RendererHostMsg::RendererGone.is_process_level());
    assert!(
        RendererHostMsg::RevokeBlobUrl {
            worker: None,
            loader: 1,
            url: protocol::BoundedUrl::try_new("blob:https://a.example/1").expect("short url"),
        }
        .is_process_level()
    );
    assert!(
        !RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("t").expect("short title"))
            .is_process_level()
    );
    assert!(
        !RendererHostMsg::OpenStorageArea {
            frame: LocalFrameToken([1; 16]),
            kind: StorageKind::Local,
            request_id: 9,
        }
        .is_process_level()
    );

    let open = RendererHostMsg::OpenStorageArea {
        frame: LocalFrameToken([1; 16]),
        kind: StorageKind::Local,
        request_id: 42,
    };
    assert!(matches!(
        open.refusal(),
        Some(RendererMsg::StorageAreaOpened {
            request_id: 42,
            area: None
        })
    ));
    let create = RendererHostMsg::CreateNewWindow {
        request_id: 77,
        opener: LocalFrameToken([2; 16]),
        url: protocol::BoundedUrl::try_new("https://a.example/child").expect("short url"),
        name: protocol::bounded_frame_name("panel"),
        user_gesture: true,
        noopener: false,
        noreferrer: false,
        referrer_policy: protocol::network::ReferrerPolicy::Default,
        post_data: None,
        form_submission: false,
    };
    assert!(!create.is_process_level());
    assert!(matches!(
        create.refusal(),
        Some(RendererMsg::NewWindowCreated {
            request_id: 77,
            reply: CreateNewWindowReply::Blocked,
        })
    ));
    let dialog = RendererHostMsg::RunModalDialog {
        request_id: 78,
        frame: LocalFrameToken([2; 16]),
        dialog: JavaScriptDialog {
            message: protocol::bounded_dialog_text("Leave?"),
            kind: JavaScriptDialogType::Confirm,
        },
    };
    assert!(!dialog.is_process_level());
    assert!(matches!(
        dialog.refusal(),
        Some(RendererMsg::ModalDialogClosed {
            request_id: 78,
            reply: JavaScriptDialogReply::Canceled,
        })
    ));
    let rename = RendererHostMsg::DidChangeName {
        frame: LocalFrameToken([2; 16]),
        name: protocol::bounded_frame_name("panel"),
    };
    assert!(!rename.is_process_level());
    assert!(rename.refusal().is_none());
    assert!(!RendererHostMsg::RequestClose.is_process_level());
    assert!(RendererHostMsg::RequestClose.refusal().is_none());
    assert!(RendererHostMsg::RendererReady.refusal().is_none());
    assert!(
        RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("t").expect("short title"))
            .refusal()
            .is_none()
    );
}

#[test]
fn frame_sink_sender_requires_sink_binding() {
    let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
    let factory = CompositorFrameSinkSender::local_factory(viz_tx);
    assert_eq!(
        factory.send(CompositorFrameSinkMsg::DidNotProduceFrame),
        Err(SendError::Gone),
        "an unbound sink has no way to Viz"
    );

    let sink = FrameSinkId {
        client_id: 3,
        sink_id: 7,
    };
    let bound = factory.for_sink(sink);
    bound
        .send(CompositorFrameSinkMsg::SetNeedsBeginFrame(true))
        .expect("bound sink sends");
    assert!(matches!(
        viz_rx.try_recv(),
        Ok(VizMsg::FrameSink(id, CompositorFrameSinkMsg::SetNeedsBeginFrame(true))) if id == sink
    ));
}
