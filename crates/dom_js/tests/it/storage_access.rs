//! Storage Access API JS WebIDL & `FrameClient` tests:
//! - `Document.prototype.hasStorageAccess` / `requestStorageAccess` descriptors
//! - non-fully-active documents (`createDocument`, detached iframe) -> `InvalidStateError`
//! - insecure context & opaque origin behavior
//! - sandboxed child iframe with / without `allow-storage-access-by-user-activation`
//! - `FrameClient` round-trip, conditional transient user activation consumption,
//!   and pending promise cleanup on frame detach.

use std::cell::RefCell;
use std::rc::Rc;

use dom_api::{FrameClient, LocalFrameToken, ScriptEngine};

use crate::history::Page;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ClientCall {
    Has {
        request_id: u64,
        frame: LocalFrameToken,
    },
    Request {
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
    },
}

#[derive(Default)]
struct RecordingClient {
    calls: Rc<RefCell<Vec<ClientCall>>>,
}

impl FrameClient for RecordingClient {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, _: dom_api::FrameToken) {}
    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }
    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }

    fn has_storage_access(&mut self, request_id: u64, frame: LocalFrameToken) -> bool {
        self.calls
            .borrow_mut()
            .push(ClientCall::Has { request_id, frame });
        true
    }

    fn request_storage_access(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
    ) -> bool {
        self.calls.borrow_mut().push(ClientCall::Request {
            request_id,
            frame,
            has_user_activation,
        });
        true
    }
}

fn activate_top(page: &mut Page) {
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        let win = cx.window_of(doc).expect("top window");
        cx.notify_activation(win);
    });
}

fn top_has_transient_activation(page: &mut Page) -> bool {
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().read(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        let win = cx.window_of(doc).expect("top window");
        cx.has_transient_activation(win)
    })
}

#[test]
fn idl_descriptors_and_non_fully_active_rejections() {
    let mut page = Page::new("https://a.test/");
    let res = page.eval(
        r#"
        const dHas = Object.getOwnPropertyDescriptor(Document.prototype, 'hasStorageAccess');
        const dReq = Object.getOwnPropertyDescriptor(Document.prototype, 'requestStorageAccess');
        globalThis.out = [];
        const created = document.implementation.createDocument('', null);
        created.hasStorageAccess().then(
            () => out.push('has:resolved'),
            (e) => out.push('has:' + e.name),
        );
        created.requestStorageAccess().then(
            () => out.push('req:resolved'),
            (e) => out.push('req:' + e.name),
        );
        const iframe = document.createElement('iframe');
        document.body.appendChild(iframe);
        const detachedDoc = iframe.contentDocument;
        iframe.remove();
        detachedDoc.hasStorageAccess().then(
            () => out.push('det-has:resolved'),
            (e) => out.push('det-has:' + e.name),
        );
        detachedDoc.requestStorageAccess().then(
            () => out.push('det-req:resolved'),
            (e) => out.push('det-req:' + e.name),
        );
        [
            typeof dHas.value,
            dHas.value.length,
            dHas.enumerable,
            dHas.configurable,
            typeof dReq.value,
            dReq.value.length,
            'hasStorageAccess' in Element.prototype,
            'requestStorageAccess' in Element.prototype,
        ].join('|');
        "#,
    );
    assert_eq!(res, "function|0|true|true|function|0|false|false");
    assert_eq!(
        page.eval("out.join(',')"),
        "has:InvalidStateError,req:InvalidStateError,det-has:InvalidStateError,det-req:InvalidStateError"
    );
}

#[test]
fn insecure_and_opaque_contexts_short_circuit_without_ipc() {
    // Non-trustworthy `http://a.test/` -> hasStorageAccess resolves false,
    // requestStorageAccess rejects NotAllowedError even with user activation;
    // neither sends IPC to the browser FrameClient.
    let mut page = Page::new("http://a.test/");
    let calls = Rc::new(RefCell::new(Vec::new()));
    page.engine.set_frame_client(Box::new(RecordingClient {
        calls: Rc::clone(&calls),
    }));
    activate_top(&mut page);
    page.eval(
        r#"
        globalThis.res = [];
        document.hasStorageAccess().then((v) => res.push('has:' + v));
        document.requestStorageAccess().then(
            () => res.push('req:ok'),
            (e) => res.push('req:' + e.name),
        );
        0;
        "#,
    );
    assert_eq!(page.eval("res.join(',')"), "has:false,req:NotAllowedError");
    assert!(calls.borrow().is_empty());
    // Insecure rejection does not consume transient activation.
    assert!(top_has_transient_activation(&mut page));

    // Opaque `data:` URL also short-circuits without IPC.
    let mut opaque = Page::new("data:text/html,hi");
    let opaque_calls = Rc::new(RefCell::new(Vec::new()));
    opaque.engine.set_frame_client(Box::new(RecordingClient {
        calls: Rc::clone(&opaque_calls),
    }));
    opaque.eval(
        r#"
        globalThis.res = [];
        document.hasStorageAccess().then((v) => res.push('has:' + v));
        document.requestStorageAccess().then(
            () => res.push('req:ok'),
            (e) => res.push('req:' + e.name),
        );
        0;
        "#,
    );
    assert_eq!(
        opaque.eval("res.join(',')"),
        "has:false,req:NotAllowedError"
    );
    assert!(opaque_calls.borrow().is_empty());
}

#[test]
fn frame_client_round_trip_and_conditional_activation_consumption() {
    let mut page = Page::new("https://idp.test/");
    let calls = Rc::new(RefCell::new(Vec::new()));
    page.engine.set_frame_client(Box::new(RecordingClient {
        calls: Rc::clone(&calls),
    }));
    activate_top(&mut page);

    page.eval(
        r#"
        globalThis.log = [];
        document.hasStorageAccess().then((v) => log.push('h1:' + v));
        document.requestStorageAccess().then(
            () => log.push('r1:ok'),
            (e) => log.push('r1:' + e.name),
        );
        0;
        "#,
    );
    let recorded: Vec<ClientCall> = calls.borrow().clone();
    assert_eq!(recorded.len(), 2);
    let ClientCall::Has {
        request_id: has_id,
        frame,
    } = recorded[0]
    else {
        panic!("expected Has call, got {:?}", recorded[0]);
    };
    let ClientCall::Request {
        request_id: req_id,
        frame: req_frame,
        has_user_activation,
    } = recorded[1]
    else {
        panic!("expected Request call, got {:?}", recorded[1]);
    };
    assert_eq!(frame, req_frame);
    assert!(has_user_activation);
    // Transient user activation is NOT consumed before browser answers!
    assert!(top_has_transient_activation(&mut page));

    let root = page.engine.top_frame();
    page.engine
        .handle_storage_access_result(root, has_id, frame, false, false);
    assert_eq!(page.eval("log.join(',')"), "h1:false");
    assert!(top_has_transient_activation(&mut page));

    // Browser answers request with consume_activation = false -> activation preserved.
    page.engine
        .handle_storage_access_result(root, req_id, frame, true, false);
    assert_eq!(page.eval("log.join(',')"), "h1:false,r1:ok");
    assert!(top_has_transient_activation(&mut page));

    // Second request: browser denies WITH consume_activation = true -> consumed!
    page.eval(
        r#"
        document.requestStorageAccess().then(
            () => log.push('r2:ok'),
            (e) => log.push('r2:' + e.name),
        );
        0;
        "#,
    );
    let ClientCall::Request {
        request_id: req2_id,
        ..
    } = calls.borrow().last().cloned().unwrap()
    else {
        panic!("expected second Request call");
    };
    page.engine
        .handle_storage_access_result(root, req2_id, frame, false, true);
    assert_eq!(
        page.eval("log.join(',')"),
        "h1:false,r1:ok,r2:NotAllowedError"
    );
    assert!(!top_has_transient_activation(&mut page));
}

#[test]
fn sandboxed_child_iframe_enforces_token_and_detach_rejects_pending() {
    let mut page = Page::new("https://top.test/");
    let calls = Rc::new(RefCell::new(Vec::new()));
    page.engine.set_frame_client(Box::new(RecordingClient {
        calls: Rc::clone(&calls),
    }));

    // Create two child iframes: one without the sandbox token, one with it.
    page.eval(
        r#"
        globalThis.res = [];
        const fNo = document.createElement('iframe');
        fNo.sandbox = 'allow-scripts allow-same-origin';
        document.body.appendChild(fNo);
        const fYes = document.createElement('iframe');
        fYes.sandbox = 'allow-scripts allow-same-origin allow-storage-access-by-user-activation';
        document.body.appendChild(fYes);
        globalThis.fNo = fNo;
        globalThis.fYes = fYes;
        0;
        "#,
    );
    let children = crate::child_frames(&mut page.engine);
    assert_eq!(children.len(), 2);
    // Commit sandboxed child documents with their respective flags.
    let no_flags = protocol::sandbox::parse("allow-scripts allow-same-origin").flags;
    let yes_flags = protocol::sandbox::parse(
        "allow-scripts allow-same-origin allow-storage-access-by-user-activation",
    )
    .flags;
    page.engine.create_sandboxed_window(
        children[0],
        "https://top.test/no",
        std::time::Instant::now(),
        no_flags,
        false,
        true,
        true,
        None,
    );
    page.engine.create_sandboxed_window(
        children[1],
        "https://top.test/yes",
        std::time::Instant::now(),
        yes_flags,
        false,
        true,
        true,
        None,
    );

    // Without token: rejected locally as NotAllowedError, NO IPC sent.
    page.eval(
        r#"
        fNo.contentDocument.requestStorageAccess().then(
            () => res.push('no:ok'),
            (e) => res.push('no:' + e.name),
        );
        0;
        "#,
    );
    assert_eq!(page.eval("res.join(',')"), "no:NotAllowedError");
    assert!(calls.borrow().is_empty());

    // With token: sends IPC, and detaching the iframe while pending rejects cleanly.
    page.eval(
        r#"
        fYes.contentDocument.requestStorageAccess().then(
            () => res.push('yes:ok'),
            (e) => res.push('yes:' + e.name),
        );
        0;
        "#,
    );
    assert_eq!(calls.borrow().len(), 1);
    page.eval("fYes.remove(); 0;");
    assert_eq!(
        page.eval("res.join(',')"),
        "no:NotAllowedError,yes:NotAllowedError"
    );
}
