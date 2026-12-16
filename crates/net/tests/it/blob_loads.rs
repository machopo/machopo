//! A `blob:` URL's load, as a load of any other scheme: its head, with a
//! data pipe its body comes through, then its end. A blob in memory's body
//! and one in the blob storage's come so, as long as the blob is; a blob
//! the storage gives more or less of fails. A URL loads for its partition
//! alone, until it is revoked.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use crossbeam_channel::{TryRecvError, unbounded};
use ipc::data_pipe::{self, Consumer};
use net::{
    BlobContent, BlobPartition, BlobSource, LoadHandle, NetworkContext, NetworkContextParams,
};
use protocol::blob::BlobError;
use protocol::network::{LoadResult, NetErrorCode, RequestDestination, ResourceRequest};

const URL: &str = "blob:http://blob.test/1";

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

fn partition() -> BlobPartition {
    BlobPartition::StorageKey(site::StorageKey::first_party(
        &url::Url::parse("http://blob.test/").unwrap().origin(),
    ))
}

/// What `network` answers a load of [`URL`], once it has `content`.
fn load(content: BlobContent) -> LoadResult {
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    network
        .register_blob_url_content(
            1,
            None,
            partition(),
            URL,
            "text/plain".into(),
            content,
            net::policy_container::PolicyContainer::default(),
        )
        .unwrap();
    let (tx, rx) = unbounded();
    let _handle = crate::whole::fetch_blob(
        &network,
        &ResourceRequest::try_new(URL, RequestDestination::Empty).unwrap(),
        &partition(),
        move |result| {
            let _ = tx.send(result);
        },
    );
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the blob is loaded")
}

fn from_storage(len: u64, data: &'static [u8]) -> BlobContent {
    BlobContent::Source {
        source: Arc::new(TestSource {
            len,
            data: Bytes::from_static(data),
        }),
        offset: 0,
        len,
    }
}

/// What a load `start` starts with a client that takes the whole body is
/// answered.
fn answered(start: impl FnOnce(Box<dyn FnOnce(LoadResult) + Send>) -> LoadHandle) -> LoadResult {
    let (tx, rx) = unbounded();
    let _handle = start(Box::new(move |result| {
        let _ = tx.send(result);
    }));
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the load is answered")
}

#[test]
fn a_blob_in_memorys_body_comes_through_its_pipe() {
    // Longer than the pipe holds: it is written as it is read.
    let blob = vec![7_u8; 3 * net::BODY_PIPE_CAPACITY + 5];
    let response = load(BlobContent::Bytes(blob.clone().into())).unwrap();
    assert_eq!(response.head.protocol, "blob");
    assert!(response.head.timing.is_some(), "its times, as a load's");
    assert_eq!(response.body.as_bytes(), &blob[..]);
}

/// A subresource's load of a `blob:` URL is for its partition alone, and
/// doesn't load it once revoked. A navigation's (of no partition) and one
/// the UI thread orders (a shared worker's script, for its partition) load
/// it until the UI thread forgets it.
#[test]
fn a_blob_url_loads_for_its_partition_until_it_is_revoked() {
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    network
        .register_blob_url(
            1,
            None,
            partition(),
            URL,
            "text/plain".into(),
            Bytes::from_static(b"ab"),
            net::policy_container::PolicyContainer::default(),
        )
        .unwrap();
    let other = BlobPartition::StorageKey(site::StorageKey::first_party(
        &url::Url::parse("http://other.test/").unwrap().origin(),
    ));
    let request = ResourceRequest::try_new(URL, RequestDestination::Empty).unwrap();
    let load = |requester: Option<&BlobPartition>| {
        answered(|done| network.load_blob_url(&request, requester, crate::whole::whole(done)))
    };
    let ordered = |requester: &BlobPartition| {
        answered(|done| {
            network.load_blob_url_ui_ordered(&request, requester, crate::whole::whole(done))
        })
    };
    let not_found =
        |result: LoadResult| result.is_err_and(|err| err.code == NetErrorCode::FileNotFound);
    assert!(load(Some(&partition())).is_ok());
    assert!(load(None).is_ok());
    assert!(not_found(load(Some(&other))));
    assert!(not_found(ordered(&other)));

    network.revoke_blob_url(&partition(), URL);
    assert!(not_found(load(Some(&partition()))));
    assert!(load(None).is_ok());
    assert!(ordered(&partition()).is_ok());
    network.forget_blob_url(&partition(), URL);
    assert!(not_found(load(None)));
    assert!(not_found(ordered(&partition())));
}

#[test]
fn a_blob_in_the_storages_body_comes_through_its_pipe() {
    let response = load(from_storage(6, b"abcdef")).unwrap();
    assert_eq!(&response.body.as_bytes()[..], b"abcdef");
}

#[test]
fn a_blob_the_storage_gives_more_or_less_of_fails() {
    for (len, data) in [(6, &b"abc"[..]), (2, &b"abc"[..])] {
        let result = load(from_storage(len, data));
        assert!(
            result
                .as_ref()
                .is_err_and(|err| err.code == NetErrorCode::Failed && err.detail.starts_with(URL)),
            "{len}: {result:?}"
        );
    }
}

#[test]
fn a_blob_url_not_there_fails_without_a_response() {
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let (tx, rx) = unbounded();
    let _handle = crate::whole::fetch_blob(
        &network,
        &ResourceRequest::try_new(URL, RequestDestination::Empty).unwrap(),
        &partition(),
        move |result| {
            let _ = tx.send(result);
        },
    );
    let result = rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(
        result
            .as_ref()
            .is_err_and(|err| err.code == NetErrorCode::FileNotFound),
        "{result:?}"
    );
}

/// Says once it is dropped: a pull no one wants is.
struct Dropped(crossbeam_channel::Sender<()>);

impl Drop for Dropped {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// Registers [`URL`] for a blob still coming, pulled as `pull` gives it:
/// the receiver says once the pull is dropped, done or not.
fn register_pulled(
    network: &NetworkContext,
    pull: tokio::sync::oneshot::Receiver<BlobContent>,
) -> crossbeam_channel::Receiver<()> {
    let (dropped_tx, dropped) = unbounded();
    // Made here: dropped with the pull, whether it was polled or not.
    let dropped_with = Dropped(dropped_tx);
    network
        .register_blob_url_pulled(
            1,
            None,
            partition(),
            URL,
            "text/plain".into(),
            async move {
                let _dropped = dropped_with;
                pull.await.unwrap_or(BlobContent::Broken)
            },
            net::policy_container::PolicyContainer::default(),
        )
        .unwrap();
    dropped
}

/// A load of a blob still coming waits for it, and one asked for before
/// a revoke still gets it: its pull goes on while that load waits, though
/// no URL stands for the blob any more. One asked for after doesn't.
#[test]
fn a_load_of_a_blob_still_coming_waits_for_it_through_a_revoke() {
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let (give, pull) = tokio::sync::oneshot::channel();
    let dropped = register_pulled(&network, pull);
    let request = ResourceRequest::try_new(URL, RequestDestination::Empty).unwrap();
    let (tx, waiting) = unbounded();
    let _handle = network.load_blob_url(
        &request,
        Some(&partition()),
        crate::whole::whole(move |result| {
            let _ = tx.send(result);
        }),
    );
    network.revoke_blob_url(&partition(), URL);
    network.forget_blob_url(&partition(), URL);
    let after = answered(|done| {
        network.load_blob_url(&request, Some(&partition()), crate::whole::whole(done))
    });
    assert_eq!(after.unwrap_err().code, NetErrorCode::FileNotFound);
    assert!(waiting.try_recv().is_err(), "it waits");
    assert_eq!(
        dropped.try_recv(),
        Err(TryRecvError::Empty),
        "the pull goes on"
    );
    give.send(BlobContent::Bytes(Bytes::from_static(b"ab")))
        .unwrap_or_else(|_| panic!("the pull is there"));
    let response = waiting.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(response.unwrap().body.as_bytes(), &b"ab"[..]);
}

/// The pull of a blob no one wants any more stops: once no URL stands for
/// it (it was forgotten, or its renderer went) and no load waits for it.
#[test]
fn the_pull_of_a_blob_no_one_wants_stops() {
    for renderer_went in [false, true] {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (_give, pull) = tokio::sync::oneshot::channel();
        let dropped = register_pulled(&network, pull);
        network.revoke_blob_url(&partition(), URL);
        assert_eq!(
            dropped.try_recv(),
            Err(TryRecvError::Empty),
            "navigations may still load it"
        );
        if renderer_went {
            network.revoke_blob_urls_of(1);
        } else {
            network.forget_blob_url(&partition(), URL);
        }
        dropped
            .recv_timeout(Duration::from_secs(30))
            .expect("the pull stops");
    }
}

/// A pull that goes without the blob (its renderer went, or gave too
/// little) leaves it broken: the load waiting for it fails, and so do
/// the loads after.
#[test]
fn a_blob_whose_pull_failed_is_broken() {
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let (give, pull) = tokio::sync::oneshot::channel();
    let _dropped = register_pulled(&network, pull);
    let request = ResourceRequest::try_new(URL, RequestDestination::Empty).unwrap();
    let (tx, waiting) = unbounded();
    let _handle = network.load_blob_url(
        &request,
        Some(&partition()),
        crate::whole::whole(move |result| {
            let _ = tx.send(result);
        }),
    );
    drop(give);
    let failed = waiting.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(failed.unwrap_err().code, NetErrorCode::Failed);
    let after = answered(|done| {
        network.load_blob_url(&request, Some(&partition()), crate::whole::whole(done))
    });
    assert_eq!(after.unwrap_err().code, NetErrorCode::Failed);
}
