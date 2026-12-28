//! What a page tells its programs, and is told of them.

use super::*;

impl Page {
    /// One whose `p` is linked and drawn with, and whose `at` finds a uniform of it.
    pub(super) fn with_program() -> Self {
        Self::with_context().and_program()
    }

    /// The same, of the context that it has.
    pub(super) fn and_program(self) -> Self {
        let mut page = self;
        page.eval(
            "var p = gl.createProgram(); gl.linkProgram(p); gl.useProgram(p);
             var at = name => gl.getUniformLocation(p, name); 0",
        );
        page
    }
}

#[test]
fn where_uniforms_are() {
    let mut page = Page::with_program();
    page.does(
        "var one = at('lights[1]');
         [one, one instanceof WebGLUniformLocation, one instanceof WebGLObject, one === at('lights[1]'),
          at('none'), at('lights[3]'), gl.getError()].map(String).join()",
        "[object WebGLUniformLocation],true,false,false,null,null,0",
        &[],
    );
    page.does(
        "var info = gl.getActiveUniform(p, 0), of = gl.getActiveAttrib(p, 0);
         [info, info instanceof WebGLActiveInfo, info.name, info.type === gl.FLOAT_VEC4, info.size,
          of.name, of.type === gl.FLOAT_VEC2, of.size, gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS),
          gl.getError(), gl.getActiveUniform(p, 4), gl.getError(), gl.getActiveAttrib(p, 1),
          gl.getError()].map(String).join()",
        "[object WebGLActiveInfo],true,lights[0],true,3,at,true,1,4,0,null,1281,null,1281",
        &[],
    );
}

/// Each of the `uniform` functions, with its numbers one by one, in a list and in an array.
#[test]
fn uniforms_are_set_by_each_function() {
    let mut page = Page::with_program();
    let ways = [
        ("f", "Float", "Float32Array", "0.5, -2, 3, 4", "0.5 -2 3 4"),
        (
            "i",
            "Int",
            "Int32Array",
            "7.9, -2, 3, 2 ** 32 + 4",
            "7 -2 3 4",
        ),
    ];
    for (letter, kind, array, numbers, told) in ways {
        let first =
            |all: &str, by: &str, count| all.split(by).take(count).collect::<Vec<_>>().join(by);
        for count in 1..=4 {
            let numbers = first(numbers, ", ", count);
            let told = format!("{kind}{count} at 1: {}", first(told, " ", count));
            let name = format!("gl.uniform{count}{letter}");
            page.does(
                &format!(
                    "{name}(at('lights[1]'), {numbers}); {name}v(at('lights[1]'), [{numbers}]);
                     {name}v(at('lights[1]'), new {array}([{numbers}]))"
                ),
                "undefined",
                &[told.as_str(); 3],
            );
            // Two of them, and what is no whole number of them.
            let two = format!("{name}v(at('lights[1]'), [{numbers}, {numbers}])");
            page.eval(&two);
            let sent = page.told();
            assert_eq!(sent.len(), 1, "{two}");
            assert_eq!(sent[0].split(' ').count(), 3 + 2 * count, "{two}");
            if count > 1 {
                let wrong = format!("{name}v(at('lights[1]'), [{numbers}, 1]); gl.getError()");
                page.does(&wrong, "1281", &[]);
            }
        }
    }
    for side in 2..=4 {
        let all: Vec<_> = (0..side * side)
            .map(|number: i32| number.to_string())
            .collect();
        let told = format!("Matrix{side} at 5: {}", all.join(" "));
        let name = format!("gl.uniformMatrix{side}fv");
        page.does(
            &format!(
                "{name}(at('turn'), false, [{0}]); {name}(at('turn'), 0, new Float32Array([{0}]));
                 {name}(at('turn'), true, [{0}]); gl.getError()",
                all.join(",")
            ),
            "1281",
            &[told.as_str(); 2],
        );
    }
}

/// An array is read when all arguments are, a list as it is come to.
#[test]
fn how_a_list_of_numbers_is_read() {
    let mut page = Page::with_program();
    for (list, told) in [
        // One of another type is a list like any other.
        ("new Float64Array([0.1])", "Float1 at 5: 0.1"),
        ("new Set([1, 2])", "Float1 at 5: 1 2"),
        ("['0x10', null, undefined, true]", "Float1 at 5: 16 0 NaN 1"),
        ("[1e300, -1e300]", "Float1 at 5: inf -inf"),
        (
            "new Float32Array(new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer, 4, 2)",
            "Float1 at 5: 0 0",
        ),
        (
            "new Float32Array([1, 2, 3]).subarray(1)",
            "Float1 at 5: 2 3",
        ),
    ] {
        page.does(
            &format!("gl.uniform1fv(at('turn'), {list})"),
            "undefined",
            &[told],
        );
    }
    let long = format!("Float1 at 5:{}", " 1".repeat(1000));
    page.does(
        "gl.uniform1fv(at('turn'), new Float32Array(1000).fill(1))",
        "undefined",
        &[&long],
    );
    page.does(
        "gl.uniform1iv(at('turn'), new Float32Array([1.5, 2 ** 31]))",
        "undefined",
        &["Int1 at 5: 1 -2147483648"],
    );
    for nothing in [
        "[]",
        "new Float32Array()",
        "(() => { const all = new Float32Array(1); all.buffer.transfer(); return all; })()",
    ] {
        // Even with nowhere to put it.
        let source = format!("gl.uniform1fv(null, {nothing}); gl.getError()");
        page.does(&source, "1281", &[]);
    }
    for (wrong, said) in [
        ("null", "!TypeError"),
        ("5", "!TypeError"),
        ("{}", "!TypeError"),
        ("[Symbol()]", "!TypeError"),
        ("[{ valueOf() { throw 'mine'; } }]", "!mine"),
        (
            "new Float32Array(new ArrayBuffer(4, { maxByteLength: 8 }))",
            "!TypeError",
        ),
    ] {
        let threw = page.eval(&format!("gl.uniform1fv(at('turn'), {wrong})"));
        assert!(threw.starts_with(said), "{wrong}: {threw}");
        assert!(page.told().is_empty(), "{wrong}");
    }
    // What converting a later argument does to an array is seen.
    page.does(
        "var all = new Float32Array([1]);
         gl.vertexAttrib1fv({ valueOf: () => 1 }, all);
         gl.uniformMatrix2fv(at('turn'), false, { [Symbol.iterator]: () => [1, 2, 3, 4].values() })",
        "undefined",
        &[
            "VertexAttrib4f { index: 1, x: 1.0, y: 0.0, z: 0.0, w: 1.0 }",
            "Matrix2 at 5: 1 2 3 4",
        ],
    );
}

/// It is of the program that is drawn with, as that was linked.
#[test]
fn a_location_is_of_one_program() {
    let mut page = Page::with_program();
    page.does(
        "gl.uniform1f(null, 1); gl.uniform1f(undefined, 1); gl.uniformMatrix2fv(null, true, [1]);
         gl.getError()",
        "0",
        &[],
    );
    page.eval("var here = at('turn'), other = gl.createProgram(); gl.linkProgram(other); 0");
    page.does(
        "var there = gl.getUniformLocation(other, 'turn'); gl.uniform1f(there, 1); gl.getError()",
        "1282",
        &[],
    );
    page.does(
        "[gl.getUniform(p, there), gl.getError(), gl.getUniform(other, there) instanceof Float32Array,
          gl.getError()].map(String).join()",
        "null,1282,true,0",
        &[],
    );
    // Another context's program may have been linked as often as this one's.
    page.eval(
        "var gl2 = canvas().getContext('webgl'), q = gl2.createProgram(); gl2.linkProgram(q);
         var elsewhere = gl2.getUniformLocation(q, 'turn'); 0",
    );
    page.does(
        "gl.uniform1f(elsewhere, 1);
         [gl.getError(), gl.getUniform(p, elsewhere), gl.getError()].map(String).join()",
        "1282,null,1282",
        &[],
    );
    page.does(
        "[gl.getUniform(p, at('lights[2]')), gl.getUniform(p, at('picture'))].join('; ')",
        "0.5,0,1,0.25; -1",
        &[],
    );
    page.does(
        "gl.useProgram(null); gl.uniform1f(here, 1); gl.getError()",
        "1282",
        &["UseProgram { program: None }"],
    );
    page.does(
        "gl.useProgram(p); gl.linkProgram(p); gl.uniform1f(here, 1);
         [gl.getError(), gl.getUniform(p, here), gl.getError()].map(String).join()",
        "1282,null,1282",
        &[
            "UseProgram { program: Some(ProgramId(1)) }",
            "LinkProgram { program: ProgramId(1) }",
        ],
    );
    for call in [
        "gl.uniform1f(5, 1)",
        "gl.uniform1f(p, 1)",
        "gl.getUniform(p, null)",
    ] {
        let said = page.eval(call);
        assert!(
            said.contains("is not of type 'WebGLUniformLocation'"),
            "{said}"
        );
    }
    page.gpu.0.lock().unwrap().loss = Some(Loss::Gpu);
    page.does(
        "gl.isContextLost(); gl.getError();
         [at('turn'), gl.getUniform(p, here), gl.getActiveUniform(p, 0), gl.getActiveAttrib(p, 0),
          gl.uniform1f(here, 1), gl.uniform1fv(null, []), gl.getError()].map(String).join()",
        "null,null,null,null,undefined,undefined,0",
        &[],
    );
}

#[test]
fn what_is_told_a_program_before_it_is_linked_and_after() {
    let mut page = Page::with_program();
    page.eval(
        "var v = gl.createShader(gl.VERTEX_SHADER), f = gl.createShader(gl.FRAGMENT_SHADER); 0",
    );
    page.does(
        "gl.bindAttribLocation(p, 2, 'at'); gl.bindAttribLocation(p, 2, 'gl_at');
         [gl.getError(), gl.getProgramParameter(p, gl.VALIDATE_STATUS), gl.validateProgram(p)].join()",
        "1282,false,",
        &[
            "BindAttribLocation { program: ProgramId(1), index: 2, name: \"at\" }",
            "ValidateProgram { program: ProgramId(1) }",
        ],
    );
    page.does(
        "gl.attachShader(p, v); gl.detachShader(p, f); var error = gl.getError();
         gl.deleteShader(v); gl.detachShader(p, v);
         [error, gl.getError(), gl.isShader(v), gl.getAttachedShaders(p).length].join()",
        "1282,0,false,0",
        &[
            "AttachShader { program: ProgramId(1), shader: ShaderId(2) }",
            "DetachShader { program: ProgramId(1), shader: ShaderId(2) }",
            "DeleteShader { shader: ShaderId(2) }",
        ],
    );
    // It has room for another.
    page.does(
        "var w = gl.createShader(gl.VERTEX_SHADER); gl.attachShader(p, w); gl.attachShader(p, f);
         gl.detachShader(p, v); var error = gl.getError(); gl.detachShader(p, f);
         [error, gl.getError(), gl.getAttachedShaders(p)[0] === w].join()",
        "1281,0,true",
        &[
            "CreateShader { shader: ShaderId(4), kind: 35633 }",
            "AttachShader { program: ProgramId(1), shader: ShaderId(4) }",
            "AttachShader { program: ProgramId(1), shader: ShaderId(3) }",
            "DetachShader { program: ProgramId(1), shader: ShaderId(3) }",
        ],
    );
}
