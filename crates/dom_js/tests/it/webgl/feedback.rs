//! Of `WebGLTransformFeedback`. (Its programs write two varyings, to a buffer each.)

use std::time::Duration;

use super::*;

/// A page with a program that writes, and two buffers.
fn page() -> Page {
    let mut page = Page::with_context_2().and_program();
    page.eval(
        "var one = gl.createBuffer(), other = gl.createBuffer();
         var who = object => object === one ? 'one' : object === other ? 'other' : object;
         var to = gl.TRANSFORM_FEEDBACK_BUFFER;
         var bound = () => [0, 1, 2, 3]
             .map(at => who(gl.getIndexedParameter(gl.TRANSFORM_FEEDBACK_BUFFER_BINDING, at)))
             .concat(who(gl.getParameter(gl.TRANSFORM_FEEDBACK_BUFFER_BINDING))).join();
         var state = () => [gl.TRANSFORM_FEEDBACK_ACTIVE, gl.TRANSFORM_FEEDBACK_PAUSED]
             .map(name => gl.getParameter(name)).join();
         0",
    );
    page
}

#[test]
fn what_is_written_and_how() {
    let mut page = page();
    page.does(
        "var f = gl.createTransformFeedback();
         [f, f instanceof WebGLObject, f instanceof WebGLTransformFeedback, gl.isTransformFeedback(f),
          gl.isTransformFeedback(null), gl.getParameter(gl.TRANSFORM_FEEDBACK_BINDING)].join()",
        "[object WebGLTransformFeedback],true,true,false,false,",
        &["CreateTransformFeedback { feedback: TransformFeedbackId(4) }"],
    );
    page.does(
        "gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, f);
         [gl.isTransformFeedback(f), gl.getParameter(gl.TRANSFORM_FEEDBACK_BINDING) === f].join()",
        "true,true",
        &["BindTransformFeedback { feedback: Some(TransformFeedbackId(4)) }"],
    );
    page.eval("gl.bindBufferBase(to, 1, other)");
    // Not without the first.
    page.does(
        "gl.beginTransformFeedback(gl.POINTS); [gl.getError(), state()].join()",
        "1282,false,false",
        &[],
    );
    page.eval("gl.bindBufferRange(to, 0, one, 4, 8)");
    page.does(
        "gl.beginTransformFeedback(gl.TRIANGLES); state()",
        "true,false",
        &["BeginTransformFeedback { mode: 4 }"],
    );
    page.does(
        "gl.useProgram(null); gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, null); gl.deleteTransformFeedback(f);
         gl.bindBufferBase(to, 0, null); gl.linkProgram(p);
         [gl.getError(), gl.getError(), bound(), gl.getParameter(gl.CURRENT_PROGRAM) === p,
          gl.getParameter(gl.TRANSFORM_FEEDBACK_BINDING) === f, gl.isTransformFeedback(f)].join()",
        "1282,0,one,other,,,one,true,true,true",
        &[],
    );
    page.does(
        "gl.pauseTransformFeedback(); state()",
        "true,true",
        &["PauseTransformFeedback"],
    );
    page.does(
        "gl.resumeTransformFeedback(); state()",
        "true,false",
        &["ResumeTransformFeedback"],
    );
    page.does(
        "gl.pauseTransformFeedback(); gl.useProgram(null); gl.resumeTransformFeedback();
         [gl.getError(), state()].join()",
        "1282,true,true",
        &["PauseTransformFeedback", "UseProgram { program: None }"],
    );
    page.does(
        "gl.endTransformFeedback(); gl.deleteTransformFeedback(null); gl.deleteTransformFeedback(f);
         [state(), gl.isTransformFeedback(f), gl.getParameter(gl.TRANSFORM_FEEDBACK_BINDING), gl.getError()].join()",
        "false,false,false,,0",
        &[
            "EndTransformFeedback",
            "DeleteTransformFeedback { feedback: TransformFeedbackId(4) }",
        ],
    );
    for wrong in [
        "bindTransformFeedback(gl.TRANSFORM_FEEDBACK, one)",
        "bindTransformFeedback(gl.TRANSFORM_FEEDBACK)",
        "transformFeedbackVaryings(p, 'moved', 1)",
        "transformFeedbackVaryings(null, [], 1)",
    ] {
        let said = page.eval(&format!("gl.{wrong}"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
}

#[test]
fn which_varyings_there_are() {
    let mut page = page();
    page.does(
        "gl.transformFeedbackVaryings(p, ['moved', 'whole'], gl.SEPARATE_ATTRIBS)",
        "undefined",
        &["ProgramId(1) writes \"moved\\0whole\\0\" 35981"],
    );
    page.does(
        "var info = gl.getTransformFeedbackVarying(p, 1);
         [info instanceof WebGLActiveInfo, info.name, info.type === gl.INT, info.size,
          gl.getTransformFeedbackVarying(p, 2), gl.getError(),
          gl.getProgramParameter(p, gl.TRANSFORM_FEEDBACK_VARYINGS),
          gl.getProgramParameter(p, gl.TRANSFORM_FEEDBACK_BUFFER_MODE) === gl.SEPARATE_ATTRIBS].join()",
        "true,whole,true,1,,1281,2,true",
        &[],
    );
}

/// Each transform feedback has its own, and the context, whose own it is without one.
#[test]
fn the_buffers_that_are_written_to() {
    let mut page = page();
    page.does(
        "gl.bindBufferBase(to, 3, one)",
        "undefined",
        &["BindBufferBase { target: 35982, index: 3, buffer: Some(BufferId(2)) }"],
    );
    page.does(
        "[bound(), gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 3), gl.getParameter(gl.UNIFORM_BUFFER_BINDING)].join()",
        ",,,one,one,,",
        &[],
    );
    page.eval(
        "var f = gl.createTransformFeedback(); gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, f); 0",
    );
    // What `bindBuffer` binds is the context's.
    page.does("bound()", ",,,,one", &[]);
    page.does(
        "gl.bindBufferRange(to, 0, one, 4, 8); gl.bindBufferRange(to, 1, other, 0, 4)",
        "undefined",
        &[
            "BindBufferRange { target: 35982, index: 0, buffer: Some(BufferId(2)), offset: 4, size: 8 }",
            "BindBufferRange { target: 35982, index: 1, buffer: Some(BufferId(3)), offset: 0, size: 4 }",
        ],
    );
    page.does("bound()", "one,other,,,other", &[]);
    page.does(
        "[gl.getIndexedParameter(gl.TRANSFORM_FEEDBACK_BUFFER_SIZE, 1), gl.getError(),
          gl.getIndexedParameter(gl.TRANSFORM_FEEDBACK_BUFFER_BINDING, 4), gl.getError()].join()",
        "-1,0,,1281",
        &[],
    );
    page.eval("gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, null)");
    page.does("bound()", ",,,one,other", &[]);
    // One that is deleted leaves only the transform feedback that is bound.
    page.eval("gl.deleteBuffer(one)");
    page.does("bound()", ",,,,other", &[]);
    page.eval(
        "gl.bindBufferBase(to, 2, other); gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, f)",
    );
    page.does("bound()", "one,other,,,other", &[]);
    page.eval("gl.deleteBuffer(other)");
    page.does("bound()", "one,,,,", &[]);
    page.eval("gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, null)");
    page.does("bound()", ",,other,,", &[]);
    page.eval("gl.getExtension('WEBGL_lose_context').loseContext()");
    page.does("bound()", ",,,,", &[]);
}

/// A page needn't keep what is written to, nor the transform feedback that has it.
#[test]
fn transform_feedbacks_keep_what_they_have() {
    let mut page = Page::with_context_2();
    page.eval(
        "(() => {
             const to = gl.TRANSFORM_FEEDBACK_BUFFER;
             gl.bindBufferBase(to, 0, gl.createBuffer());
             gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, gl.createTransformFeedback());
             gl.bindBufferBase(to, 1, gl.createBuffer());
             gl.bindBuffer(to, null);
             for (let i = 0; i < 100; i++) gl.createTransformFeedback();
         })(); 0",
    );
    page.told();
    let mut deleted = Vec::new();
    // A GC may free what it found on a thread of its own, after it.
    let end = Instant::now() + Duration::from_secs(30);
    while deleted.len() < 50 && Instant::now() < end {
        page.eval("gc(); gl.isContextLost()");
        deleted.extend(page.told());
    }
    assert!(deleted.len() >= 50, "{deleted:?}");
    for number in 1..=3 {
        for one in ["TransformFeedbackId", "BufferId"] {
            let one = format!("{one}({number}) }}");
            assert!(!deleted.iter().any(|told| told.ends_with(&one)), "{one}");
        }
    }
}
