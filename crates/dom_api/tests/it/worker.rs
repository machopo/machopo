//! Dedicated workers through the table: `new Worker()` starts one through
//! the engine's host (its URL against the realm's base URL, its name, the
//! realm's origin), `postMessage()` and `terminate()` go to the host at
//! once; a worker's global's members (its timers, `name`, `postMessage()`,
//! `close()`, `self`, `crypto`) are its own and its execution context's.

use std::rc::Rc;

use dom::{ObjectRef, ObjectRoot};
use dom_api::{ApiError, ExceptionName, MemberKind, WorkerStart};
use elise::Persistent;

use crate::{Arg, Ret, TestDom, This, WorkerCall, call_on};

/// A window at `https://example.test/dir/page.html`, the realm's; with a
/// workers' host if `hosted`.
fn page(hosted: bool) -> TestDom {
    let dom = TestDom::new();
    let window = dom.read(|cx| {
        let document = cx.create_document(true);
        cx.set_document_url(document, "https://example.test/dir/page.html");
        Persistent::new(cx.gc, cx.create_window(document))
    });
    *dom.1.current_window.borrow_mut() = Some(window);
    dom.1.workers.borrow_mut().hosted = hosted;
    dom
}

fn construct(dom: &mut TestDom, args: &[Arg]) -> Result<Rc<ObjectRoot>, ApiError> {
    call_on(
        dom,
        This::None,
        "Worker",
        "constructor",
        MemberKind::Constructor,
        args,
    )
    .0
    .map(|ret| match ret {
        Ret::Object(object) => Rc::new(object),
        other => panic!("a constructor gave {other:?}"),
    })
}

fn call(
    dom: &mut TestDom,
    this: &Rc<ObjectRoot>,
    interface: &str,
    name: &str,
    args: &[Arg],
) -> Result<Ret, ApiError> {
    call_on(
        dom,
        This::Object(this.clone()),
        interface,
        name,
        MemberKind::Method,
        args,
    )
    .0
}

fn calls(dom: &TestDom) -> Vec<WorkerCall> {
    std::mem::take(&mut dom.1.workers.borrow_mut().calls)
}

fn dom_error(error: Result<Rc<ObjectRoot>, ApiError>) -> ExceptionName {
    match error {
        Err(ApiError::Dom(exception)) => exception.name,
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("no error"),
    }
}

/// `new Worker(url, { name })`: a `Worker` of the realm, its worker started
/// with the URL parsed against the realm's base URL, the name, the realm's
/// origin and its document; the host's number is the worker's.
#[test]
fn a_worker_starts_its_worker() {
    let mut dom = page(true);
    let worker = construct(
        &mut dom,
        &[Arg::Str("w.js"), Arg::StrDict(vec![("name", "fib")])],
    )
    .expect("a worker");
    let origin = url::Url::parse("https://example.test/").unwrap().origin();
    let (document, cluster) = dom.read(|cx| {
        let window = dom.1.current_window.borrow();
        let window = window.as_ref().unwrap().get(cx.gc);
        (
            cx.node_id(cx.window_document(window)),
            cx.context_agent_cluster(cx.window_context(window)),
        )
    });
    assert_eq!(
        calls(&dom),
        [WorkerCall::Start(WorkerStart {
            url: url::Url::parse("https://example.test/dir/w.js").unwrap(),
            name: "fib".to_owned(),
            owner_origin: Some(origin),
            owner_document: Some(document),
            owner_loader: None,
            module: None,
            owner_cross_origin_isolated: false,
            owner_is_secure_context: false,
            owner_prohibits_mixed_security_contexts: false,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_agent_cluster: Box::new(cluster),
            owner_referrer: Some("https://example.test/dir/page.html".to_owned()),
            owner_referrer_policy: dom::ReferrerPolicy::StrictOriginWhenCrossOrigin,
            owner_content_security_policies: std::sync::Arc::default(),
        })]
    );
    dom.read(|cx| {
        let ObjectRef::EventTarget(target) = worker.get(cx.gc) else {
            panic!("a target");
        };
        assert!(cx.is_worker(target));
        assert_eq!(cx.worker_id(target), 1);
        assert_eq!(
            dom_api::interface_of(&dom_api::ApiCx::new(cx), worker.get(cx.gc)),
            const { dom_api::declare::interface_index("Worker") }
        );
    });
    // No name: an empty one.
    construct(&mut dom, &[Arg::Str("https://example.test/other.js")]).unwrap();
    assert!(matches!(&calls(&dom)[..], [WorkerCall::Start(start)] if start.name.is_empty()));
}

/// A worker a document starts is given the document's Content Security
/// Policies as its owner's (the same list, not a copy): its own, should
/// its script be of a local scheme.
#[test]
fn a_worker_is_given_its_owners_content_security_policies() {
    use site::csp::{Delivery, Disposition, Policy, SelfSource};

    let mut dom = page(true);
    let policies: std::sync::Arc<[Policy]> = [Policy::parse(
        "img-src 'self'",
        Disposition::Enforce,
        Delivery::Header,
        &SelfSource::new("https", "example.test", Some(443)),
    )]
    .into();
    dom.read(|cx| {
        let window = dom.1.current_window.borrow();
        let window = window.as_ref().unwrap().get(cx.gc);
        cx.set_document_content_security_policies(cx.window_document(window), policies.clone());
    });
    construct(&mut dom, &[Arg::Str("w.js")]).expect("a worker");
    let calls = calls(&dom);
    let [WorkerCall::Start(start)] = calls.as_slice() else {
        panic!("one worker started");
    };
    assert_eq!(start.owner_content_security_policies.len(), 1);
    assert!(std::sync::Arc::ptr_eq(
        &start.owner_content_security_policies,
        &policies
    ));
}

/// A URL that doesn't parse is a `SyntaxError`, a `type` or `credentials`
/// of none of their values WebIDL's `TypeError`, a realm whose engine has
/// no workers' host a `NotSupportedError`: none starts a worker. A module
/// worker starts with its graph's credentials mode.
#[test]
fn a_worker_that_can_t_start_throws() {
    let mut dom = page(true);
    assert_eq!(
        dom_error(construct(&mut dom, &[Arg::Str("https://[")])),
        ExceptionName::Syntax
    );
    assert!(matches!(
        construct(
            &mut dom,
            &[
                Arg::Str("w.js"),
                Arg::StrDict(vec![("type", "module"), ("credentials", "all")])
            ]
        ),
        Err(ApiError::Type(_))
    ));
    assert!(matches!(
        construct(
            &mut dom,
            &[Arg::Str("w.js"), Arg::StrDict(vec![("type", "wasm")])]
        ),
        Err(ApiError::Type(_))
    ));
    // `classic`, given: it starts.
    construct(
        &mut dom,
        &[Arg::Str("w.js"), Arg::StrDict(vec![("type", "classic")])],
    )
    .unwrap();
    assert!(matches!(&calls(&dom)[..], [WorkerCall::Start(start)] if start.module.is_none()));
    for (credentials, mode) in [
        (None, dom::ScriptCors::Anonymous),
        (Some("omit"), dom::ScriptCors::Omit),
        (Some("include"), dom::ScriptCors::UseCredentials),
    ] {
        let mut options = vec![("type", "module")];
        options.extend(credentials.map(|value| ("credentials", value)));
        construct(&mut dom, &[Arg::Str("w.js"), Arg::StrDict(options)]).unwrap();
        assert!(
            matches!(&calls(&dom)[..], [WorkerCall::Start(start)] if start.module == Some(mode)),
            "{credentials:?}"
        );
    }
    let mut unhosted = page(false);
    assert_eq!(
        dom_error(construct(&mut unhosted, &[Arg::Str("w.js")])),
        ExceptionName::NotSupported
    );
    assert!(calls(&unhosted).is_empty());
}

/// `postMessage()` gives the host the message for its worker; a port in
/// the transfer list is a `DataCloneError`; `terminate()` terminates it
/// once, and nothing is posted after.
#[test]
fn a_worker_posts_and_terminates_through_its_host() {
    let mut dom = page(true);
    let worker = construct(&mut dom, &[Arg::Str("w.js")]).unwrap();
    calls(&dom);
    call(
        &mut dom,
        &worker,
        "Worker",
        "postMessage",
        &[Arg::Str("hi")],
    )
    .unwrap();
    assert_eq!(calls(&dom), [WorkerCall::Post(1, b"hi".to_vec(), 0)]);

    let port = dom.read(|cx| {
        let channel = cx.create_message_channel(None);
        Rc::new(cx.root_object(ObjectRef::EventTarget(cx.message_channel_ports(channel).0)))
    });
    // A port goes with the message: its end.
    call(
        &mut dom,
        &worker,
        "Worker",
        "postMessage",
        &[Arg::Str("port"), Arg::Object(port)],
    )
    .unwrap();
    assert_eq!(calls(&dom), [WorkerCall::Post(1, b"port".to_vec(), 1)]);

    call(&mut dom, &worker, "Worker", "terminate", &[]).unwrap();
    call(&mut dom, &worker, "Worker", "terminate", &[]).unwrap();
    call(
        &mut dom,
        &worker,
        "Worker",
        "postMessage",
        &[Arg::Str("late")],
    )
    .unwrap();
    assert_eq!(calls(&dom), [WorkerCall::Terminate(1)]);
}

/// A worker's global, the realm's, named `fib`.
fn worker_global(hosted: bool) -> (TestDom, Rc<ObjectRoot>) {
    let dom = TestDom::new();
    let (global, root) = dom.read(|cx| {
        let global = cx.create_worker_global(
            url::Url::parse("https://example.test/w.js").unwrap(),
            url::Url::parse("https://example.test/").unwrap().origin(),
            dom::DomString::new("fib"),
        );
        (
            Persistent::new(cx.gc, global),
            Rc::new(cx.root_object(ObjectRef::WorkerGlobal(global))),
        )
    });
    *dom.1.current_worker.borrow_mut() = Some(global);
    dom.1.workers.borrow_mut().hosted = hosted;
    (dom, root)
}

fn get(dom: &mut TestDom, this: &Rc<ObjectRoot>, interface: &str, name: &str) -> Ret {
    call_on(
        dom,
        This::Object(this.clone()),
        interface,
        name,
        MemberKind::Getter,
        &[],
    )
    .0
    .unwrap()
}

/// Its timers are its execution context's: set there, cleared there.
#[test]
fn a_worker_s_global_has_its_own_timers() {
    let (mut dom, global) = worker_global(true);
    let id = match call(
        &mut dom,
        &global,
        "WorkerGlobalScope",
        "setTimeout",
        &[Arg::Callback(1), Arg::Number(10.0)],
    )
    .unwrap()
    {
        Ret::F64(id) => id,
        other => panic!("{other:?}"),
    };
    let due = |dom: &mut TestDom| {
        dom.read(|cx| match global.get(cx.gc) {
            ObjectRef::WorkerGlobal(global) => cx.next_due(cx.worker_global_context(global)),
            _ => unreachable!(),
        })
    };
    assert!(due(&mut dom).is_some());
    call(
        &mut dom,
        &global,
        "WorkerGlobalScope",
        "clearTimeout",
        &[Arg::Number(id)],
    )
    .unwrap();
    assert!(due(&mut dom).is_none());
    call(
        &mut dom,
        &global,
        "WorkerGlobalScope",
        "setInterval",
        &[Arg::Callback(1), Arg::Number(10.0)],
    )
    .unwrap();
    assert!(due(&mut dom).is_some());
    call(
        &mut dom,
        &global,
        "WorkerGlobalScope",
        "clearInterval",
        &[Arg::Number(2.0)],
    )
    .unwrap();
    assert!(due(&mut dom).is_none());
}

/// `name` is the one it was made with, `self` itself, `crypto` its
/// context's (the same each time); `postMessage()` and `close()` go to the
/// host for its `Worker`, a port in the transfer list a `DataCloneError`.
#[test]
fn a_worker_s_global_s_own_members() {
    let (mut dom, global) = worker_global(true);
    assert!(
        matches!(get(&mut dom, &global, "DedicatedWorkerGlobalScope", "name"), Ret::Str(name) if name == "fib")
    );
    let Ret::Object(this) = get(&mut dom, &global, "WorkerGlobalScope", "self") else {
        panic!("an object");
    };
    dom.read(|cx| {
        assert!(elise::Gc::ptr_eq(
            this.get(cx.gc).erase(),
            global.get(cx.gc).erase()
        ))
    });
    let crypto = |dom: &mut TestDom| match get(dom, &global, "WorkerGlobalScope", "crypto") {
        Ret::Object(crypto) => crypto,
        other => panic!("{other:?}"),
    };
    let (one, two) = (crypto(&mut dom), crypto(&mut dom));
    dom.read(|cx| {
        assert!(elise::Gc::ptr_eq(
            one.get(cx.gc).erase(),
            two.get(cx.gc).erase()
        ))
    });
    dom.read(|cx| {
        assert_eq!(
            dom_api::interface_of(&dom_api::ApiCx::new(cx), global.get(cx.gc)),
            const { dom_api::declare::interface_index("DedicatedWorkerGlobalScope") }
        );
    });

    call(
        &mut dom,
        &global,
        "DedicatedWorkerGlobalScope",
        "postMessage",
        &[Arg::Str("done")],
    )
    .unwrap();
    let port = dom.read(|cx| {
        let channel = cx.create_message_channel(None);
        Rc::new(cx.root_object(ObjectRef::EventTarget(cx.message_channel_ports(channel).0)))
    });
    call(
        &mut dom,
        &global,
        "DedicatedWorkerGlobalScope",
        "postMessage",
        &[Arg::Str("port"), Arg::Object(port)],
    )
    .unwrap();
    call(
        &mut dom,
        &global,
        "DedicatedWorkerGlobalScope",
        "close",
        &[],
    )
    .unwrap();
    assert_eq!(
        calls(&dom),
        [
            WorkerCall::PostToOwner(b"done".to_vec(), 0),
            WorkerCall::PostToOwner(b"port".to_vec(), 1),
            WorkerCall::Close
        ]
    );
}

#[test]
fn hidden_stream_port_dispatch_slicing_and_unload() {
    let mut dom = page(true);
    let win_root = dom.1.current_window.borrow().as_ref().unwrap().clone();
    let (document, global) = dom.mutate(|cx| {
        let window = win_root.get(cx.gc);
        let doc = cx.root(cx.window_document(window));
        let target = dom::TargetRef::Window(window);
        let _ = cx.add_listener(
            target,
            dom::names::event::MESSAGE,
            dom::ListenerFlags::default(),
        );
        (
            doc,
            dom::GlobalRoot::Window(elise::Persistent::new(cx.gc, window)),
        )
    });

    let (user_peer, user_end) = dom::PortEnd::pair();
    let (claimed_peer, claimed_end) = dom::PortEnd::pair();
    let (unclaimed_peer, unclaimed_end) = dom::PortEnd::pair();
    let claimed_sender = dom.mutate(|cx| {
        let dom::GlobalRoot::Window(window) = &global else {
            unreachable!();
        };
        let context = cx.window_context(window.get(cx.gc));
        let sender = cx.receive_message_ports(context, vec![claimed_peer])[0];
        cx.post_window_message(
            window.get(cx.gc),
            dom::SerializedMessage {
                bytes: b"claim-hidden-1".to_vec(),
                transferred: None,
                ports: vec![user_end, claimed_end, unclaimed_end],
                internal_port_count: 2,
                agent_cluster: None,
            },
            dom::DomString::new("https://example.test"),
            None,
        );
        elise::Persistent::new(cx.gc, sender)
    });
    crate::run_due(&dom, &global, 1000.0);
    assert!(!user_peer.is_peer_closed(), "user port stays entangled");
    assert!(
        unclaimed_peer.is_peer_closed(),
        "unclaimed hidden stream port is eagerly closed"
    );

    // Valid control frame bypasses MessageEvent; a forged frame carrying a port
    // closes that port and arrives as `None` (`messageerror`).
    let (forged_peer, forged_end) = dom::PortEnd::pair();
    dom.mutate(|cx| {
        let sender = claimed_sender.get(cx.gc);
        cx.post_stream_port_message(
            sender,
            dom::SerializedMessage {
                bytes: vec![7, 8],
                transferred: None,
                ports: Vec::new(),
                internal_port_count: 0,
                agent_cluster: None,
            },
        );
        cx.post_stream_port_message(
            sender,
            dom::SerializedMessage {
                bytes: vec![9],
                transferred: None,
                ports: vec![forged_end],
                internal_port_count: 0,
                agent_cluster: None,
            },
        );
    });
    crate::run_due(&dom, &global, 1000.0);
    assert!(
        forged_peer.is_peer_closed(),
        "forged port on control frame is closed"
    );

    // A stream port whose peer sends one frame and closes triggers `drop_stream_port`.
    dom.mutate(|cx| {
        let context = cx.global_context(global.get(cx.gc));
        let (_local, peer_end) = cx.create_stream_port_pair(Some(context), 404).unwrap();
        let peer_port = cx.receive_message_ports(context, vec![peer_end])[0];
        cx.post_stream_port_message(
            peer_port,
            dom::SerializedMessage {
                bytes: vec![5],
                transferred: None,
                ports: Vec::new(),
                internal_port_count: 0,
                agent_cluster: None,
            },
        );
        cx.close_stream_port(peer_port);
    });
    crate::run_due(&dom, &global, 1000.0);

    // Unloading the document drains remaining active hidden stream port `303`.
    crate::with_host(&dom, |host| {
        dom_api::unload_document(host, &document);
    });
    let claimed_peer_after = dom.mutate(|cx| cx.ship_message_port(claimed_sender.get(cx.gc)));
    assert!(
        claimed_peer_after.is_peer_closed(),
        "unload closes active hidden stream port"
    );
    assert_eq!(
        *dom.1.stream_log.borrow(),
        vec![
            "deserialize:ports=3:internal=2",
            "event:message:ports=1",
            "deliver:303:Some([7, 8])",
            "deliver:303:None",
            "deliver:404:Some([5])",
            "drop:404",
            "drop:303",
        ]
    );
}
