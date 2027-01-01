//! What each process uses memory for, as the browser asks its child processes
//! (Chromium's `memory_instrumentation.mojom`, whose `ClientProcess` every
//! process is and whose `Coordinator` the browser has). A process's IO thread
//! hears it and has another thread look ([`base::memory_dump`]): one whose main
//! thread hangs says what the rest of it can.
//!
//! The browser asks a process again only once it has answered: an answer needs
//! no number, and one that nothing was asked for is a bad message.

use std::time::Duration;

use base::memory::{Part, Usage};
use base::memory_dump::{self, Amount, Kind, ProcessMemoryDump, Source};
use serde::{Deserialize, Serialize};

use crate::MaxWireLen;

/// Browser -> a renderer or the GPU process: say what you use memory for, in
/// `limit` or soon after.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct MemoryDumpRequest {
    pub limit: Duration,
}

impl MemoryDumpRequest {
    /// Has this process say, and `send` the answer, which is called on a thread
    /// of its own. With no such thread to be had, no answer is sent: the browser
    /// takes the process for one that doesn't respond, as it well may not.
    pub fn answer(self, send: impl FnOnce(MemoryDumpAnswer) + Send + 'static) {
        let collecting = memory_dump::collect_on_thread(self.limit, move |dump| {
            send(MemoryDumpAnswer::from(&dump))
        });
        if let Err(error) = collecting {
            tracing::warn!(%error, "no thread to say what this process uses memory for");
        }
    }
}

/// A source's [`Amount`]: in use, and held.
type WireAmount = (Option<u64>, Option<u64>);

/// A renderer or the GPU process -> browser: a [`ProcessMemoryDump`], each
/// source's amount, each kind's and each part's at its number, so there is one of each. What
/// it says is the process's word: the browser adds it up with care, and reads
/// how much the process has in all itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct MemoryDumpAnswer {
    amounts: [WireAmount; Source::ALL.len()],
    kinds: [u64; Kind::ALL.len()],
    parts: Option<[i64; Part::ALL.len()]>,
    unanswered: u32,
}

impl From<&ProcessMemoryDump> for MemoryDumpAnswer {
    fn from(dump: &ProcessMemoryDump) -> Self {
        Self {
            amounts: Source::ALL.map(|source| {
                let Amount { in_use, held } = dump.of(source);
                (in_use, held)
            }),
            kinds: Kind::ALL.map(|kind| dump.of_kind(kind)),
            parts: dump.parts.map(|parts| {
                // As wide, wherever machopo runs.
                Part::ALL.map(|part| i64::try_from(parts.of(part)).unwrap_or(i64::MAX))
            }),
            unanswered: dump.unanswered,
        }
    }
}

impl From<MemoryDumpAnswer> for ProcessMemoryDump {
    fn from(answer: MemoryDumpAnswer) -> Self {
        let mut dump = ProcessMemoryDump::default();
        dump.parts = answer.parts.map(|parts| {
            Usage::new(parts.map(|bytes| isize::try_from(bytes).unwrap_or(isize::MAX)))
        });
        dump.unanswered = answer.unanswered;
        for (source, (in_use, held)) in Source::ALL.into_iter().zip(answer.amounts) {
            dump.add(source, Amount { in_use, held });
        }
        for (kind, bytes) in Kind::ALL.into_iter().zip(answer.kinds) {
            dump.add_kind(kind, bytes);
        }
        dump
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dump_is_the_same_on_the_other_side() {
        let mut dump = ProcessMemoryDump::default();
        dump.unanswered = 3;
        let none = ProcessMemoryDump::from(MemoryDumpAnswer::from(&dump));
        assert_eq!(none, dump);
        for (number, source) in (1..).zip(Source::ALL) {
            dump.add(source, Amount::new(number, number << 40));
        }
        for (number, kind) in (1..).zip(Kind::ALL) {
            dump.add_kind(kind, number << 40);
        }
        let mut parts = [0; Part::ALL.len()];
        for (number, part) in (-3..).zip(&mut parts) {
            *part = number << 33;
        }
        dump.parts = Some(Usage::new(parts));
        let wire = MemoryDumpAnswer::from(&dump);
        let bytes = postcard::to_allocvec(&wire).unwrap();
        assert!(bytes.len() <= MemoryDumpAnswer::MAX_WIRE_LEN);
        let other = postcard::from_bytes::<MemoryDumpAnswer>(&bytes).unwrap();
        assert_eq!(ProcessMemoryDump::from(other), dump);
    }

    #[test]
    fn a_process_asked_says_what_it_has() {
        let _mapped = memory_dump::Counted::new(Kind::Messages, 12_345);
        let (send, answer) = std::sync::mpsc::channel();
        let request = MemoryDumpRequest {
            limit: Duration::from_secs(60),
        };
        request.answer(move |answer| send.send(answer).unwrap());
        let dump = ProcessMemoryDump::from(answer.recv().unwrap());
        let shared = dump.of(Source::SharedMemory).in_use.unwrap();
        assert!(shared >= 12_345, "{shared}");
        assert!(dump.of_kind(Kind::Messages) >= 12_345);
    }
}
