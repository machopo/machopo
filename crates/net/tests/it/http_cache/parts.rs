//! Parts of a file in the HTTP cache: what a load that stopped had got to
//! and what a `Range` asked for are kept, only what is missing goes to the
//! server, and never do two versions of the file come as one.

use super::*;
use ipc::data_pipe::Read;
use protocol::network::NetError;

const KIB: usize = 1024;

/// A file's `version`, `length` bytes: no two pieces of it alike, nor the
/// same place of two versions.
fn version(version: usize, length: usize) -> Vec<u8> {
    let first = version * 83;
    (first..first + length)
        .map(|n| (n % 251) as u8 ^ (n / (64 * KIB)) as u8)
        .collect()
}

/// `file`, its `ETag` `tag`, asked about each time, from a server that has
/// ranges.
fn file_route(tag: &str, file: &[u8]) -> Route {
    Route::ok("audio/mpeg", file)
        .with_header("Cache-Control", "no-cache")
        .with_header("ETag", tag)
        .revalidated()
        .with_ranges()
}

/// `check` with a cache in memory, then with one on disk.
fn on_both(name: &str, check: impl Fn(&NetworkContext)) {
    check(&network());
    check(&on_disk(&scratch(name), 0));
}

/// A load whose body is read as far as told.
pub(super) struct Reading {
    handle: LoadHandle,
    head: ResponseHead,
    pipe: data_pipe::Consumer,
    readable: crossbeam_channel::Receiver<()>,
    done: crossbeam_channel::Receiver<CompletionStatus>,
    body: Vec<u8>,
}

impl Reading {
    pub(super) fn start(network: &NetworkContext, request: ResourceRequest) -> Self {
        type Response = (ResponseHead, data_pipe::Consumer);
        struct Client(
            crossbeam_channel::Sender<Response>,
            crossbeam_channel::Sender<CompletionStatus>,
        );
        impl UrlLoaderClient for Client {
            fn on_receive_redirect(&mut self, _: RedirectInfo) {}
            fn on_receive_response(&mut self, head: ResponseHead, body: data_pipe::Consumer) {
                let _ = self.0.send((head, body));
            }
            fn on_complete(&mut self, status: CompletionStatus) {
                let _ = self.1.send(status);
            }
        }
        let (response, came) = unbounded();
        let (done_tx, done) = unbounded();
        let handle = network.load(request, AtRedirects::Follow, Client(response, done_tx));
        let (head, mut pipe) = came
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("no response comes: {:?}", done.try_recv()));
        let (tell, readable) = unbounded();
        pipe.watch(move || {
            let _ = tell.send(());
        });
        Self {
            handle,
            head,
            pipe,
            readable,
            done,
            body: Vec::new(),
        }
    }

    /// Reads until `length` bytes are read, or the body ends.
    pub(super) fn read_to(&mut self, length: usize) {
        while self.body.len() < length {
            match self.pipe.read(length - self.body.len()) {
                Read::Data(bytes) => self.body.extend_from_slice(&bytes),
                Read::Empty => self
                    .readable
                    .recv_timeout(Duration::from_secs(30))
                    .expect("told of more"),
                Read::Done => return,
            }
        }
    }

    /// Stops it.
    fn give_up(self) {
        self.handle.cancel();
    }

    /// The rest: how it ended, and all that was read.
    pub(super) fn finish(mut self) -> (CompletionStatus, Vec<u8>) {
        self.read_to(usize::MAX);
        let status = self
            .done
            .recv_timeout(Duration::from_secs(30))
            .expect("it ends");
        (status, self.body)
    }
}

/// Reads `length` bytes of what `request` gets, then gives it up.
fn read_some(network: &NetworkContext, request: ResourceRequest, length: usize) {
    let mut reading = Reading::start(network, request);
    reading.read_to(length);
    assert_eq!(reading.body.len(), length);
    reading.give_up();
}

/// The `Range` and the validator (`If-Range`, or `If-None-Match` after a
/// `?`) of each request of `/file` since the last `seen`.
fn asked(server: &TestServer, seen: &mut usize) -> Vec<String> {
    let requests = server.requests();
    let new = requests[*seen..].iter().map(|request| {
        let header = |name, before: &str| {
            let value = request.header(name);
            value.map_or_else(String::new, |value| format!("{before}{value}"))
        };
        header("range", "") + &header("if-range", " if ") + &header("if-none-match", " ? ")
    });
    let new = new.map(|asked| asked.trim().to_owned()).collect();
    *seen = requests.len();
    new
}

/// Whether a body of which `got` bytes came, the load stopped then, goes on
/// from `start`: what it had yet to write, less than a piece, is lost.
fn goes_on_from(start: usize, got: usize) -> bool {
    (got - 512 * KIB + 1..=got).contains(&start)
}

/// Where a `Range` starts that ends with the file.
fn start_of(range: &str) -> usize {
    let start = range.strip_prefix("bytes=").unwrap();
    start.split_once('-').unwrap().0.parse().unwrap()
}

#[test]
fn a_file_played_halfway_goes_on_where_it_stopped() {
    let file = version(1, 5 * MIB);
    on_both("halfway", |network| {
        let server = server(&[("/file", file_route("\"v1\"", &file))]);
        let (url, mut seen) = (server.url("/file"), 0);
        read_some(network, image(&url), 2 * MIB);
        assert_eq!(asked(&server, &mut seen), [""]);
        let mut reading = Reading::start(network, image(&url));
        assert_eq!(reading.pipe.expected_len(), Some(5 * MIB as u64));
        let body_length = 5 * MIB as u64;
        assert_eq!(
            reading.head.cache_state,
            CacheState::Validated { body_length }
        );
        let (status, body) = reading.finish();
        assert!(status.error.is_none() && body == file);
        // Asked first whether it is still that; then for the rest alone.
        let sent = asked(&server, &mut seen);
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[0], "? \"v1\"");
        let (range, validator) = sent[1].split_once(' ').unwrap();
        assert_eq!(validator, "if \"v1\"");
        let start = start_of(range);
        assert_eq!(range, format!("bytes={start}-{}", 5 * MIB - 1));
        // More of it came than was read: what the pipe holds, and some.
        assert!(start > 3 * MIB / 2 && start < 7 * MIB / 2, "{start}");
        // That is what came over the network.
        assert_eq!(status.encoded_body_length, (5 * MIB - start) as u64);
        // All of it is there now.
        assert!(self::body(network, image(&url)) == file);
        assert_eq!(asked(&server, &mut seen), ["? \"v1\""]);
    });
}

#[test]
fn a_file_goes_on_after_a_restart() {
    let file = version(1, 4 * MIB);
    let server = server(&[("/file", file_route("\"v1\"", &file))]);
    let (url, mut seen) = (server.url("/file"), 0);
    let dir = scratch("goes-on-after-restart");
    let network = on_disk(&dir, 0);
    read_some(&network, image(&url), 2 * MIB);
    drop(network);
    asked(&server, &mut seen);
    let network = on_disk(&dir, 0);
    assert!(body(&network, image(&url)) == file);
    let sent = asked(&server, &mut seen);
    assert_eq!(sent[0], "? \"v1\"");
    assert!(start_of(sent[1].split_once(' ').unwrap().0) > 3 * MIB / 2);
    drop(network);
    let network = on_disk(&dir, 0);
    assert!(body(&network, image(&url)) == file);
    assert_eq!(asked(&server, &mut seen), ["? \"v1\""]);
}

#[test]
fn a_small_one_cut_short_goes_on_too_unless_too_little_of_it_came() {
    let file = version(1, 3 * MIB / 2);
    // It stops there for longer than any of this takes.
    let route = |cut| file_route("\"v1\"", &file).with_pause_in_body(cut, Duration::from_secs(60));
    on_both("small", |network| {
        // More than a piece of it, then a little less than one.
        for (cut, is_kept) in [(MIB + 1000, true), (512 * KIB - 1, false)] {
            clear(network);
            let whole = file_route("\"v1\"", &file);
            let server = server(&[("/file", route(cut).then(whole))]);
            let (url, mut seen) = (server.url("/file"), 0);
            let mut reading = Reading::start(network, image(&url));
            reading.read_to(cut);
            reading.give_up();
            assert!(body(network, image(&url)) == file);
            let sent = asked(&server, &mut seen);
            if !is_kept {
                assert_eq!(sent, ["", ""]);
                continue;
            }
            assert_eq!(sent[..2], ["", "? \"v1\""]);
            let start = start_of(sent[2].split_once(' ').unwrap().0);
            assert!(goes_on_from(start, cut), "{start}");
        }
    });
}

/// Asks for the bytes `part` of `url`'s file, and checks what comes.
fn get_part(network: &NetworkContext, url: &str, file: &[u8], part: std::ops::Range<usize>) {
    let range = format!("bytes={}-{}", part.start, part.end - 1);
    let (status, body, content_range) = answered(network, self::part(url, &range));
    assert_eq!(status, 206, "{range}");
    assert_eq!(
        content_range.unwrap(),
        format!("bytes {}-{}/{}", part.start, part.end - 1, file.len())
    );
    assert!(body == file[part], "{range}");
}

#[test]
fn what_was_asked_for_before_isnt_again() {
    let file = version(1, 6 * MIB);
    let fresh = file_route("\"v1\"", &file).with_304_header("Cache-Control", "max-age=60");
    let mut route = fresh.clone();
    route.headers.retain(|(name, _)| name != "Cache-Control");
    let route = route.with_header("Cache-Control", "max-age=60");
    on_both("again", |network| {
        let server = server(&[("/file", route.clone())]);
        let (url, mut seen) = (server.url("/file"), 0);
        get_part(network, &url, &file, 2 * MIB..3 * MIB);
        assert_eq!(asked(&server, &mut seen), ["bytes=2097152-3145727"]);
        // The same, and some of it: fresh, nothing is asked.
        get_part(network, &url, &file, 2 * MIB..3 * MIB);
        get_part(network, &url, &file, 2 * MIB + 5..2 * MIB + 7);
        assert_eq!(asked(&server, &mut seen), [""; 0]);
        // From before it into it: what is missing comes first.
        get_part(network, &url, &file, 2 * MIB - 9..3 * MIB);
        assert_eq!(
            asked(&server, &mut seen),
            ["bytes=2097143-2097151 if \"v1\""]
        );
        // From it on: the server is asked first.
        get_part(network, &url, &file, 2 * MIB..4 * MIB);
        assert_eq!(
            asked(&server, &mut seen),
            [
                "bytes=2097152-4194303 ? \"v1\"",
                "bytes=3145728-4194303 if \"v1\""
            ]
        );
        // Another part of it, with nothing of it there.
        get_part(network, &url, &file, 5 * MIB..5 * MIB + 10);
        assert_eq!(asked(&server, &mut seen), ["bytes=5242880-5242889"]);
        // All of it: what comes before what is there, then what comes
        // after, with the ten bytes not worth another request.
        assert!(body(network, image(&url)) == file);
        assert_eq!(
            asked(&server, &mut seen),
            [
                "bytes=0-2097142 if \"v1\"",
                "bytes=4194304-6291455 if \"v1\""
            ]
        );
        assert!(body(network, image(&url)) == file);
        get_part(network, &url, &file, 5..6 * MIB);
        assert_eq!(asked(&server, &mut seen), [""; 0]);
    });
}

#[test]
fn a_whole_answer_that_starts_with_the_missing_part_says_so() {
    let file = version(1, 3 * MIB);
    let route = file_route("\"v1\"", &file);
    let server = server(&[("/file", route.clone())]);
    let network = network();
    let url = server.url("/file");
    // Of the server's own site: its cookies are kept.
    let origin = server.url("");
    let own = |mut request: ResourceRequest| {
        request.trusted = in_frame(&origin, &origin).map(|frame| TrustedParams {
            site_for_cookies: Some(origin.clone()),
            ..frame
        });
        request
    };
    load(&network, own(part(&url, "bytes=1048576-"))).unwrap();
    let route = route.with_header("Set-Cookie", "played=1");
    server.serve("/file", route.with_header("X-Served", "again"));
    let response = load(&network, own(image(&url)));
    let header = |name| response_header(&response, name);
    assert_eq!(header("content-length"), Some("3145728"));
    assert_eq!(header("content-range"), None);
    // What the server says of it now, and the cookie it sets.
    assert_eq!(header("x-served"), Some("again"));
    let response = response.unwrap();
    assert!(response.body.to_vec() == file);
    assert_eq!(response.head.status, 200);
    assert_eq!(response.head.status_text, "OK");
    // It came over the network, some of it.
    assert!(!response.head.cache_state.is_cached());
    assert_eq!(response.encoded_body_length, MIB as u64);
    let again = load(&network, own(image(&url)));
    assert_eq!(response_header(&again, "x-served"), Some("again"));
    let again = again.unwrap();
    assert!(again.head.cache_state.is_cached());
    assert_eq!(again.encoded_body_length, 0);
    let last = server.requests().pop().unwrap();
    assert_eq!(last.header("cookie"), Some("played=1"));
}

/// Whether the cache has all of the bytes `range` of `url`'s file.
fn has_all(network: &NetworkContext, url: &str, range: &str) -> bool {
    let mut request = part(url, range);
    request.load_flags.only_from_cache = true;
    request.load_flags.skip_cache_validation = true;
    load(network, request).is_ok_and(|response| response.head.status == 206)
}

/// Whether it has its first bytes, or its last.
fn has_any(network: &NetworkContext, url: &str) -> bool {
    ["bytes=0-9", "bytes=-9"]
        .iter()
        .any(|range| has_all(network, url, range))
}

#[test]
fn a_file_that_changed_is_loaded_anew() {
    let (old, new) = (version(1, 4 * MIB), version(2, 4 * MIB));
    on_both("changed", |network| {
        // By what is there of the old one, what is asked for, and what goes
        // out: the last one is what answers.
        let whole = 0..4 * MIB;
        for (there, wanted, sent) in [
            // Asked whether it is still that: it isn't.
            (0..2 * MIB, whole.clone(), &["? \"v1\""][..]),
            (0..2 * MIB, 0..3 * MIB, &["bytes=0-3145727 ? \"v1\""]),
            (0..2 * MIB, 5..MIB, &["bytes=5-1048575 ? \"v1\""]),
            // Asked for a part of the old one: all of the new one came,
            // which is what was wanted, or not.
            (2 * MIB..4 * MIB, whole, &["bytes=0-2097151 if \"v1\""]),
            (
                2 * MIB..4 * MIB,
                MIB..4 * MIB,
                &["bytes=1048576-2097151 if \"v1\"", "bytes=1048576-4194303"],
            ),
            (2 * MIB..4 * MIB, 0..10, &["bytes=0-9"]),
        ] {
            clear(network);
            let server = server(&[("/file", file_route("\"v1\"", &old))]);
            let (url, mut seen) = (server.url("/file"), 0);
            get_part(network, &url, &old, there);
            server.serve("/file", file_route("\"v2\"", &new));
            asked(&server, &mut seen);
            if wanted.len() == new.len() {
                assert!(body(network, image(&url)) == new);
            } else {
                get_part(network, &url, &new, wanted.clone());
            }
            assert_eq!(asked(&server, &mut seen), sent);
            // Nothing of the old one is left.
            assert!(body(network, image(&url)) == new);
        }
    });
}

#[test]
fn a_file_that_changes_as_it_is_read_fails_and_isnt_mixed() {
    let (old, new) = (version(1, 4 * MIB), version(2, 4 * MIB));
    // One that goes by the `If-Range`; those that take no notice of it, and
    // say which version it is of, or how long that is; one without ranges;
    // and one that hasn't those bytes any more.
    let mut without = file_route("\"v2\"", &new);
    without.ranges = false;
    let longer = version(2, 4 * MIB + 1);
    let changed = [
        file_route("\"v2\"", &new),
        file_route("\"v2\"", &new).with_careless_ranges(),
        file_route("\"v2\"", &longer).with_silent_ranges(),
        without,
        Route::new(416, ""),
    ];
    on_both("changes", |network| {
        for changed in &changed {
            clear(network);
            let server = server(&[("/file", file_route("\"v1\"", &old))]);
            let url = server.url("/file");
            get_part(network, &url, &old, 0..2 * MIB);
            // It is still that as it starts, and isn't as it gets to the
            // part that is missing.
            let mut reading = Reading::start(network, image(&url));
            reading.read_to(10);
            server.serve("/file", changed.clone());
            let (status, body) = reading.finish();
            assert_eq!(status.error.unwrap().code, NetErrorCode::Failed);
            assert!(body == old[..2 * MIB]);
            // Nothing of the old one is left; the next gets the new one.
            assert!(!has_any(network, &url));
            server.serve("/file", file_route("\"v2\"", &new));
            assert!(self::body(network, image(&url)) == new);
        }
    });
}

#[test]
fn a_server_that_stops_having_ranges_sends_it_from_the_start() {
    let file = version(1, 4 * MIB);
    on_both("no-ranges", |network| {
        let server = server(&[("/file", file_route("\"v1\"", &file))]);
        let (url, mut seen) = (server.url("/file"), 0);
        get_part(network, &url, &file, 0..MIB);
        get_part(network, &url, &file, 2 * MIB..3 * MIB);
        let mut without = file_route("\"v1\"", &file);
        without.ranges = false;
        server.serve("/file", without);
        asked(&server, &mut seen);
        let (status, body) = Reading::start(network, image(&url)).finish();
        assert!(status.error.is_none() && body == file);
        // All of it came again, once, and what was read already isn't given
        // twice.
        assert_eq!(status.encoded_body_length, 4 * MIB as u64);
        assert_eq!(
            asked(&server, &mut seen),
            ["? \"v1\"", "bytes=1048576-2097151 if \"v1\""]
        );
        assert!(self::body(network, image(&url)) == file);
        assert_eq!(asked(&server, &mut seen), ["? \"v1\""]);
    });
}

#[test]
fn an_error_for_the_missing_part_ends_the_body_and_keeps_the_rest() {
    let file = version(1, 3 * MIB);
    let network = network();
    let server = server(&[("/file", file_route("\"v1\"", &file))]);
    let (url, mut seen) = (server.url("/file"), 0);
    get_part(&network, &url, &file, 0..MIB);
    let mut reading = Reading::start(&network, image(&url));
    reading.read_to(10);
    server.serve("/file", Route::new(503, "busy"));
    let (status, body) = reading.finish();
    assert_eq!(status.error.unwrap().code, NetErrorCode::Failed);
    assert!(body == file[..MIB]);
    server.serve("/file", file_route("\"v1\"", &file));
    asked(&server, &mut seen);
    assert!(self::body(&network, image(&url)) == file);
    assert_eq!(
        asked(&server, &mut seen),
        ["? \"v1\"", "bytes=1048576-3145727 if \"v1\""]
    );
}

#[test]
fn a_part_is_kept_only_if_the_rest_can_be_had() {
    let file = version(1, 2 * MIB);
    let bare = Route::ok("audio/mpeg", file.clone())
        .with_header("Cache-Control", "max-age=1000000000")
        .with_ranges();
    let mut says_none = bare.clone().with_header("ETag", "\"v1\"");
    says_none
        .headers
        .retain(|(name, _)| name != "Accept-Ranges");
    for (route, kept) in [
        (bare.clone().with_header("ETag", "\"v1\""), true),
        (bare.clone(), false),
        (bare.clone().with_header("ETag", "W/\"v1\""), false),
        (says_none.with_header("Accept-Ranges", "none"), false),
        (
            bare.clone()
                .with_header("ETag", "\"v1\"")
                .with_header("Vary", "Range"),
            false,
        ),
        // A minute after it changed it is one version for sure.
        (
            bare.clone()
                .with_header("Last-Modified", "Mon, 01 Jan 2024 00:00:00 GMT")
                .with_header("Date", "Mon, 01 Jan 2024 00:01:00 GMT"),
            true,
        ),
        (
            bare.with_header("Last-Modified", "Mon, 01 Jan 2024 00:00:00 GMT")
                .with_header("Date", "Mon, 01 Jan 2024 00:00:59 GMT"),
            false,
        ),
    ] {
        let network = network();
        let server = server(&[("/file", route.clone())]);
        let url = server.url("/file");
        // A part, and what a load that stopped had got to.
        for _ in 0..2 {
            get_part(&network, &url, &file, 10..20);
        }
        let hits_for_part = hits(&server, "/file");
        assert_eq!(hits_for_part == 1, kept, "{:?}", route.headers);
    }
}

#[test]
fn a_long_file_keeps_what_was_read_last() {
    // In memory a file may take an eighth of 50 MiB: six pieces of a MiB.
    let file = version(1, 10 * MIB);
    let server = server(&[("/file", file_route("\"v1\"", &file))]);
    let (url, mut seen) = (server.url("/file"), 0);
    let network = network();
    // Loaded whole it isn't played, but saved: none of it is kept.
    assert!(body(&network, image(&url)) == file);
    let (status, ..) = answered(&network, part(&url, "bytes=0-9"));
    assert_eq!(status, 206);
    assert_eq!(asked(&server, &mut seen), ["", "bytes=0-9"]);
    get_part(&network, &url, &file, 0..10 * MIB);
    // Its start went: the ten bytes too.
    assert_eq!(asked(&server, &mut seen), ["bytes=0-10485759"]);
    get_part(&network, &url, &file, 5 * MIB..10 * MIB);
    assert_eq!(
        asked(&server, &mut seen),
        ["bytes=5242880-10485759 ? \"v1\""]
    );
    get_part(&network, &url, &file, 0..MIB);
    assert_eq!(asked(&server, &mut seen), ["bytes=0-1048575"]);
    // And now the end did, some of it.
    get_part(&network, &url, &file, 0..MIB);
    assert_eq!(asked(&server, &mut seen), ["bytes=0-1048575 ? \"v1\""]);
    get_part(&network, &url, &file, 10 * MIB - 10..10 * MIB);
    assert_eq!(asked(&server, &mut seen), ["bytes=10485750-10485759"]);
    // Nor is any more of it kept as it is loaded whole.
    let network = self::network();
    get_part(&network, &url, &file, 0..MIB);
    assert!(body(&network, image(&url)) == file);
    asked(&server, &mut seen);
    get_part(&network, &url, &file, 5 * MIB..5 * MIB + 10);
    assert_eq!(asked(&server, &mut seen), ["bytes=5242880-5242889"]);
    // But what follows a part is, if it was asked for as one.
    get_part(&network, &url, &file, 0..2 * MIB);
    asked(&server, &mut seen);
    get_part(&network, &url, &file, 0..2 * MIB);
    assert_eq!(asked(&server, &mut seen), ["bytes=0-2097151 ? \"v1\""]);
}

#[test]
fn from_the_cache_only_a_part_answers_if_it_is_all_there() {
    let file = version(1, 3 * MIB);
    on_both("only", |network| {
        let server = server(&[("/file", file_route("\"v1\"", &file))]);
        let url = server.url("/file");
        get_part(network, &url, &file, MIB..2 * MIB);
        let only = |range: Option<&str>| {
            let mut request = range.map_or_else(|| image(&url), |range| part(&url, range));
            request.load_flags.only_from_cache = true;
            request.load_flags.skip_cache_validation = true;
            load(network, request).map(|response| response.body.to_vec())
        };
        let there = only(Some("bytes=1048576-2097151")).unwrap();
        assert!(there == file[MIB..2 * MIB]);
        for more in [None, Some("bytes=1048576-2097152"), Some("bytes=0-1048576")] {
            assert_eq!(only(more).unwrap_err().code, NetErrorCode::CacheMiss);
        }
        assert_eq!(hits(&server, "/file"), 1);
        // Fetched anew, what comes takes its place.
        let mut anew = part(&url, "bytes=0-9");
        anew.load_flags.bypass_cache = true;
        server.serve("/file", file_route("\"v2\"", &version(2, 3 * MIB)));
        load(network, anew).unwrap();
        assert!(only(Some("bytes=1048576-2097151")).is_err());
        assert!(only(Some("bytes=0-9")).unwrap() == version(2, 10));
    });
}

#[test]
fn two_that_play_a_file_at_once_dont_wait_and_keep_all_of_it() {
    let file = version(1, 6 * MIB);
    on_both("two", |network| {
        let server = server(&[("/file", file_route("\"v1\"", &file))]);
        let url = server.url("/file");
        let mut first = Reading::start(network, part(&url, "bytes=0-"));
        first.read_to(MIB);
        let mut second = Reading::start(network, part(&url, "bytes=3145728-"));
        second.read_to(MIB);
        first.read_to(4 * MIB);
        let third = Reading::start(network, image(&url));
        for (reading, start) in [(second, 3 * MIB), (first, 0), (third, 0)] {
            let (status, body) = reading.finish();
            assert!(status.error.is_none());
            assert!(body == file[start..]);
        }
        let mut seen = 0;
        asked(&server, &mut seen);
        assert!(body(network, image(&url)) == file);
        assert_eq!(asked(&server, &mut seen), ["? \"v1\""]);
    });
}

#[test]
fn a_part_of_what_another_vary_answered_goes_by_its_etag() {
    let file = version(1, 3 * MIB);
    let tagged = file_route("\"v1\"", &file).with_header("Vary", "X-Mode");
    let mut dated = tagged.clone();
    dated.headers.retain(|(name, _)| name != "ETag");
    let dated = dated
        .with_header("Last-Modified", "Mon, 01 Jan 2024 00:00:00 GMT")
        .with_header("Date", "Tue, 02 Jan 2024 00:00:00 GMT");
    let other = |url: &str| with_header(image(url), "x-mode", "other");
    for (route, there, sent) in [
        (
            &tagged,
            0..MIB,
            &["? \"v1\"", "bytes=1048576-3145727 if \"v1\""][..],
        ),
        (&tagged, MIB..3 * MIB, &["bytes=0-1048575 if \"v1\""]),
        // A date says nothing about which of them it is.
        (&dated, 0..MIB, &[""]),
        (&dated, MIB..3 * MIB, &[""]),
    ] {
        let network = network();
        let server = server(&[("/file", route.clone())]);
        let (url, mut seen) = (server.url("/file"), 0);
        get_part(&network, &url, &file, there);
        asked(&server, &mut seen);
        assert!(body(&network, other(&url)) == file);
        assert_eq!(asked(&server, &mut seen), sent);
        // It answers those of the last one's.
        assert!(body(&network, other(&url)) == file);
    }
}

#[test]
fn a_304_that_says_no_more_ranges_loads_it_anew() {
    let file = version(1, 3 * MIB);
    let network = network();
    let server = server(&[(
        "/file",
        file_route("\"v1\"", &file).with_304_header("Accept-Ranges", "none"),
    )]);
    let (url, mut seen) = (server.url("/file"), 0);
    get_part(&network, &url, &file, 0..MIB);
    assert!(body(&network, image(&url)) == file);
    assert_eq!(
        asked(&server, &mut seen),
        ["bytes=0-1048575", "? \"v1\"", ""]
    );
}

#[test]
fn what_went_from_disk_as_it_was_read_is_had_again() {
    let file = version(1, 4 * MIB);
    let fresh = |tag: &str| {
        Route::ok("audio/mpeg", file.clone())
            .with_header("Cache-Control", "max-age=60")
            .with_header("ETag", tag)
            .with_ranges()
    };
    // Of one that went as it is read, a quarter of the cache is kept: less
    // than this.
    let network = on_disk(&scratch("went"), 8 * MIB as u64);
    for (tag, only_from_cache, is_had) in [
        ("\"v1\"", false, true),
        ("\"v1\"", true, false),
        // Which version the rest would be of isn't known.
        ("W/\"v1\"", false, false),
    ] {
        let server = server(&[("/file", fresh(tag))]);
        let (url, mut seen) = (server.url("/file"), 0);
        assert!(body(&network, image(&url)) == file);
        asked(&server, &mut seen);
        let mut request = image(&url);
        request.load_flags.only_from_cache = only_from_cache;
        let mut reading = Reading::start(&network, request);
        reading.read_to(10);
        clear(&network);
        let (status, body) = reading.finish();
        let sent = asked(&server, &mut seen);
        assert_eq!(status.error.is_none(), is_had);
        if is_had {
            assert!(body == file);
            assert_eq!(sent.len(), 1);
            assert!(sent[0].ends_with("-4194303 if \"v1\""), "{sent:?}");
        } else {
            assert!(body.len() < file.len() && file.starts_with(&body));
            assert_eq!(sent, [""; 0]);
        }
    }
}

/// A `206` as it is, whatever is asked for: `body`, which it says is
/// `content_range`.
fn static_part(tag: &str, body: &[u8], content_range: &str) -> Route {
    Route::new(206, body)
        .with_header("Cache-Control", "max-age=60")
        .with_header("ETag", tag)
        .with_header("Content-Range", content_range)
}

#[test]
fn an_odd_answer_for_the_first_part_sends_the_request_again() {
    let (old, new) = (version(1, 4 * MIB), version(2, 4 * MIB));
    let odd = [
        Route::new(416, ""),
        Route::new(304, ""),
        static_part("\"v1\"", &old[..2 * MIB], "bytes 0-2097151/4194305"),
        static_part("\"v1\"", &old[1..2 * MIB], "bytes 1-2097151/4194304"),
        static_part("\"v1\"", &old[1..2 * MIB], "bytes 0-2097151/4194304"),
        static_part("\"v2\"", &new[..2 * MIB], "bytes 0-2097151/4194304"),
        static_part("\"v1\"", b"zipped", "bytes 0-5/4194304")
            .with_header("Content-Encoding", "gzip"),
    ];
    for odd in odd {
        let network = network();
        let server = server(&[("/file", file_route("\"v1\"", &old))]);
        let (url, mut seen) = (server.url("/file"), 0);
        get_part(&network, &url, &old, 2 * MIB..4 * MIB);
        asked(&server, &mut seen);
        server.serve("/file", odd.clone().then(file_route("\"v2\"", &new)));
        assert!(body(&network, image(&url)) == new);
        assert_eq!(asked(&server, &mut seen), ["bytes=0-2097151 if \"v1\"", ""]);
        // What was there went, even if nothing took its place.
        server.serve("/file", file_route("\"v1\"", &old));
        clear(&network);
        get_part(&network, &url, &old, 2 * MIB..4 * MIB);
        let none = Route::new(200, "").unanswered(Unanswered::Always);
        server.serve("/file", odd.then(none));
        assert!(load(&network, image(&url)).is_err());
        assert!(!has_any(&network, &url));
    }
}

#[test]
fn another_answer_for_the_first_part_is_the_answer() {
    let file = version(1, 4 * MIB);
    let mut without = file_route("\"v1\"", &file);
    without.ranges = false;
    let gone = Route::new(404, "gone");
    for (route, status, body, is_kept) in [
        (without, 200, &file[..], true),
        (gone, 404, &b"gone"[..], false),
    ] {
        let network = network();
        let server = server(&[("/file", file_route("\"v1\"", &file))]);
        let (url, mut seen) = (server.url("/file"), 0);
        get_part(&network, &url, &file, 2 * MIB..4 * MIB);
        asked(&server, &mut seen);
        server.serve("/file", route);
        // As who asked for a part of it gets from such a server.
        let answer = answered(&network, part(&url, "bytes=1048576-"));
        assert!(answer == (status, body.to_vec(), None));
        assert_eq!(
            asked(&server, &mut seen),
            ["bytes=1048576-2097151 if \"v1\""]
        );
        assert_eq!(has_any(&network, &url), is_kept);
    }
}

#[test]
fn a_range_past_what_there_was_of_the_file_goes_to_the_server() {
    let (old, new) = (version(1, 3 * MIB), version(2, 5 * MIB));
    let network = network();
    let server = server(&[("/file", file_route("\"v1\"", &old))]);
    let (url, mut seen) = (server.url("/file"), 0);
    get_part(&network, &url, &old, 0..MIB);
    server.serve("/file", file_route("\"v2\"", &new));
    asked(&server, &mut seen);
    get_part(&network, &url, &new, 4 * MIB..5 * MIB);
    assert_eq!(asked(&server, &mut seen), ["bytes=4194304-5242879"]);
}

#[test]
fn one_etag_of_two_files_isnt_believed_past_their_lengths() {
    let old = version(1, 4 * MIB);
    let longer = version(2, 4 * MIB + 1);
    let route = file_route("\"v1\"", &longer);
    let mut without = route.clone();
    without.ranges = false;
    for route in [route, without] {
        let network = network();
        let server = server(&[("/file", file_route("\"v1\"", &old))]);
        let url = server.url("/file");
        get_part(&network, &url, &old, 2 * MIB..4 * MIB);
        server.serve("/file", route);
        load(&network, part(&url, "bytes=0-9")).unwrap();
        assert!(body(&network, image(&url)) == longer);
    }
    // Nor at all by a load that is to have it anew.
    let network = network();
    let server = server(&[("/file", file_route("\"v1\"", &old))]);
    let url = server.url("/file");
    get_part(&network, &url, &old, 2 * MIB..4 * MIB);
    let same_length = version(2, 4 * MIB);
    server.serve("/file", file_route("\"v1\"", &same_length));
    let anew = flagged(&url, |flags| flags.bypass_cache = true);
    assert!(body(&network, anew) == same_length);
    assert!(body(&network, image(&url)) == same_length);
}

#[test]
fn a_part_that_isnt_what_was_asked_for_isnt_kept() {
    let text = b"0123456789";
    for (body, content_range, is_kept) in [
        (&text[..5], "bytes 0-4/20", true),
        (&text[..3], "bytes 0-2/20", true),
        (&text[5..], "bytes 5-9/20", false),
        (&text[2..5], "bytes 2-4/20", false),
        (&text[..], "bytes 0-9/20", false),
        (&text[..4], "bytes 0-4/20", false),
        (&text[..5], "bytes 0-4/*", false),
    ] {
        let network = network();
        let server = server(&[("/file", static_part("\"v1\"", body, content_range))]);
        let url = server.url("/file");
        let given = answered(&network, part(&url, "bytes=0-4"));
        let whole = (206, body.to_vec(), Some(content_range.to_owned()));
        assert_eq!(given, whole);
        assert_eq!(
            has_all(&network, &url, "bytes=0-2"),
            is_kept,
            "{content_range}"
        );
        if !is_kept {
            assert!(!has_all(&network, &url, "bytes=2-4"), "{content_range}");
        }
        assert!(!has_all(&network, &url, "bytes=5-9"), "{content_range}");
    }
}

#[test]
fn a_part_longer_or_shorter_than_it_says() {
    let file = version(1, 2 * MIB);
    let rest = "bytes 1048576-2097151/2097152";
    let longer = [&file[MIB..], b"and more"].concat();
    for (sent, is_all) in [(&longer[..], true), (&file[MIB..2 * MIB - 1], false)] {
        let network = network();
        let server = server(&[("/file", file_route("\"v1\"", &file))]);
        let url = server.url("/file");
        get_part(&network, &url, &file, 0..MIB);
        let mut reading = Reading::start(&network, image(&url));
        reading.read_to(10);
        // It doesn't say how long what it sends is.
        server.serve("/file", static_part("\"v1\"", sent, rest).close_delimited());
        let (status, body) = reading.finish();
        assert_eq!(status.error.is_none(), is_all);
        assert!(body == file[..body.len()]);
        assert_eq!(has_all(&network, &url, "bytes=0-"), is_all);
        server.serve("/file", file_route("\"v1\"", &file));
        assert!(self::body(&network, image(&url)) == file);
    }
}

#[test]
fn more_than_was_asked_for_is_none_of_the_answer() {
    let file = version(1, 3 * MIB);
    let network = network();
    let server = server(&[("/file", file_route("\"v1\"", &file))]);
    let url = server.url("/file");
    get_part(&network, &url, &file, 0..MIB);
    let mut reading = Reading::start(&network, part(&url, "bytes=0-1572863"));
    reading.read_to(10);
    // To the end of the file, though half a MiB was missing.
    let rest = "bytes 1048576-3145727/3145728";
    server.serve("/file", static_part("\"v1\"", &file[MIB..], rest));
    let (status, body) = reading.finish();
    assert!(status.error.is_none());
    assert!(body == file[..3 * MIB / 2]);
}

#[test]
fn a_whole_one_that_comes_again_takes_the_place_of_the_last() {
    // From a server that says `200` for what it says is the same, and isn't.
    let (old, new) = (version(1, 3 * MIB), version(2, 3 * MIB));
    let route = |file: &[u8]| {
        Route::ok("audio/mpeg", file)
            .with_header("Cache-Control", "no-cache")
            .with_header("ETag", "\"v1\"")
            .with_ranges()
    };
    on_both("again-whole", |network| {
        let server = server(&[("/file", route(&old))]);
        let url = server.url("/file");
        assert!(body(network, image(&url)) == old);
        server.serve("/file", route(&new));
        assert!(body(network, image(&url)) == new);
        let stored = flagged(&url, |flags| {
            flags.only_from_cache = true;
            flags.skip_cache_validation = true;
        });
        assert!(body(network, stored) == new);
    });
}

#[test]
fn one_that_now_says_no_ranges_isnt_added_to_what_there_is() {
    let file = version(1, 5 * MIB);
    let network = network();
    let server = server(&[("/file", file_route("\"v1\"", &file))]);
    let url = server.url("/file");
    get_part(&network, &url, &file, 0..MIB);
    assert!(has_any(&network, &url));
    let none = Route::ok("audio/mpeg", file)
        .with_header("ETag", "\"v1\"")
        .with_header("Accept-Ranges", "none");
    server.serve("/file", none);
    // The rest of what this load stops in can't be had.
    read_some(&network, image(&url), 2 * MIB);
    assert!(!has_any(&network, &url));
}

#[test]
fn the_rest_of_a_long_one_isnt_waited_for() {
    let file = version(1, 5 * MIB);
    let network = network();
    let server = server(&[("/file", file_route("\"v1\"", &file))]);
    let (url, mut seen) = (server.url("/file"), 0);
    get_part(&network, &url, &file, 0..MIB);
    let mut first = Reading::start(&network, image(&url));
    first.read_to(MIB + 10);
    asked(&server, &mut seen);
    let second = Reading::start(&network, image(&url));
    // Had it waited for as long as a load may, it would be past the cache.
    assert_eq!(asked(&server, &mut seen), ["? \"v1\""]);
    for reading in [second, first] {
        assert!(reading.finish().1 == file);
    }
}

#[test]
fn the_rest_of_a_short_one_is_waited_for() {
    let file = version(1, 3 * MIB / 2);
    for range in [None, Some("bytes=0-")] {
        let network = network();
        let server = server(&[("/file", file_route("\"v1\"", &file))]);
        let (url, mut seen) = (server.url("/file"), 0);
        let all = || range.map_or_else(|| image(&url), |range| part(&url, range));
        get_part(&network, &url, &file, 0..MIB);
        asked(&server, &mut seen);
        let slow = file_route("\"v1\"", &file).with_pause_in_body(10, Duration::from_millis(300));
        server.serve("/file", slow);
        for body in at_once(&network, vec![all(), all()]) {
            assert!(body == file);
        }
        // The second only asked whether it was still that.
        let still = format!("{} ? \"v1\"", range.unwrap_or_default());
        let still = still.trim();
        assert_eq!(
            asked(&server, &mut seen),
            [still, "bytes=1048576-1572863 if \"v1\"", still]
        );
    }
}

/// Whether the server sends the rest or all of it again: it comes for who
/// waits for it, though who asked for it reads no more.
#[test]
fn the_rest_of_a_short_one_nobody_reads_comes_for_the_next() {
    let file = version(1, 7 * MIB / 4);
    let fresh = Route::ok("audio/mpeg", file.clone())
        .with_header("Cache-Control", "max-age=60")
        .with_header("ETag", "\"v1\"");
    for then in [fresh.clone().revalidated().with_ranges(), fresh.clone()] {
        on_both("rest-nobody-reads", |network| {
            let server = server(&[("/file", fresh.clone().with_ranges())]);
            let (url, mut seen) = (server.url("/file"), 0);
            get_part(network, &url, &file, 0..MIB / 2);
            server.serve("/file", then.clone());
            let mut unread = Reading::start(network, part(&url, "bytes=0-"));
            unread.read_to(MIB / 2 + 10);
            asked(&server, &mut seen);
            assert!(body(network, image(&url)) == file);
            assert_eq!(asked(&server, &mut seen), [""; 0]);
            assert!(unread.finish().1 == file);
        });
    }
}

/// A server that sends all of it again, though it is the same: it is added to
/// what there is, and who comes meanwhile waits for it.
#[test]
fn all_of_a_short_one_that_comes_again_is_waited_for() {
    let file = version(1, 3 * MIB / 2);
    let network = network();
    let fresh = Route::ok("audio/mpeg", file.clone())
        .with_header("Cache-Control", "max-age=60")
        .with_header("ETag", "\"v1\"");
    let server = server(&[("/file", fresh.clone().with_ranges())]);
    let (url, mut seen) = (server.url("/file"), 0);
    get_part(&network, &url, &file, 0..MIB);
    asked(&server, &mut seen);
    server.serve(
        "/file",
        fresh.with_pause_in_body(10, Duration::from_millis(300)),
    );
    let all = || part(&url, "bytes=0-");
    for body in at_once(&network, vec![all(), all()]) {
        assert!(body == file);
    }
    assert_eq!(asked(&server, &mut seen), ["bytes=0- ? \"v1\""]);
}

/// Of a short one that is partly there, whether the server sends the rest or
/// all of it again.
#[test]
fn who_reads_a_part_of_a_short_one_keeps_nobody_waiting() {
    let file = version(1, 3 * MIB / 2);
    let route = file_route("\"v1\"", &file);
    let whole = Route::ok("audio/mpeg", file.clone())
        .with_header("Cache-Control", "no-cache")
        .with_header("ETag", "\"v1\"");
    for then in [route.clone(), whole] {
        let network = network();
        let server = server(&[("/file", route.clone())]);
        let (url, mut seen) = (server.url("/file"), 0);
        get_part(&network, &url, &file, 0..MIB);
        server.serve("/file", then);
        // More than its pipe takes, and not all of it.
        let _reading = stalled(&network, part(&url, "bytes=1-"));
        asked(&server, &mut seen);
        assert!(body(&network, image(&url)) == file);
        // One that had waited in vain would have gone past the cache.
        assert_eq!(asked(&server, &mut seen)[0], "? \"v1\"");
    }
}

/// The bodies that `requests` get, sent at once.
fn at_once(network: &NetworkContext, requests: Vec<ResourceRequest>) -> Vec<Vec<u8>> {
    let (tx, rx) = unbounded();
    let count = requests.len();
    for request in requests {
        let tx = tx.clone();
        crate::whole::fetch(network, request, move |result| {
            let _ = tx.send(result);
        });
    }
    let body = |_| {
        let got = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        got.expect("it loads").body.to_vec()
    };
    (0..count).map(body).collect()
}

/// A short sound, as several media elements ask for it.
#[test]
fn a_short_file_is_loaded_once_by_who_asks_for_all_of_it_by_a_range() {
    let file = version(1, 32 * KIB);
    let fresh = |route: Route| route.with_header("Cache-Control", "max-age=1000000000");
    let whole = fresh(Route::ok("audio/wav", file.clone()));
    let parts = whole.clone().with_ranges();
    for (name, route) in [
        ("tagged", parts.clone().with_header("ETag", "\"v1\"")),
        ("weakly", parts.clone().with_header("ETag", "W/\"v1\"")),
        ("not", parts),
        ("no ranges", whole.clone()),
        ("nor how long", whole.close_delimited()),
    ] {
        on_both("short", |network| {
            let slow = route
                .clone()
                .with_pause_in_body(10, Duration::from_millis(100));
            let server = server(&[("/file", slow)]);
            let url = server.url("/file");
            let all = || part(&url, "bytes=0-");
            for body in at_once(network, vec![all(), all(), image(&url), all()]) {
                assert!(body == file, "{name}");
            }
            let last = file.len() - 1;
            let says = format!("bytes 0-{last}/{}", file.len());
            assert!(answered(network, all()) == (206, file.clone(), Some(says)));
            let of_it = answered(network, part(&url, "bytes=5-9"));
            assert_eq!(of_it.0, 206, "{name}");
            assert!(of_it.1 == file[5..10], "{name}");
            // It is no part of anything, as it is kept.
            let response = load(network, image(&url));
            assert_eq!(response.as_ref().unwrap().head.status, 200, "{name}");
            assert_eq!(response_header(&response, "content-range"), None, "{name}");
            assert_eq!(hits(&server, "/file"), 1, "{name}");
        });
    }
}

#[test]
fn a_206_is_all_of_the_file_only_if_it_says_so_and_is() {
    let text = b"0123456789";
    let weak = |body: &[u8], says: &str| static_part("W/\"v1\"", body, says);
    let all = "bytes 0-9/10";
    for (name, range, route, is_kept) in [
        ("from its start", "bytes=0-", weak(text, all), true),
        ("up to its end", "bytes=0-9", weak(text, all), true),
        ("or past it", "bytes=0-99", weak(text, all), true),
        ("the last of it", "bytes=-10", weak(text, all), true),
        ("less", "bytes=0-", weak(&text[..5], "bytes 0-4/10"), false),
        (
            "its end",
            "bytes=5-",
            weak(&text[5..], "bytes 5-9/10"),
            false,
        ),
        ("not asked for", "bytes=5-", weak(text, all), false),
        ("cut short", "bytes=0-", weak(&text[..5], all), false),
        (
            "who knows how much came",
            "bytes=0-",
            weak(&text[..5], all).close_delimited(),
            false,
        ),
        (
            "not to be stored",
            "bytes=0-",
            Route::new(206, text)
                .with_header("Cache-Control", "no-store")
                .with_header("Content-Range", all),
            false,
        ),
    ] {
        let network = network();
        let server = server(&[("/file", route)]);
        let url = server.url("/file");
        let first = answered(&network, part(&url, range));
        assert_eq!(first.0, 206, "{name}");
        assert_eq!(has_any(&network, &url), is_kept, "{name}");
        if is_kept {
            assert_eq!(body(&network, image(&url)), text, "{name}");
            assert_eq!(hits(&server, "/file"), 1, "{name}");
        }
    }
}

/// It is stored once all of it is there, and nobody waits for that.
#[test]
fn a_long_file_whose_rest_cant_be_had_is_kept_if_all_of_it_came() {
    let file = version(1, 3 * MIB);
    on_both("long-weak", |network| {
        let route = Route::ok("audio/mpeg", file.clone())
            .with_header("Cache-Control", "max-age=60")
            .with_header("ETag", "W/\"v1\"")
            .with_ranges();
        let server = server(&[("/file", route)]);
        let url = server.url("/file");
        let mut first = Reading::start(network, part(&url, "bytes=0-"));
        first.read_to(MIB);
        assert!(body(network, part(&url, "bytes=0-")) == file);
        assert_eq!(hits(&server, "/file"), 2);
        assert!(first.finish().1 == file);
        assert!(body(network, image(&url)) == file);
        assert_eq!(hits(&server, "/file"), 2);
    });
}

#[test]
fn what_comes_for_one_evicted_meanwhile_starts_a_new_one() {
    let file = version(1, 3 * MIB);
    let filler = Route::ok("image/png", bytes(6 * MIB)).with_header("Cache-Control", "max-age=60");
    // All of it comes again: this one doesn't say that it is the same.
    let mut whole = file_route("\"v1\"", &file);
    whole.revalidates = false;
    for (route, range) in [
        (file_route("\"v1\"", &file), Some("bytes=2097152-3145727")),
        (whole, None),
    ] {
        let network = network();
        let server = server(&[
            ("/file", file_route("\"v1\"", &file)),
            ("/filler", filler.clone()),
        ]);
        let url = server.url("/file");
        get_part(&network, &url, &file, 0..MIB);
        let gate = Gate::new();
        server.serve("/file", route.held(&gate));
        let (tx, rx) = unbounded();
        let request = range.map_or_else(|| image(&url), |range| part(&url, range));
        crate::whole::fetch(&network, request, move |result| {
            let _ = tx.send(result);
        });
        while hits(&server, "/file") < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        // More than the 50 MiB there are in memory.
        for n in 0..9 {
            body(&network, image(&server.url(&format!("/filler?{n}"))));
        }
        gate.open();
        rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
        assert_eq!(has_all(&network, &url, "bytes=0-9"), range.is_none());
        assert!(has_all(&network, &url, "bytes=2097152-3145727"));
    }
}

#[test]
fn a_head_is_answered_by_one_not_all_there() {
    let file = version(1, 3 * MIB);
    let route = Route::ok("audio/mpeg", file.clone())
        .with_header("Cache-Control", "max-age=60")
        .with_header("ETag", "\"v1\"")
        .with_ranges();
    let network = network();
    let server = server(&[("/file", route)]);
    let url = server.url("/file");
    get_part(&network, &url, &file, MIB..2 * MIB);
    let mut head = image(&url);
    head.method = "HEAD".to_owned();
    let response = load(&network, head);
    assert_eq!(
        response_header(&response, "content-length"),
        Some("3145728")
    );
    assert_eq!(response.unwrap().head.status, 200);
    assert_eq!(hits(&server, "/file"), 1);
}

/// Numbers that look random, the same for the same seed.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % bound
    }
}

/// A file on the server: its versions so far, the last the one it has.
struct Changing {
    path: &'static str,
    versions: Vec<Vec<u8>>,
}

impl Changing {
    /// A new version, or the same from a server that tells it otherwise.
    fn change(&mut self, server: &TestServer, random: &mut Random) {
        let count = self.versions.len();
        let kind = random.below(8);
        if count == 0 || random.below(4) > 0 {
            // Often as long as another; but those of a server that takes no
            // notice of `If-Range`, and says nothing of the version, can be
            // told apart by their lengths alone.
            let length = [700 * KIB, 3 * MIB, 3 * MIB, 5 * MIB + 5, 7 * MIB][random.below(5)];
            let unlike = if kind == 0 { count + 1 } else { 0 };
            self.versions.push(version(count + 1, length + unlike));
        }
        let count = self.versions.len();
        let file = self.versions.last().unwrap();
        let unlike = self.versions[..count - 1]
            .iter()
            .all(|other| other.len() != file.len());
        let route = Route::ok("audio/mpeg", file.clone())
            .with_header("Cache-Control", ["no-cache", "max-age=60"][random.below(2)]);
        let tag = format!("\"v{count}\"");
        let day = format!("Mon, 01 Jan {} 00:00:00 GMT", 1900 + count);
        let route = match kind {
            0 if unlike => route.with_header("ETag", &tag).with_silent_ranges(),
            // The same from a server without ranges.
            1 => route.with_header("ETag", &tag),
            // By its date; or in a way that no part of it can go by.
            2 => route
                .with_header("Last-Modified", &day)
                .with_header("Date", "Tue, 01 Jan 2030 00:00:00 GMT")
                .with_ranges(),
            3 => route.with_header("ETag", &format!("W/{tag}")).with_ranges(),
            _ => route.with_header("ETag", &tag).with_ranges(),
        };
        // Not every server says whether it is still the same.
        let is_asked = random.below(6) > 0;
        let route = if is_asked { route.revalidated() } else { route };
        server.serve(self.path, route);
    }
}

/// Whether `body` is one version's of what `head` says it is, or the start
/// of that unless `all`.
fn is_one_version(file: &Changing, head: &ResponseHead, body: &[u8], all: bool) -> bool {
    let range = head
        .headers
        .iter()
        .find(|(name, _)| name == "content-range");
    let part = range.map(|(_, value)| {
        let (part, length) = value["bytes ".len()..].split_once('/').unwrap();
        let (first, last) = part.split_once('-').unwrap();
        let number = |digits: &str| digits.parse::<usize>().unwrap();
        (number(first)..number(last) + 1, number(length))
    });
    assert_eq!(head.status, if part.is_some() { 206 } else { 200 });
    file.versions.iter().any(|version| {
        let of_it = match &part {
            None => &version[..],
            Some((part, length)) if *length == version.len() => &version[part.clone()],
            Some(_) => return false,
        };
        of_it.starts_with(body) && (!all || of_it.len() == body.len())
    })
}

/// Loads of two files, whole and in parts, up to three at once, read on or
/// given up on, one step of each after another in any order, as the server
/// changes the files (if `changing`), and the cache is cleared or started
/// again. What each got is always of one version; without changes, none
/// fails, except, if the cache is `tight`, one that still reads what had to
/// go for another. How much of what they got didn't come over the network.
fn any_order(
    start: &dyn Fn() -> NetworkContext,
    random: &mut Random,
    changing: bool,
    tight: bool,
) -> u64 {
    let server = server(&[]);
    let mut files = ["/a", "/b"].map(|path| Changing {
        path,
        versions: Vec::new(),
    });
    for file in &mut files {
        file.change(&server, random);
    }
    let mut network = start();
    let mut under_way: Vec<(Reading, usize)> = Vec::new();
    let mut saved = 0;
    let mut finish = |(reading, of): (Reading, usize), files: &[Changing]| {
        let head = reading.head.clone();
        let (status, body) = reading.finish();
        let all = status.error.is_none();
        let went = |error: &NetError| {
            error
                .detail
                .ends_with("the HTTP cache couldn't read the body on")
        };
        assert!(
            changing || status.error.as_ref().is_none_or(|e| tight && went(e)),
            "{:?}",
            status.error
        );
        assert!(is_one_version(&files[of], &head, &body, all), "{head:?}");
        saved += (body.len() as u64).saturating_sub(status.encoded_body_length);
    };
    for _ in 0..80 {
        let at = random.below(under_way.len().max(1));
        match random.below(20) {
            0..7 if under_way.len() < 3 => {
                let of = random.below(2);
                let url = server.url(files[of].path);
                let from = random.below(6 * MIB);
                let request = match random.below(5) {
                    0 | 1 => image(&url),
                    2 => part(&url, "bytes=0-"),
                    3 => part(&url, &format!("bytes={from}-")),
                    _ => {
                        let last = from + random.below(2 * MIB);
                        part(&url, &format!("bytes={from}-{last}"))
                    }
                };
                under_way.push((Reading::start(&network, request), of));
            }
            7..12 if !under_way.is_empty() => {
                let (reading, _) = &mut under_way[at];
                reading.read_to(reading.body.len() + random.below(2 * MIB));
            }
            12..15 if !under_way.is_empty() => finish(under_way.remove(at), &files),
            15 | 16 if !under_way.is_empty() => {
                // Stopped, or its reader gone.
                let (reading, of) = under_way.remove(at);
                assert!(is_one_version(
                    &files[of],
                    &reading.head,
                    &reading.body,
                    false
                ));
                if random.below(2) == 0 {
                    reading.give_up();
                }
            }
            17 | 18 if changing => files[random.below(2)].change(&server, random),
            19 if random.below(4) == 0 => clear(&network),
            19 if random.below(2) == 0 => {
                under_way.clear();
                drop(network);
                network = start();
            }
            _ => {}
        }
    }
    for reading in under_way {
        finish(reading, &files);
    }
    for (of, file) in files.iter().enumerate() {
        let reading = Reading::start(&network, image(&server.url(file.path)));
        finish((reading, of), &files);
    }
    saved
}

/// [`any_order`] for some seeds, those of this `part` of the test: they run
/// at once.
fn some_orders(part: u64) {
    // In memory; on disk; and there with 5 MiB a file, and too little for
    // both.
    for (kind, max_size) in [(0, 0), (1, 64 * MIB), (2, 8 * MIB)] {
        for changing in [false, true] {
            let mut saved = 0;
            for seed in 0..5 {
                let seed = part * 100 + seed;
                let dir = scratch(&format!("any-order-{kind}-{changing}-{seed}"));
                let start = || {
                    NetworkContext::start(NetworkContextParams {
                        http_cache_directory: (kind > 0).then(|| dir.clone()),
                        http_cache_max_size: max_size as u64,
                        // One that waits for another, not read on meanwhile,
                        // goes past the cache.
                        http_cache_lock_timeout: Duration::from_millis(30),
                        ..NetworkContextParams::default()
                    })
                    .unwrap()
                };
                saved += any_order(&start, &mut Random(seed), changing, kind == 2);
            }
            assert!(saved > MIB as u64, "{kind} {changing}: {saved}");
        }
    }
}

#[test]
fn in_any_order_no_two_versions_come_as_one() {
    some_orders(1);
}

#[test]
fn nor_in_another() {
    some_orders(2);
}

#[test]
fn nor_in_yet_another() {
    some_orders(3);
}
