//! What a program's vertex shader writes to buffers as it is drawn with (transform feedback,
//! WebGL 2's; Blink's `WebGLTransformFeedback`). Whether that goes on is known here, as in
//! Blink: what a page may bind, use and link meanwhile is less, and what is bound is kept
//! here.

use std::cell::Cell;
use std::collections::HashMap;

use protocol::webgl::{ActiveInfo, Data, MAX_VARYINGS, ProgramId, TransformFeedbackId};

use crate::object::{Buffer, Object, Program};
use crate::{Command, Context, Parameter, gl};

/// A `WebGLTransformFeedback`, but for its buffers, which are its owner's to keep.
pub struct TransformFeedback {
    object: Object,
    was_bound: Cell<bool>,
}

impl TransformFeedback {
    fn id(&self) -> TransformFeedbackId {
        TransformFeedbackId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

/// Which of a context's transform feedbacks is bound, and which began and didn't end. None is
/// the context's own.
#[derive(Default)]
pub(crate) struct Writing {
    bound: Option<TransformFeedbackId>,
    begun: HashMap<Option<TransformFeedbackId>, Begun>,
}

struct Begun {
    program: ProgramId,
    is_paused: bool,
}

impl Writing {
    /// Whether what is drawn is written, too.
    fn is_on(&self) -> bool {
        let bound = self.begun.get(&self.bound);
        bound.is_some_and(|begun| !begun.is_paused)
    }

    /// Whether one that didn't end writes what `program` gives it.
    fn has_program(&self, program: ProgramId) -> bool {
        self.begun.values().any(|begun| begun.program == program)
    }

    pub(crate) fn parameter(&self, name: u32) -> Option<Parameter> {
        let begun = self.begun.get(&self.bound);
        Some(Parameter::Bool(match name {
            gl::TRANSFORM_FEEDBACK_ACTIVE => begun.is_some(),
            gl::TRANSFORM_FEEDBACK_PAUSED => begun.is_some_and(|begun| begun.is_paused),
            _ => return None,
        }))
    }
}

impl Context {
    /// `createTransformFeedback`.
    pub fn create_transform_feedback(&mut self) -> TransformFeedback {
        let delete = |number| Command::DeleteTransformFeedback {
            feedback: TransformFeedbackId(number),
        };
        let feedback = TransformFeedback {
            object: Object::new(self, delete),
            was_bound: Cell::new(false),
        };
        self.run(&Command::CreateTransformFeedback {
            feedback: feedback.id(),
        });
        feedback
    }

    /// `deleteTransformFeedback`. Whether it is deleted now, and wasn't: the context's own is
    /// bound then, if it was.
    pub fn delete_transform_feedback(&mut self, feedback: &TransformFeedback) -> bool {
        // As wrong as one of another context, which may have the same number.
        if self.is_writing(feedback.object.number) {
            self.fail(gl::INVALID_OPERATION);
            return false;
        }
        let is_deleted = self.delete(&feedback.object);
        if is_deleted {
            self.writing.bound.take_if(|bound| *bound == feedback.id());
        }
        is_deleted
    }

    /// Whether the object `number` is a transform feedback that began and didn't end. OpenGL
    /// deletes none of these: one that the page let go of stays till the context goes.
    pub(crate) fn is_writing(&self, number: u32) -> bool {
        let feedback = Some(TransformFeedbackId(number));
        self.writing.begun.contains_key(&feedback)
    }

    /// `isTransformFeedback`: it is none before it is bound for the first time.
    pub fn is_transform_feedback(&self, feedback: &TransformFeedback) -> bool {
        self.has(&feedback.object) && feedback.was_bound.get()
    }

    /// `bindTransformFeedback`. Whether `feedback` is bound now, or the context's own if it is
    /// none.
    pub fn bind_transform_feedback(
        &mut self,
        target: u32,
        feedback: Option<&TransformFeedback>,
    ) -> bool {
        if let Some(feedback) = feedback
            && !self.may_use(&feedback.object, gl::INVALID_OPERATION)
        {
            return false;
        }
        if target != gl::TRANSFORM_FEEDBACK {
            self.fail(gl::INVALID_ENUM);
            return false;
        }
        if !self.may_change_program() {
            return false;
        }
        if let Some(feedback) = feedback {
            feedback.was_bound.set(true);
        }
        let feedback = feedback.map(TransformFeedback::id);
        self.writing.bound = feedback;
        self.run(&Command::BindTransformFeedback { feedback });
        !self.is_lost()
    }

    /// Whether the page may have another program, or another transform feedback, which is
    /// wrong while what is drawn is written.
    pub(crate) fn may_change_program(&mut self) -> bool {
        let is_on = self.writing.is_on();
        if is_on {
            self.fail(gl::INVALID_OPERATION);
        }
        !is_on
    }

    /// Whether the page may link `program`, which is wrong while what it gives is written,
    /// though that be paused.
    pub(crate) fn may_link(&mut self, program: ProgramId) -> bool {
        let is_written = self.writing.has_program(program);
        if is_written {
            self.fail(gl::INVALID_OPERATION);
        }
        !is_written
    }

    /// Whether the page may bind a buffer for the bound transform feedback to write its
    /// `index`th to, which is wrong if not.
    pub(crate) fn may_bind_for_feedback(&mut self, index: u32) -> bool {
        if !self.has_feedback_binding(index) {
            return false;
        }
        let is_begun = self.writing.begun.contains_key(&self.writing.bound);
        if is_begun {
            self.fail(gl::INVALID_OPERATION);
        }
        !is_begun
    }

    /// How many buffers a transform feedback has.
    pub fn feedback_bindings(&self) -> u32 {
        let limits = self.limits_2.as_ref();
        let count = limits.map_or(0, |its| its.max_transform_feedback_separate_attribs);
        u32::try_from(count).unwrap_or(0)
    }

    /// Whether a transform feedback has an `index`th buffer, which is wrong if not.
    pub fn has_feedback_binding(&mut self, index: u32) -> bool {
        let limits = self.limits_2.as_ref();
        self.is_below(
            index,
            limits.map(|its| its.max_transform_feedback_separate_attribs),
        )
    }

    /// `beginTransformFeedback`: what is drawn with `program`, which is in use, is written to
    /// `buffers`, each to its own.
    pub fn begin_transform_feedback(
        &mut self,
        mode: u32,
        program: Option<&Program>,
        buffers: &[Option<&Buffer>],
    ) {
        self.end_local_storage();
        if !matches!(mode, gl::POINTS | gl::LINES | gl::TRIANGLES) {
            return self.fail(gl::INVALID_ENUM);
        }
        let bound = self.writing.bound;
        let program = program.filter(|_| !self.writing.begun.contains_key(&bound));
        // ANGLE writes to no buffer in two places.
        let mut all = buffers.iter().flatten().enumerate();
        let is_twice = all.any(|(index, one)| {
            let others = buffers.iter().flatten().skip(index.saturating_add(1));
            others.into_iter().any(|other| other.id() == one.id())
        });
        match program {
            Some(program) if !is_twice && self.has_enough(program, buffers) => {
                let begun = Begun {
                    program: program.id(),
                    is_paused: false,
                };
                self.writing.begun.insert(bound, begun);
                self.run(&Command::BeginTransformFeedback { mode });
            }
            _ => self.fail(gl::INVALID_OPERATION),
        }
    }

    /// Whether there is one of `buffers` for all that `program` gives, which is something.
    fn has_enough(&mut self, program: &Program, buffers: &[Option<&Buffer>]) -> bool {
        let needed = self.linked(program, |linked| match linked.varyings_mode {
            gl::SEPARATE_ATTRIBS => linked.varyings.len(),
            _ => linked.varyings.len().min(1),
        });
        let first = buffers.get(..needed.unwrap_or(0));
        first.is_some_and(|first| !first.is_empty() && first.iter().all(Option::is_some))
    }

    /// `endTransformFeedback`. Whether that is right.
    pub(crate) fn end_transform_feedback(&mut self) -> bool {
        let was_begun = self.writing.begun.remove(&self.writing.bound).is_some();
        if !was_begun {
            self.fail(gl::INVALID_OPERATION);
        }
        was_begun
    }

    /// `pauseTransformFeedback`. Whether that is right.
    pub(crate) fn pause_transform_feedback(&mut self) -> bool {
        let is_on = self.writing.is_on();
        match self.writing.begun.get_mut(&self.writing.bound) {
            Some(begun) if is_on => begun.is_paused = true,
            _ => self.fail(gl::INVALID_OPERATION),
        }
        is_on
    }

    /// `resumeTransformFeedback`, with what it began with: `program` is in use, and `buffers`
    /// are what it writes to.
    pub fn resume_transform_feedback(
        &mut self,
        program: Option<&Program>,
        buffers: &[Option<&Buffer>],
    ) {
        let begun = self.writing.begun.get(&self.writing.bound);
        let its = begun.filter(|begun| begun.is_paused);
        let its = its.map(|begun| begun.program);
        let program = program.filter(|program| its == Some(program.id()));
        // A buffer may have been deleted since.
        if program.is_none_or(|program| !self.has_enough(program, buffers)) {
            return self.fail(gl::INVALID_OPERATION);
        }
        if let Some(begun) = self.writing.begun.get_mut(&self.writing.bound) {
            begun.is_paused = false;
        }
        self.run(&Command::ResumeTransformFeedback);
    }

    /// `transformFeedbackVaryings`, from when `program` is linked next.
    pub fn transform_feedback_varyings(&mut self, program: &Program, names: &[String], mode: u32) {
        if !self.may_use_program(program) {
            return;
        }
        let limits = self.limits_2.as_ref();
        let most = limits.map_or(0, |its| its.max_transform_feedback_separate_attribs);
        let is_too_many = i32::try_from(names.len()).is_ok_and(|len| len > most);
        match mode {
            gl::INTERLEAVED_ATTRIBS => {}
            gl::SEPARATE_ATTRIBS if !is_too_many => {}
            gl::SEPARATE_ATTRIBS => return self.fail(gl::INVALID_VALUE),
            _ => return self.fail(gl::INVALID_ENUM),
        }
        // A name ends where OpenGL's do. With more than any program can have it can't be
        // linked, whatever the others are.
        let mut all = Vec::new();
        for name in names.iter().take(MAX_VARYINGS.saturating_add(1)) {
            let name = name.split('\0').next().unwrap_or_default();
            all.extend_from_slice(name.as_bytes());
            all.push(0);
        }
        self.run(&Command::TransformFeedbackVaryings {
            program: program.id(),
            names: Data(&all),
            mode,
        });
    }

    /// `getTransformFeedbackVarying`.
    pub fn transform_feedback_varying(
        &mut self,
        program: &Program,
        index: u32,
    ) -> Option<ActiveInfo> {
        if !self.linked(program, |linked| linked.is_ok)? {
            self.fail(gl::INVALID_OPERATION);
            return None;
        }
        self.active(program, index, |linked| &linked.varyings)
    }
}
