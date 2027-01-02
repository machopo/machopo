//! The network service's thread gives back the memory kept for it once it has
//! been idle after a load, and no other does it for it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use base::memory;
use ipc::data_pipe::Consumer;
use net::test_server::{Route, TestServer};
use net::{AtRedirects, NetworkContext, NetworkContextParams, UrlLoaderClient};
use protocol::network::{
    CompletionStatus, RedirectInfo, RequestDestination, ResourceRequest, ResponseHead,
};

static COLLECTED: Mutex<Vec<(ThreadId, Instant)>> = Mutex::new(Vec::new());

fn collect() {
    let now = (thread::current().id(), Instant::now());
    COLLECTED.lock().unwrap().push(now);
}

/// Says which thread the service's is, once the load is over.
struct Client(Arc<Mutex<Option<ThreadId>>>);

impl UrlLoaderClient for Client {
    fn on_receive_redirect(&mut self, _: RedirectInfo) {}

    fn on_receive_response(&mut self, _: ResponseHead, _: Consumer) {}

    fn on_complete(&mut self, _: CompletionStatus) {
        *self.0.lock().unwrap() = Some(thread::current().id());
    }
}

#[test]
fn the_service_gives_back_its_memory_after_each_load() {
    memory::set_collector(collect);
    let routes = HashMap::from([("/".to_owned(), Route::ok("text/plain", "a page"))]);
    let server = TestServer::start(routes).unwrap();
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    for times in 1..=2 {
        let service = Arc::new(Mutex::new(None));
        let request =
            ResourceRequest::try_new(server.url("/"), RequestDestination::Document).unwrap();
        let asked = Instant::now();
        let _load = network.load(request, AtRedirects::Follow, Client(Arc::clone(&service)));
        let collected = loop {
            assert!(asked.elapsed() < Duration::from_secs(60), "never");
            thread::sleep(Duration::from_millis(20));
            let Some(service) = *service.lock().unwrap() else {
                continue;
            };
            let all = COLLECTED.lock().unwrap();
            let mut of_service = all.iter().filter(|(thread, _)| *thread == service);
            if let Some((_, at)) = of_service.nth(times - 1) {
                break *at;
            }
        };
        assert!(collected - asked >= memory::IDLE);
    }
}
