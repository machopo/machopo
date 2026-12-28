//! What the GPU tells of what it did, once it has: queries and fences (WebGL 2's; Blink's
//! `WebGLQuery` and `WebGLFenceSync`). A page asks for them task after task, and is told
//! nothing new while one goes on: so the GPU process is asked in one once at most, for all
//! that the page awaits.

use std::cell::Cell;
use std::collections::BTreeMap;

use protocol::BoundedVec;
use protocol::webgl::{Awaited, MAX_AWAITED, QueryId, SyncId};

use crate::object::Object;
use crate::{Answer, Command, Context, Parameter, Question, gl};

/// A `WebGLQuery`.
pub struct Query {
    object: Object,
    /// What it counts, from when it is first begun on.
    target: Cell<Option<u32>>,
    is_active: Cell<bool>,
}

/// A `WebGLSync`: a fence, as there is no other.
pub struct FenceSync {
    object: Object,
}

/// What there is one query at a time for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counted {
    /// Whether any was drawn, exactly or about.
    Samples,
    /// How many were written by transform feedback.
    Primitives,
}

impl Counted {
    pub fn of(target: u32) -> Option<Self> {
        match target {
            gl::ANY_SAMPLES_PASSED | gl::ANY_SAMPLES_PASSED_CONSERVATIVE => Some(Self::Samples),
            gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN => Some(Self::Primitives),
            _ => None,
        }
    }
}

/// What a page awaits, by its objects' numbers, and what came of it.
#[derive(Default)]
pub(crate) struct Waiting {
    all: BTreeMap<u32, One>,
    /// Which of the page's tasks goes on.
    task: u32,
}

struct One {
    which: Awaited,
    /// The last task in which it isn't asked for: it had its end in that, or was.
    not_in: u32,
    /// What came of it.
    done: Option<u32>,
}

impl Waiting {
    fn begin(&mut self, number: u32, which: Awaited) {
        let one = One {
            which,
            not_in: self.task,
            done: None,
        };
        self.all.insert(number, one);
    }

    pub(crate) fn forget(&mut self, number: u32) {
        self.all.remove(&number);
    }

    pub(crate) fn end_task(&mut self) {
        // What waited for as many tasks as there are numbers does for one more.
        self.task = self.task.wrapping_add(1);
    }

    fn is_known(&self, number: u32) -> bool {
        self.all.get(&number).is_some_and(|one| one.done.is_some())
    }

    /// Whether there may be news of `number`.
    fn is_due(&self, number: u32) -> bool {
        self.due(number).next().is_some()
    }

    /// All that there may be news of, if there may be of `number`: that first.
    fn due(&self, number: u32) -> impl Iterator<Item = Awaited> {
        let is_due = |one: &&One| one.done.is_none() && one.not_in != self.task;
        let first = self.all.get(&number).filter(is_due);
        let others = self.all.iter().filter(move |(other, _)| **other != number);
        let others = first.map(|_| others.map(|(_, one)| one).filter(is_due));
        first
            .into_iter()
            .chain(others.into_iter().flatten())
            .map(|one| one.which)
    }

    fn told(&mut self, which: Awaited, done: Option<u32>) {
        let (Awaited::Query(QueryId(number)) | Awaited::Fence(SyncId(number))) = which;
        if let Some(one) = self.all.get_mut(&number) {
            one.not_in = self.task;
            one.done = done;
        }
    }
}

impl Context {
    /// What came of `object`, if the GPU was done with it by the last task's end.
    fn done(&mut self, object: &Object) -> Option<u32> {
        if self.awaited.is_due(object.number) {
            // What the page let go of is forgotten as this is sent, and isn't there to be
            // asked for after it: a GC may find more of that at any time.
            self.send();
            let due = self.awaited.due(object.number).take(MAX_AWAITED);
            let due: Vec<Awaited> = due.collect();
            let done = self.wait_for(|gpu| {
                let all = BoundedVec::try_new(due.clone()).ok()?;
                match gpu.ask(Question::Done(all))? {
                    Answer::Done(done) => Some(done),
                    _ => None,
                }
            })?;
            for (which, done) in due.into_iter().zip(done.iter()) {
                self.awaited.told(which, *done);
            }
        }
        self.awaited.all.get(&object.number)?.done
    }

    /// `createQuery`.
    pub fn create_query(&mut self) -> Query {
        let delete = |number| Command::DeleteQuery {
            query: QueryId(number),
        };
        let query = Query {
            object: Object::new(self, delete),
            target: Cell::new(None),
            is_active: Cell::new(false),
        };
        self.run(&Command::CreateQuery { query: query.id() });
        query
    }

    /// `deleteQuery`. Whether it is deleted now, and wasn't: it counts no more.
    pub fn delete_query(&mut self, query: &Query) -> bool {
        if self.has(&query.object) && query.is_active.replace(false) {
            // OpenGL has it count on, for nobody.
            let target = query.target.get().unwrap_or_default();
            self.run(&Command::EndQuery { target });
        }
        self.delete(&query.object)
    }

    /// `isQuery`: it is none before it is begun for the first time.
    pub fn is_query(&self, query: &Query) -> bool {
        self.has(&query.object) && query.target.get().is_some()
    }

    /// `beginQuery`, where `current` is what counts already of what `target` counts. Whether
    /// `query` does now.
    pub fn begin_query(&mut self, target: u32, query: &Query, current: Option<&Query>) -> bool {
        if !self.may_use(&query.object, gl::INVALID_OPERATION) {
            return false;
        }
        let is_of_another = query.target.get().is_some_and(|its| its != target);
        let error = if is_of_another || current.is_some() {
            gl::INVALID_OPERATION
        } else if Counted::of(target).is_none() {
            gl::INVALID_ENUM
        } else {
            query.target.set(Some(target));
            query.is_active.set(true);
            // It counts from the beginning again.
            self.awaited.forget(query.object.number);
            let query = query.id();
            self.run(&Command::BeginQuery { target, query });
            return true;
        };
        self.fail(error);
        false
    }

    /// `endQuery`, where `current` is what counts of what `target` counts. Whether none does
    /// any more.
    pub fn end_query(&mut self, target: u32, current: Option<&Query>) -> bool {
        if self.is_lost() {
            return false;
        }
        if Counted::of(target).is_none() {
            self.fail(gl::INVALID_ENUM);
            return false;
        }
        let Some(query) = current.filter(|query| query.target.get() == Some(target)) else {
            self.fail(gl::INVALID_OPERATION);
            return false;
        };
        query.is_active.set(false);
        self.run(&Command::EndQuery { target });
        let awaited = Awaited::Query(query.id());
        self.awaited.begin(query.object.number, awaited);
        true
    }

    /// `getQuery`, where `current` is what counts of what `target` counts. Whether it is
    /// that.
    pub fn is_current_query(&mut self, target: u32, name: u32, current: Option<&Query>) -> bool {
        if name != gl::CURRENT_QUERY || Counted::of(target).is_none() {
            self.fail(gl::INVALID_ENUM);
            return false;
        }
        !self.is_lost() && current.is_some_and(|query| query.target.get() == Some(target))
    }

    /// `getQueryParameter`.
    pub fn query_parameter(&mut self, query: &Query, name: u32) -> Parameter {
        if !self.may_use(&query.object, gl::INVALID_OPERATION) {
            return Parameter::None;
        }
        if query.target.get().is_none() || query.is_active.get() {
            self.fail(gl::INVALID_OPERATION);
            return Parameter::None;
        }
        if !matches!(name, gl::QUERY_RESULT | gl::QUERY_RESULT_AVAILABLE) {
            self.fail(gl::INVALID_ENUM);
            return Parameter::None;
        }
        let done = self.done(&query.object);
        if self.is_lost() {
            return Parameter::None;
        }
        match name {
            gl::QUERY_RESULT => Parameter::Enum(done.unwrap_or(0)),
            _ => Parameter::Bool(done.is_some()),
        }
    }

    /// `fenceSync`: one also of a context that is lost, as of the other kinds.
    pub fn fence_sync(&mut self, condition: u32, flags: u32) -> Option<FenceSync> {
        let error = if condition != gl::SYNC_GPU_COMMANDS_COMPLETE {
            gl::INVALID_ENUM
        } else if flags != 0 {
            gl::INVALID_VALUE
        } else {
            let delete = |number| Command::DeleteSync {
                fence: SyncId(number),
            };
            let sync = FenceSync {
                object: Object::new(self, delete),
            };
            let (number, fence) = (sync.object.number, sync.id());
            self.run(&Command::FenceSync { fence });
            self.awaited.begin(number, Awaited::Fence(fence));
            return Some(sync);
        };
        self.fail(error);
        None
    }

    /// `deleteSync`.
    pub fn delete_sync(&mut self, sync: &FenceSync) {
        self.delete(&sync.object);
    }

    /// `isSync`: it is one as soon as it is made.
    pub fn is_sync(&self, sync: &FenceSync) -> bool {
        self.has(&sync.object)
    }

    /// `clientWaitSync`, which doesn't wait: what a page may want to at most is 0
    /// (`MAX_CLIENT_WAIT_TIMEOUT_WEBGL`).
    pub fn client_wait_sync(&mut self, sync: &FenceSync, flags: u32, timeout: u64) -> u32 {
        if !self.may_use(&sync.object, gl::INVALID_OPERATION) {
            return gl::WAIT_FAILED;
        }
        let error = if timeout > 0 {
            gl::INVALID_OPERATION
        } else if !matches!(flags, 0 | gl::SYNC_FLUSH_COMMANDS_BIT) {
            gl::INVALID_VALUE
        } else {
            let was_known = self.awaited.is_known(sync.object.number);
            return match self.done(&sync.object) {
                _ if self.is_lost() => gl::WAIT_FAILED,
                None => gl::TIMEOUT_EXPIRED,
                Some(_) if was_known => gl::ALREADY_SIGNALED,
                Some(_) => gl::CONDITION_SATISFIED,
            };
        };
        self.fail(error);
        gl::WAIT_FAILED
    }

    /// `waitSync`: the GPU does what comes after a fence later than what came before anyway.
    pub fn wait_sync(&mut self, sync: &FenceSync, flags: u32, timeout: i64) {
        // `TIMEOUT_IGNORED`.
        let is_right = flags == 0 && timeout == -1;
        if self.may_use(&sync.object, gl::INVALID_OPERATION) && !is_right {
            self.fail(gl::INVALID_VALUE);
        }
    }

    /// `getSyncParameter`.
    pub fn sync_parameter(&mut self, sync: &FenceSync, name: u32) -> Parameter {
        if !self.may_use(&sync.object, gl::INVALID_OPERATION) {
            return Parameter::None;
        }
        Parameter::Enum(match name {
            gl::OBJECT_TYPE => gl::SYNC_FENCE,
            gl::SYNC_CONDITION => gl::SYNC_GPU_COMMANDS_COMPLETE,
            gl::SYNC_FLAGS => 0,
            gl::SYNC_STATUS => match self.done(&sync.object) {
                _ if self.is_lost() => return Parameter::None,
                None => gl::UNSIGNALED,
                Some(_) => gl::SIGNALED,
            },
            _ => {
                self.fail(gl::INVALID_ENUM);
                return Parameter::None;
            }
        })
    }
}

impl Query {
    fn id(&self) -> QueryId {
        QueryId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

impl FenceSync {
    fn id(&self) -> SyncId {
        SyncId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}
