//! What an isolate's heaps have, its JS's and the embedder's, for the
//! process's memory dumps (`base::memory_dump`; gin's
//! `V8IsolateMemoryDumpProvider`). Only the isolate's thread may look at
//! them, so whoever asks leaves the question, and the thread answers at the
//! first of two: script it runs is interrupted (`Isolate::RequestInterrupt`,
//! as the inspector's messages do), or it is woken for V8's platform tasks
//! and comes to them. One in neither, as in a long layout, answers after,
//! which is most likely too late.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base::memory_dump::{self, Amount, Answer, MemoryDumpProvider, Registration, Source};

use crate::PlatformTaskPriority;
use crate::unified_heap::EmbedderHeapState;

/// The questions left for an isolate, which its thread and those who ask
/// share (an `Arc`: one may ask as the isolate goes); none any more once it
/// has gone.
struct Asked(Mutex<Option<Vec<Answer>>>);

impl Asked {
    fn questions(&self) -> MutexGuard<'_, Option<Vec<Answer>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self) -> Vec<Answer> {
        self.questions()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }
}

/// An isolate, to whoever asks.
struct Provider {
    isolate: v8::IsolateHandle,
    /// Its key among the platform's tasks.
    key: usize,
    asked: Arc<Asked>,
}

impl MemoryDumpProvider for Provider {
    fn on_memory_dump(&self, answer: Answer) {
        match &mut *self.asked.questions() {
            Some(questions) => questions.push(answer),
            None => return,
        }
        self.isolate
            .request_interrupt(interrupted, std::ptr::null_mut());
        crate::platform_tasks::wake(self.key, PlatformTaskPriority::Normal);
    }
}

/// An isolate's part in the process's memory dumps, until it is dropped.
pub(crate) struct MemoryDumps {
    asked: Arc<Asked>,
    #[cfg(test)]
    provider: Arc<dyn MemoryDumpProvider>,
    _registration: Registration,
}

impl MemoryDumps {
    /// Of `isolate`, whose platform tasks are those of `key`.
    pub(crate) fn new(isolate: &mut v8::Isolate, key: usize) -> Self {
        let asked = Arc::new(Asked(Mutex::new(Some(Vec::new()))));
        isolate.set_slot(asked.clone());
        let provider: Arc<dyn MemoryDumpProvider> = Arc::new(Provider {
            isolate: isolate.thread_safe_handle(),
            key,
            asked: asked.clone(),
        });
        Self {
            asked,
            #[cfg(test)]
            provider: provider.clone(),
            _registration: memory_dump::register(provider),
        }
    }

    /// Answers whoever asked. On the isolate's thread, out of script.
    pub(crate) fn answer(&self, isolate: &mut v8::Isolate) {
        answer(isolate, &self.asked);
    }
}

impl Drop for MemoryDumps {
    fn drop(&mut self) {
        *self.asked.questions() = None;
    }
}

/// How an isolate's embedder's heap is asked, by the isolate (a slot).
struct EmbedderMemory(fn(&mut v8::Isolate) -> Option<Amount>);

/// `isolate`'s state, a `T`, says from now on what its embedder's heap has.
pub(crate) fn set_embedder_heap<T: EmbedderHeapState>(isolate: &mut v8::Isolate) {
    isolate.set_slot(EmbedderMemory(|isolate| {
        crate::isolate_state_mut::<T>(isolate).map(|state| state.memory())
    }));
}

fn answer(isolate: &mut v8::Isolate, asked: &Asked) {
    let answers = asked.take();
    if answers.is_empty() {
        return;
    }
    let statistics = isolate.get_heap_statistics();
    let v8 = Amount::new(
        statistics.used_heap_size() as u64,
        // Of what it has committed, what it wrote at some time: the rest
        // isn't memory yet.
        statistics.total_physical_size() as u64,
    );
    let embedder = isolate
        .get_slot::<EmbedderMemory>()
        .map(|EmbedderMemory(ask)| *ask)
        .and_then(|ask| ask(isolate))
        .unwrap_or_default();
    for answer in answers {
        answer.give(&[(Source::V8, v8), (Source::DomHeap, embedder)]);
    }
}

/// V8's interrupt: whoever asked is answered, if the thread hasn't come to
/// it otherwise.
unsafe extern "C" fn interrupted(isolate: v8::UnsafeRawIsolatePtr, _: *mut c_void) {
    // SAFETY: V8 calls it on the isolate's thread, at a safe point of
    // script it runs, with the isolate it was requested of: alive.
    let mut isolate = unsafe { v8::Isolate::from_raw_isolate_ptr(isolate) };
    let asked = isolate.get_slot::<Arc<Asked>>().cloned();
    if let Some(asked) = asked {
        answer(&mut isolate, &asked);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use base::memory_dump::{ProcessMemoryDump, ask};

    use super::*;
    use crate::V8PerIsolateData;

    const LONG: Duration = Duration::from_secs(60);

    /// The isolate alone, as others' tests have theirs, asked on a thread of
    /// its own.
    fn asking(
        data: &V8PerIsolateData,
        limit: Duration,
    ) -> std::thread::JoinHandle<ProcessMemoryDump> {
        let provider = data.memory_dumps.provider.clone();
        std::thread::spawn(move || ask(&[provider], limit))
    }

    #[track_caller]
    fn check(dump: &ProcessMemoryDump) {
        assert_eq!(dump.unanswered, 0);
        let v8 = dump.of(Source::V8);
        let (in_use, held) = (v8.in_use.unwrap(), v8.held.unwrap());
        assert!(in_use > 0 && in_use < held, "{v8:?}");
    }

    /// An embedder whose heap has what it is told.
    struct Embedder(Amount);

    impl EmbedderHeapState for Embedder {
        fn start(&mut self, _: Arc<dyn elise::JsEdgeSink>) -> Option<elise::WrapperMarker> {
            None
        }
        fn advance(&mut self, _: Duration, _: bool) -> bool {
            true
        }
        fn end(&mut self) -> usize {
            0
        }
        fn memory(&mut self) -> Amount {
            self.0
        }
    }

    /// An idle thread is woken for it, and its embedder is asked too.
    #[test]
    fn an_isolate_with_nothing_to_do_answers() {
        let mut data = V8PerIsolateData::new();
        let embedder = Amount::new(30, 70);
        crate::set_isolate_state_with_embedder_heap(data.isolate(), Embedder(embedder));
        let (wake, woken) = mpsc::channel();
        let wake = Mutex::new(wake);
        data.set_platform_task_waker(Arc::new(move |_, _| {
            wake.lock().unwrap().send(()).unwrap();
        }));
        let asking = asking(&data, LONG);
        while !asking.is_finished() {
            if woken.recv_timeout(Duration::from_millis(10)).is_ok() {
                data.pump_platform_tasks(PlatformTaskPriority::Normal);
            }
        }
        let dump = asking.join().unwrap();
        check(&dump);
        assert_eq!(dump.of(Source::DomHeap), embedder);
    }

    /// Script that goes on is interrupted for it: this one ends only once it
    /// was.
    #[test]
    fn script_is_interrupted_for_it() {
        struct Answered(Arc<AtomicBool>);
        fn answered(
            scope: &mut v8::PinScope<'_, '_>,
            _: v8::FunctionCallbackArguments<'_>,
            mut rv: v8::ReturnValue<'_>,
        ) {
            let Answered(answered) = scope.get_slot().unwrap();
            rv.set_bool(answered.load(Ordering::SeqCst));
        }
        let mut data = V8PerIsolateData::new();
        let was_answered = Arc::new(AtomicBool::new(false));
        data.isolate().set_slot(Answered(was_answered.clone()));
        let asking = asking(&data, LONG);
        let asking = std::thread::spawn(move || {
            let dump = asking.join().unwrap();
            was_answered.store(true, Ordering::SeqCst);
            dump
        });
        {
            v8::scope!(let scope, data.isolate());
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let name = v8::String::new(scope, "answered").unwrap();
            let function = v8::Function::new(scope, answered).unwrap();
            context
                .global(scope)
                .set(scope, name.into(), function.into());
            let source = v8::String::new(scope, "while (!answered()) {}").unwrap();
            let script = v8::Script::compile(scope, source, None).unwrap();
            script.run(scope).unwrap();
        }
        check(&asking.join().unwrap());
    }

    /// One that does neither is late, and its isolate may go meanwhile.
    #[test]
    fn a_thread_that_is_busy_is_late() {
        let data = V8PerIsolateData::new();
        let provider = data.memory_dumps.provider.clone();
        let provider = std::slice::from_ref(&provider);
        assert_eq!(ask(provider, Duration::ZERO).unanswered, 1);
        drop(data);
        // Nobody is left to answer: it isn't waited for.
        let dump = ask(provider, LONG);
        assert_eq!(
            (dump.unanswered, dump.of(Source::V8)),
            (0, Amount::default())
        );
    }
}
