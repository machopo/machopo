//! Bodies the browser takes whole for a renderer: each piece charged to the
//! renderer's budget until the body is handed on, and a body past the
//! budget, or past what one message carries, failing as it gets there.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base::budget::Budget;
use bytes::Bytes;
use crossbeam_channel::unbounded;
use ipc::data_pipe::{self, Consumer};
use net::test_server::{Route, TestServer};
use net::{
    BlobContent, BlobPartition, BlobSource, MAX_WHOLE_BODY_BYTES, NetworkContext,
    NetworkContextParams,
};
use protocol::blob::BlobError;
use protocol::network::{LoadResult, NetErrorCode, RequestDestination, ResourceRequest};

fn server(path: &str, route: Route) -> TestServer {
    TestServer::start(HashMap::from([(path.to_owned(), route)])).expect("test server starts")
}

/// What `network` answers a load of `url` whose body is charged to
/// `budget`, and what the budget had while the answer was handed on.
fn fetch(network: &NetworkContext, url: &str, budget: &Arc<Budget>) -> (LoadResult, u64) {
    let (tx, rx) = unbounded();
    let charged = Arc::clone(budget);
    network.fetch_with_body(
        ResourceRequest::new(url, RequestDestination::Script),
        None,
        Some(Arc::clone(budget)),
        move |result| {
            let _ = tx.send((result, charged.used()));
        },
    );
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the network service answers")
}

/// Waits for `budget` to have nothing charged: given back just after the
/// answer is handed on, on the network service's thread.
fn given_back(budget: &Budget) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while budget.used() != 0 {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

fn insufficient(result: &LoadResult) -> bool {
    result
        .as_ref()
        .is_err_and(|err| err.code == NetErrorCode::InsufficientResources)
}

#[test]
fn a_body_is_charged_until_it_is_handed_on() {
    let server = server("/script", Route::ok("text/javascript", vec![b'x'; 100]));
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let budget = Arc::new(Budget::new(1000));
    let (result, used) = fetch(&network, &server.url("/script"), &budget);
    assert_eq!(result.unwrap().body.len(), 100);
    assert_eq!(used, 100, "charged while it is handed on");
    assert!(given_back(&budget));
    assert_eq!(budget.peak(), 100);
}

#[test]
fn a_body_past_its_budget_fails() {
    let server = server("/script", Route::ok("text/javascript", vec![b'x'; 100]));
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let budget = Arc::new(Budget::new(10));
    let (result, _) = fetch(&network, &server.url("/script"), &budget);
    assert!(insufficient(&result), "{result:?}");
    assert!(given_back(&budget));
}

/// A small body that decodes to one more byte than a message carries: the
/// load fails as it gets there.
#[test]
fn a_body_past_a_message_fails() {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let zeros = vec![0_u8; 1 << 20];
    let mut left = MAX_WHOLE_BODY_BYTES + 1;
    while left > 0 {
        let n = left.min(zeros.len());
        encoder.write_all(&zeros[..n]).unwrap();
        left -= n;
    }
    let gzipped = encoder.finish().unwrap();
    let server = server(
        "/script",
        Route::ok("text/javascript", gzipped).with_header("Content-Encoding", "gzip"),
    );
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let budget = Arc::new(Budget::new(u64::MAX));
    let (result, _) = fetch(&network, &server.url("/script"), &budget);
    assert!(insufficient(&result), "{result:?}");
    assert!(given_back(&budget));
}

/// A blob of `len`, whose reads give `data`.
struct TestSource {
    len: u64,
    data: Bytes,
}

impl BlobSource for TestSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn open_range(&self, _offset: u64, _len: u64) -> Result<Consumer, BlobError> {
        let (mut producer, consumer) = data_pipe::create(self.data.len().max(1));
        if !self.data.is_empty() {
            producer.try_write(self.data.clone()).unwrap();
        }
        Ok(consumer)
    }
}

/// What `network` answers a load of a `blob:` URL of `source`, charged to
/// `budget`, and what the budget had while it was handed on.
fn load_blob(
    network: &NetworkContext,
    source: TestSource,
    budget: &Arc<Budget>,
) -> (LoadResult, u64) {
    let url = "blob:http://whole.test/1";
    let partition = BlobPartition::StorageKey(site::StorageKey::first_party(
        &url::Url::parse("http://whole.test/").unwrap().origin(),
    ));
    let len = source.len;
    network
        .register_blob_url_content(
            1,
            None,
            partition.clone(),
            url,
            "text/plain".into(),
            BlobContent::Source {
                source: Arc::new(source),
                offset: 0,
                len,
            },
            net::policy_container::PolicyContainer::default(),
        )
        .unwrap();
    let (tx, rx) = unbounded();
    let charged = Arc::clone(budget);
    network.load_blob_url_async(
        &ResourceRequest::new(url, RequestDestination::Empty),
        Some(&partition),
        Some(budget),
        move |result| {
            let _ = tx.send((result, charged.used()));
        },
    );
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the blob is loaded")
}

#[test]
fn a_blob_urls_body_is_charged_until_it_is_handed_on() {
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let budget = Arc::new(Budget::new(100));
    let source = TestSource {
        len: 6,
        data: Bytes::from_static(b"abcdef"),
    };
    let (result, used) = load_blob(&network, source, &budget);
    assert_eq!(&result.unwrap().body.as_bytes()[..], b"abcdef");
    assert_eq!(used, 6, "charged while it is handed on");
    assert!(given_back(&budget));
}

#[test]
fn a_blob_urls_body_past_its_budget_or_a_message_fails_at_once() {
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let budget = Arc::new(Budget::new(5));
    let source = TestSource {
        len: 6,
        data: Bytes::new(),
    };
    let (result, _) = load_blob(&network, source, &budget);
    assert!(insufficient(&result), "{result:?}");
    assert_eq!(budget.peak(), 0);

    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let budget = Arc::new(Budget::new(u64::MAX));
    let source = TestSource {
        len: u64::try_from(MAX_WHOLE_BODY_BYTES).unwrap() + 1,
        data: Bytes::new(),
    };
    let (result, _) = load_blob(&network, source, &budget);
    assert!(insufficient(&result), "{result:?}");
    assert_eq!(budget.peak(), 0);
}
