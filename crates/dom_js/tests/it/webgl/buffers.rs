//! Of WebGL 2's buffers: parts of arrays that they are filled from and read to, where they
//! are bound, and the uniforms that are read from them.

use super::*;

/// The page's arrays, of bytes that are 0, 1, 2 and so on.
const ARRAYS: &str = "var bytes = Uint8Array.from({ length: 16 }, (_, at) => at);
     var memory = new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true });
     var shared = new Uint8Array(memory.buffer); shared.set(bytes);
     var gone = () => {
         const its = bytes.slice(); structuredClone(its, { transfer: [its.buffer] }); return its;
     }; 0";

#[test]
fn a_buffer_is_filled_from_a_part_of_an_array() {
    let mut page = Page::with_context_2();
    page.eval(ARRAYS);
    // In numbers of the array's, of which a view of nothing in particular has bytes.
    for (array, part, wanted) in [
        ("bytes", "14", "14, 15"),
        ("bytes", "3, 2", "3, 4"),
        ("bytes", "14, 0", "14, 15"),
        ("bytes", "14, undefined", "14, 15"),
        ("bytes", "16", ""),
        ("bytes.subarray(4, 8)", "1, 2", "5, 6"),
        ("new Uint16Array(bytes.buffer)", "7", "14, 15"),
        ("new Uint16Array(bytes.buffer)", "1, 1", "2, 3"),
        ("new Float32Array(bytes.buffer)", "3, 1", "12, 13, 14, 15"),
        ("new DataView(bytes.buffer)", "5, 2", "5, 6"),
        ("new DataView(bytes.buffer, 4, 4)", "3", "7"),
        ("shared", "3, 2", "3, 4"),
        ("new Uint16Array(shared.buffer, 2, 4)", "1, 1", "4, 5"),
        // V8 has a small one on its own heap.
        ("new Int8Array([7, 8, 9])", "1, 1", "8"),
        ("new Uint32Array(0)", "0", ""),
        ("gone()", "0", ""),
    ] {
        page.does(
            &format!("gl.bufferData(1, {array}, 2, {part})"),
            "undefined",
            &[&format!("BufferDataFrom [{wanted}]")],
        );
        page.does(
            &format!("gl.bufferSubData(1, 4, {array}, {part})"),
            "undefined",
            &[&format!("BufferSubData 4 [{wanted}]")],
        );
    }
    for (array, part) in [
        ("bytes", "17"),
        ("bytes", "16, 1"),
        ("bytes", "0, 17"),
        ("bytes", "-1"),
        ("bytes", "0, -1"),
        ("new Uint16Array(bytes.buffer)", "9"),
        ("new Uint16Array(shared.buffer, 2, 4)", "1, 4"),
        ("new Uint32Array(0)", "1"),
        ("gone()", "1"),
    ] {
        for call in ["bufferData(1, @, 2, ", "bufferSubData(1, 4, @, "] {
            let call = call.replace('@', array);
            page.does(&format!("gl.{call}{part}); gl.getError()"), "1281", &[]);
        }
    }
    // Nothing but a view has parts, and WebGL 1 none.
    for wrong in [
        "bufferData(1, 4, 2, 0)",
        "bufferData(1, null, 2, 0)",
        "bufferData(1, bytes.buffer, 2, 0)",
        "bufferSubData(1, 4, bytes.buffer, 0)",
        "bufferSubData(1, 4)",
    ] {
        let said = page.eval(&format!("gl.{wrong}"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
    page.does(
        "gl.bufferData(1, bytes.subarray(3, 5), 2); gl.bufferData(1, 7, 2);
         gl.bufferData(1, null, 2); gl.bufferSubData(1, 4, bytes.buffer.slice(14)); gl.getError()",
        "1281",
        &[
            "BufferDataFrom [3, 4]",
            "BufferData { target: 1, size: 7, usage: 2 }",
            "BufferSubData 4 [14, 15]",
        ],
    );
    page.does(
        "canvas().getContext('webgl').bufferData(1, bytes.subarray(3, 5), 2, 1)",
        "undefined",
        &["BufferDataFrom [3, 4]"],
    );
}

/// What a page's own conversions do to the array is done before it is read.
#[test]
fn an_array_is_read_once_all_arguments_are_there() {
    let mut page = Page::with_context_2();
    page.eval(ARRAYS);
    page.does(
        "gl.bufferData(1, bytes, 2, { valueOf() { bytes[3] = 77; return 2; } }, 2)",
        "undefined",
        &["BufferDataFrom [2, 77]"],
    );
    page.does(
        "gl.bindBuffer(gl.UNIFORM_BUFFER, gl.createBuffer());
         var take = { valueOf() { structuredClone(bytes, { transfer: [bytes.buffer] }); return 1; } };
         gl.getBufferSubData(gl.UNIFORM_BUFFER, 0, bytes, take); gl.getError()",
        "1281",
        &[
            "CreateBuffer { buffer: BufferId(1) }",
            "BindBuffer { target: 35345, buffer: Some(BufferId(1)) }",
        ],
    );
}

/// The GPU process has a buffer of 16 bytes, of which any that are read are 1, 2, 3 and so on.
#[test]
fn a_buffers_bytes_are_read_into_a_part_of_an_array() {
    let mut page = Page::with_context_2();
    page.eval(ARRAYS);
    page.eval(
        "gl.bindBuffer(gl.COPY_READ_BUFFER, gl.createBuffer());
         var read = (array, from, ...part) => {
             const result = gl.getBufferSubData(gl.COPY_READ_BUFFER, from, array, ...part);
             return `${result} ${gl.getError()} ${array}`;
         };
         var nines = kind => new kind(new ArrayBuffer(8)).fill(9); 0",
    );
    let asked = |offset: i64, bytes: u32| {
        format!("BytesOf {{ target: 36662, offset: {offset}, bytes: {bytes} }}")
    };
    for (call, wanted, told) in [
        ("nines(Uint8Array), 8", "1,2,3,4,5,6,7,8", (8, 8)),
        ("nines(Uint8Array), 0, 6", "9,9,9,9,9,9,1,2", (0, 2)),
        ("nines(Uint8Array), 3, 1, 2", "9,1,2,9,9,9,9,9", (3, 2)),
        ("nines(Uint16Array), 3, 1, 2", "9,513,1027,9", (3, 4)),
        ("new Uint8Array([9, 9, 9]), 0, 1, 1", "9,1,9", (0, 1)),
        ("shared.subarray(3, 6), 0, 1", "3,1,2", (0, 2)),
    ] {
        let asked = asked(told.0, told.1);
        let wanted = format!("undefined 0 {wanted}");
        page.does(&format!("read({call})"), &wanted, &[&asked]);
    }
    page.does(
        "var its = bytes.slice(); gl.getBufferSubData(gl.COPY_READ_BUFFER, 0, new DataView(its.buffer, 4, 4), 1, 2);
         its.join()",
        "0,1,2,3,4,1,2,7,8,9,10,11,12,13,14,15",
        &[&asked(0, 2)],
    );
    let nines = "9,9,9,9,9,9,9,9";
    for (call, error, told) in [
        ("nines(Uint8Array), 9", 0, Some((9, 8))),
        ("nines(Uint8Array), 99, 8", 0, None),
        ("nines(Uint8Array), -1", 1281, None),
        ("nines(Uint8Array), 0, 9", 1281, None),
        ("nines(Uint8Array), 0, -1", 1281, None),
        ("nines(Uint8Array), 0, 1, 8", 1281, None),
    ] {
        let told: Vec<_> = told.iter().map(|(at, bytes)| asked(*at, *bytes)).collect();
        let told: Vec<_> = told.iter().map(String::as_str).collect();
        let wanted = format!("undefined {error} {nines}");
        page.does(&format!("read({call})"), &wanted, &told);
    }
    page.does(
        "gl.getBufferSubData(gl.COPY_READ_BUFFER, 0, gone()); gl.getError()",
        "0",
        &[],
    );
    page.does(
        "gl.getBufferSubData(gl.COPY_WRITE_BUFFER, 0, bytes); gl.getError()",
        "1282",
        &[],
    );
    page.does(
        "gl.getBufferSubData(1, 0, bytes); gl.getError()",
        "1280",
        &[],
    );
    for wrong in ["bytes.buffer", "null", "[1]"] {
        let said = page.eval(&format!("read({wrong}, 0)"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
}

const BOUND: [(&str, &str); 8] = [
    ("ARRAY_BUFFER", "ARRAY_BUFFER_BINDING"),
    ("COPY_READ_BUFFER", "COPY_READ_BUFFER_BINDING"),
    ("COPY_WRITE_BUFFER", "COPY_WRITE_BUFFER_BINDING"),
    ("PIXEL_PACK_BUFFER", "PIXEL_PACK_BUFFER_BINDING"),
    ("PIXEL_UNPACK_BUFFER", "PIXEL_UNPACK_BUFFER_BINDING"),
    (
        "TRANSFORM_FEEDBACK_BUFFER",
        "TRANSFORM_FEEDBACK_BUFFER_BINDING",
    ),
    ("UNIFORM_BUFFER", "UNIFORM_BUFFER_BINDING"),
    ("ELEMENT_ARRAY_BUFFER", "ELEMENT_ARRAY_BUFFER_BINDING"),
];

/// Each target has its own, and is known by its own name; all are gone with the context.
#[test]
fn what_is_bound_to_each_target() {
    let mut page = Page::with_context_2();
    let names: Vec<_> = BOUND.iter().map(|(_, name)| *name).collect();
    page.eval(&format!(
        "var names = {names:?}, one = gl.createBuffer(), indices = gl.createBuffer();
         var bound = () => names.filter(name => gl.getParameter(gl[name]) !== null).join();
         gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, indices);
         gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, null); 0"
    ));
    for (target, name) in BOUND {
        let buffer = if target == "ELEMENT_ARRAY_BUFFER" {
            "indices"
        } else {
            "one"
        };
        page.eval(&format!("gl.bindBuffer(gl.{target}, {buffer})"));
        page.does("bound()", name, &[]);
        page.does(
            &format!("gl.getParameter(gl.{name}) === {buffer}"),
            "true",
            &[],
        );
        page.eval(&format!("gl.bindBuffer(gl.{target}, null)"));
        page.does("bound()", "", &[]);
    }
    let bind_all = "names.slice(0, 7).forEach((_, at) => gl.bindBuffer(gl[targets[at]], one));
         gl.bindBufferBase(gl.UNIFORM_BUFFER, 3, one); 0";
    let targets: Vec<_> = BOUND.iter().map(|(target, _)| *target).collect();
    page.eval(&format!("var targets = {targets:?}; {bind_all}"));
    page.does("bound()", &names[..7].join(","), &[]);
    page.eval("gl.deleteBuffer(one)");
    page.does("bound()", "", &[]);
    page.does(
        "[gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 3), gl.getError()].join()",
        ",0",
        &[],
    );
    // One of another context isn't told either.
    page.eval(&format!("one = gl.createBuffer(); {bind_all}"));
    page.does("bound()", &names[..7].join(","), &[]);
    page.does(
        "var x = gl.getExtension('WEBGL_lose_context'); x.loseContext(); bound()",
        "",
        &[],
    );
    page.does(
        "[gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 3), gl.getError(), gl.getError(),
          gl.getUniformIndices(gl.createProgram(), []), gl.isContextLost()].join()",
        ",37442,0,,true",
        &[],
    );
    // WebGL 1 has the first and the last.
    page.does(
        "gl = canvas().getContext('webgl');
         [bound(), gl.getParameter(0x8A28), gl.getError(), gl.getParameter(0x8F36), gl.getError()].join()",
        ",,1280,,1280",
        &[],
    );
}

/// Of the numbers that there are, each has one, and the last that is bound is what
/// `bindBuffer` would have bound.
#[test]
fn the_buffers_that_uniforms_are_read_from() {
    let mut page = Page::with_context_2();
    page.eval(
        "var one = gl.createBuffer(), other = gl.createBuffer();
         var who = buffer => buffer === one ? 'one' : buffer === other ? 'other' : buffer;
         var bound = () => [0, 1, 23].map(at => who(gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, at)))
             .concat(who(gl.getParameter(gl.UNIFORM_BUFFER_BINDING))).join(); 0",
    );
    page.does(
        "gl.bindBufferBase(gl.UNIFORM_BUFFER, 23, one)",
        "undefined",
        &["BindBufferBase { target: 35345, index: 23, buffer: Some(BufferId(1)) }"],
    );
    page.does("bound()", ",,one,one", &[]);
    page.does(
        "gl.bindBufferRange(gl.UNIFORM_BUFFER, 1, other, 256, 4)",
        "undefined",
        &[
            "BindBufferRange { target: 35345, index: 1, buffer: Some(BufferId(2)), offset: 256, size: 4 }",
        ],
    );
    page.does("bound()", ",other,one,other", &[]);
    page.eval("gl.bindBufferBase(gl.UNIFORM_BUFFER, 1, one)");
    page.does("bound()", ",one,one,one", &[]);
    page.does(
        "gl.bindBufferRange(gl.UNIFORM_BUFFER, 1, null, 0, 0)",
        "undefined",
        &["BindBufferRange { target: 35345, index: 1, buffer: None, offset: 0, size: 0 }"],
    );
    page.does("bound()", ",,one,", &[]);
    // What is wrong changes nothing.
    page.does(
        "gl.bindBufferBase(gl.UNIFORM_BUFFER, 24, other);
         gl.bindBufferRange(gl.UNIFORM_BUFFER, 0, other, 1, 4);
         gl.bindBufferBase(gl.ARRAY_BUFFER, 0, other); [gl.getError(), gl.getError(), bound()].join()",
        "1281,1280,,,one,",
        &[],
    );
    page.does(
        "[gl.getIndexedParameter(gl.UNIFORM_BUFFER_START, 1), gl.getIndexedParameter(gl.UNIFORM_BUFFER_SIZE, 1),
          gl.getError(), gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 24), gl.getError(),
          gl.getIndexedParameter(1, 0), gl.getError()].join()",
        "-1,-1,0,,1281,,1280",
        &[],
    );
    // Whoever is bound there alone is kept, and what is deleted is there no more.
    page.eval(
        "gl.bindBufferBase(gl.UNIFORM_BUFFER, 0, gl.createBuffer());
         gl.bindBufferBase(gl.UNIFORM_BUFFER, 1, other);
         gl.bindBuffer(gl.UNIFORM_BUFFER, null);
         for (let i = 0; i < 100; i++) gl.createBuffer(); 0",
    );
    page.told();
    let mut deleted = Vec::new();
    let end = Instant::now() + std::time::Duration::from_secs(30);
    while deleted.len() < 50 && Instant::now() < end {
        page.eval("gc(); gl.isContextLost()");
        deleted.extend(page.told());
    }
    assert!(deleted.len() >= 50, "{deleted:?}");
    let kept = "DeleteBuffer { buffer: BufferId(3) }";
    assert!(!deleted.iter().any(|told| told == kept));
    page.does(
        "gl.isBuffer(gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 0))",
        "true",
        &[],
    );
    page.eval(
        "var was = gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 0);
         gl.bindBufferBase(gl.UNIFORM_BUFFER, 0, other); gl.deleteBuffer(other)",
    );
    page.does("bound()", ",,one,", &[]);
}

#[test]
fn what_a_program_tells_of_its_blocks() {
    let mut page = Page::with_context_2().and_program();
    page.eval("var tells = value => `${value?.constructor.name} ${value}`; 0");
    for (asked, told) in [
        (
            "getUniformIndices(p, ['how', 'none', 'lights'])",
            "Array 3,4294967295,0",
        ),
        ("getUniformIndices(p, new Set)", "Array "),
        (
            "getActiveUniforms(p, [3, 0], gl.UNIFORM_OFFSET)",
            "Array 16,-1",
        ),
        (
            "getActiveUniforms(p, new Uint32Array([3]), gl.UNIFORM_TYPE)",
            "Array 35685",
        ),
        (
            "getActiveUniforms(p, [3, 0], gl.UNIFORM_IS_ROW_MAJOR)",
            "Array true,false",
        ),
        ("getActiveUniforms(p, [], gl.UNIFORM_SIZE)", "Array "),
        ("getUniformBlockIndex(p, 'Turning')", "Number 0"),
        ("getUniformBlockIndex(p, 'Turn')", "Number 4294967295"),
        ("getActiveUniformBlockName(p, 0)", "String Turning"),
        (
            "getActiveUniformBlockParameter(p, 0, gl.UNIFORM_BLOCK_DATA_SIZE)",
            "Number 80",
        ),
        (
            "getActiveUniformBlockParameter(p, 0, gl.UNIFORM_BLOCK_BINDING)",
            "Number -1",
        ),
        (
            "getActiveUniformBlockParameter(p, 0, gl.UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES)",
            "Uint32Array 3",
        ),
        (
            "getActiveUniformBlockParameter(p, 0, gl.UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER)",
            "Boolean true",
        ),
        (
            "getActiveUniformBlockParameter(p, 0, gl.UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER)",
            "Boolean false",
        ),
        (
            "getProgramParameter(p, gl.ACTIVE_UNIFORM_BLOCKS)",
            "Number 1",
        ),
    ] {
        assert_eq!(page.eval(&format!("tells(gl.{asked})")), told, "{asked}");
    }
    page.does("gl.getError()", "0", &[]);
    // They are the page's own, to do with what it wants.
    page.does(
        "var all = gl.getActiveUniforms(p, [0], gl.UNIFORM_SIZE); all.push(7);
         [all, gl.getActiveUniforms(p, [0], gl.UNIFORM_SIZE)].join(' ')",
        "3,7 3",
        &[],
    );
    page.does(
        "var all = gl.getUniformIndices(p, ['how']); all.push(7); all.join()",
        "3,7",
        &[],
    );
    for (wrong, error) in [
        ("getActiveUniforms(p, [0, 4], gl.UNIFORM_SIZE)", 1281),
        ("getActiveUniforms(p, [0], 1)", 1280),
        ("getActiveUniformBlockName(p, 1)", 1281),
        ("getActiveUniformBlockParameter(p, 0, 1)", 1280),
    ] {
        page.does(
            &format!("[gl.{wrong}, gl.getError()].join()"),
            &format!(",{error}"),
            &[],
        );
    }
    let said = page.eval("gl.getUniformIndices(p, 'how')");
    assert!(said.starts_with("!TypeError"), "{said}");
    page.does(
        "gl.uniformBlockBinding(p, 1, 2);
         gl.copyBufferSubData(gl.COPY_READ_BUFFER, gl.UNIFORM_BUFFER, 1, 2, -3)",
        "undefined",
        &[
            "UniformBlockBinding { program: ProgramId(1), block: 1, binding: 2 }",
            "CopyBufferSubData { read_target: 36662, write_target: 35345, read_offset: 1, write_offset: 2, size: -3 }",
        ],
    );
}
