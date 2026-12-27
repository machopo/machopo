//! machopodriver: machopo's WebDriver (classic) server, as Chromium's
//! chromedriver is Chrome's. It serves WebDriver's HTTP API, and for each
//! session starts a `machopo --remote-debugging-pipe --headless`, which it
//! drives with DevTools-protocol messages (`protocol::automation`) on a
//! pipe at machopo's file descriptors 3 and 4, as Chrome's is.
//!
//! Three parts, on threads of their own:
//! - [`http`]: HTTP/1.1 (hyper, on a single-threaded tokio runtime). Each
//!   request is matched to a route of the `webdriver` crate, parsed into
//!   its command, and handed to the dispatcher; the answer comes back
//!   through a oneshot channel, so the server keeps taking requests.
//! - the dispatcher: carries out the commands one at a time ([`session`]).
//!   A command may wait (for a page to load): later ones wait their turn,
//!   as WebDriver's are serial anyway.
//! - [`machopo`]: one per session: the process, and the thread that reads its
//!   messages.

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod actions;
mod error;
mod http;
mod machopo;
mod prompts;
mod session;

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::thread::JoinHandle;

pub use error::Failure;

/// How sessions start machopo.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The `machopo` to start.
    pub binary: PathBuf,
    /// Its arguments, after `--remote-debugging-pipe --headless` (`--test-fonts`, WPT's
    /// `--host-resolver-rules`...).
    pub binary_args: Vec<String>,
}

/// A running server.
pub struct Server {
    addr: SocketAddr,
    http: JoinHandle<()>,
}

impl Server {
    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Waits until the server stops (it doesn't, but for its errors).
    pub fn join(self) {
        let _ = self.http.join();
    }
}

/// Appends `--block-loopback-port <port>` to `options.binary_args` so web pages
/// loaded inside the spawned `machopo` cannot reach this WebDriver server over
/// loopback or DNS rebinding.
fn with_blocked_driver_port(mut options: Options, port: u16) -> Options {
    if port != 0 {
        options.binary_args.push("--block-loopback-port".into());
        options.binary_args.push(port.to_string());
    }
    options
}

/// Serves WebDriver on `listener` (bound to 127.0.0.1: WebDriver drives a
/// browser, and isn't for the network).
pub fn start(listener: TcpListener, options: Options) -> std::io::Result<Server> {
    let addr = listener.local_addr()?;
    let options = with_blocked_driver_port(options, addr.port());
    let (commands, receiver) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("WebDriverDispatcher".into())
        .spawn(move || session::dispatch(receiver, options))?;
    let http = http::serve(listener, addr, commands)?;
    Ok(Server { addr, http })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn appends_block_loopback_port_for_nonzero_driver_port() {
        let opts = Options {
            binary: PathBuf::from("machopo"),
            binary_args: vec!["--test-fonts".into()],
        };
        let updated = with_blocked_driver_port(opts, 4444);
        assert_eq!(
            updated.binary_args,
            vec!["--test-fonts", "--block-loopback-port", "4444"]
        );

        let zero = with_blocked_driver_port(
            Options {
                binary: PathBuf::from("machopo"),
                binary_args: vec![],
            },
            0,
        );
        assert!(zero.binary_args.is_empty());
    }
}
