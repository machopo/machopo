//! Of what a page has with `getContext("webgl2")` besides, or without an extension.

use dom_api::declare::MemberKind;
use dom_api::{INTERFACES, InterfaceDesc};

use super::*;

fn interface(name: &str) -> &'static InterfaceDesc {
    let is_it = |interface: &&&InterfaceDesc| interface.name == name;
    INTERFACES.iter().find(is_it).unwrap()
}

/// WebGL 2 has all that WebGL 1 has, and each constant the value that is said here of some.
#[test]
fn what_a_context_of_webgl_2_has() {
    let mut page = Page::with_context_2();
    let one = interface("WebGLRenderingContext").members;
    let two = interface("WebGL2RenderingContext").members;
    for member in one {
        assert!(
            two.iter().any(|of| of.name == member.name),
            "{}",
            member.name
        );
    }
    let constants = |members: &[dom_api::declare::Member]| {
        let is_one =
            |member: &&dom_api::declare::Member| matches!(member.kind, MemberKind::Constant(_));
        members.iter().filter(is_one).count()
    };
    // RGBA8 is WebGL 1's as well.
    assert_eq!(constants(two) - constants(one), 262);
    page.does(
        "[WebGL2RenderingContext.TIMEOUT_IGNORED, gl.TIMEOUT_IGNORED, gl.INVALID_INDEX, gl.RGBA8,
          gl.TRIANGLES, gl.MAX_CLIENT_WAIT_TIMEOUT_WEBGL, 'drawBuffers' in gl,
          WebGLRenderingContext.prototype.drawBuffers,
          WebGL2RenderingContext.prototype.uniform1fv.length,
          WebGL2RenderingContext.prototype.uniformMatrix2fv.length].join()",
        "-1,-1,4294967295,32856,4,37447,true,,2,3",
        &[],
    );
    // One's functions aren't the other's, though most are the same here.
    page.does(
        "WebGLRenderingContext.prototype.clear.call(gl, 1)",
        "!TypeError: Illegal invocation",
        &[],
    );
}

/// Each argument is what it is for.
#[test]
fn what_the_calls_of_webgl_2_are() {
    let mut page = Page::with_context_2();
    for (call, told) in [
        (
            "drawArraysInstanced(1, 2, 3, 4)",
            "DrawArraysInstanced { mode: 1, first: 2, count: 3, instances: 4 }",
        ),
        (
            "drawElementsInstanced(1, 2, 3, 4, 5)",
            "DrawElementsInstanced { mode: 1, count: 2, kind: 3, offset: 4, instances: 5 }",
        ),
        (
            "drawRangeElements(1, 2, -1, 4, 5, 6)",
            "DrawRangeElements { mode: 1, start: 2, end: 4294967295, count: 4, kind: 5, offset: 6 }",
        ),
        ("drawBuffers([gl.BACK])", "DrawBuffers [1029]"),
        (
            "vertexAttribDivisor(1, 2)",
            "VertexAttribDivisor { index: 1, divisor: 2 }",
        ),
        (
            "vertexAttribI4i(1, -2, 3, 4, 5)",
            "VertexAttribI4i { index: 1, x: -2, y: 3, z: 4, w: 5 }",
        ),
        (
            "vertexAttribI4iv(1, new Int32Array([-2, 3, 4, 5, 6]))",
            "VertexAttribI4i { index: 1, x: -2, y: 3, z: 4, w: 5 }",
        ),
        (
            "vertexAttribI4ui(1, -2, 3, 4, 5)",
            "VertexAttribI4ui { index: 1, x: 4294967294, y: 3, z: 4, w: 5 }",
        ),
        (
            "vertexAttribI4uiv(1, [-2, 3, 4, 5])",
            "VertexAttribI4ui { index: 1, x: 4294967294, y: 3, z: 4, w: 5 }",
        ),
        (
            "vertexAttribIPointer(1, 2, gl.INT, 8, 0)",
            "VertexAttribIPointer { index: 1, size: 2, kind: 5124, stride: 8, offset: 0 }",
        ),
    ] {
        page.does(&format!("gl.{call}"), "undefined", &[told]);
    }
    for (wrong, error) in [
        ("vertexAttribI4iv(1, [1, 2, 3])", 1281),
        ("vertexAttribI4uiv(1, [1, 2, 3])", 1281),
        ("vertexAttribIPointer(4, 2, gl.INT, 8, 0)", 1281),
        ("vertexAttribIPointer(1, 2, gl.INT, 8, -1)", 1281),
        ("vertexAttribIPointer(1, 2, gl.INT, 8, 4)", 1282),
        ("drawRangeElements(1, 2, 3, 4, 5, -6)", 1281),
        ("drawElementsInstanced(1, 2, 3, -4, 5)", 1281),
        ("drawBuffers([1])", 1280),
    ] {
        page.does(
            &format!("gl.{wrong}; gl.getError()"),
            &error.to_string(),
            &[],
        );
    }
}

/// What is drawn is shown by each of the functions that draw.
#[test]
fn a_frame_shows_what_webgl_2_draws() {
    let mut page = Page::with_context_2();
    page.frame();
    for call in [
        "drawArraysInstanced(1, 2, 3, 4)",
        "drawElementsInstanced(1, 2, 3, 4, 5)",
        "drawRangeElements(1, 2, 3, 4, 5, 6)",
    ] {
        page.eval(&format!("gl.{call}"));
        assert_eq!(page.frame().0.len(), 1, "{call}");
    }
    page.eval("gl.drawBuffers([gl.BACK])");
    assert!(page.frame().0.is_empty());
}

#[test]
fn what_a_context_of_webgl_2_tells() {
    let mut page = Page::with_context_2();
    page.eval(
        "var tells = value => `${value?.constructor.name} ${value}`;
         gl.vertexAttribI4i(1, 1, 2, 3, 4); gl.vertexAttribI4ui(2, 1, 2, 3, 4);
         gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
         gl.vertexAttribIPointer(3, 1, gl.INT, 0, 4); 0",
    );
    for (asked, told) in [
        (
            "getParameter(gl.VERSION)",
            "String WebGL 2.0 (OpenGL ES 3.0 Chromium)",
        ),
        ("getParameter(gl.MAX_ELEMENT_INDEX)", "Number 16777215"),
        ("getParameter(gl.MAX_TEXTURE_LOD_BIAS)", "Number 2"),
        ("getParameter(gl.RASTERIZER_DISCARD)", "Boolean true"),
        ("getParameter(gl.VERTEX_ARRAY_BINDING)", "undefined null"),
        (
            "getVertexAttrib(0, gl.CURRENT_VERTEX_ATTRIB)",
            "Float32Array 0.5,0,1,0.25",
        ),
        (
            "getVertexAttrib(1, gl.CURRENT_VERTEX_ATTRIB)",
            "Int32Array -1,0,5,6",
        ),
        (
            "getVertexAttrib(2, gl.CURRENT_VERTEX_ATTRIB)",
            "Uint32Array 4294967295,0,5,6",
        ),
        (
            "getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_INTEGER)",
            "Boolean true",
        ),
        (
            "getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_DIVISOR)",
            "Number -1",
        ),
        (
            "getVertexAttrib(3, gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING)",
            "WebGLBuffer [object WebGLBuffer]",
        ),
        (
            "getVertexAttrib(3, gl.VERTEX_ATTRIB_ARRAY_NORMALIZED)",
            "Boolean false",
        ),
    ] {
        assert_eq!(page.eval(&format!("tells(gl.{asked})")), told, "{asked}");
    }
    page.does("gl.getError()", "0", &[]);
}

#[test]
fn vertex_arrays_of_webgl_2() {
    let mut page = Page::with_context_2();
    page.does(
        "var a = gl.createVertexArray();
         [a, a instanceof WebGLObject, a instanceof WebGLVertexArrayObject, gl.isVertexArray(a),
          gl.isVertexArray(null)].join()",
        "[object WebGLVertexArrayObject],true,true,false,false",
        &["CreateVertexArray { array: VertexArrayId(1) }"],
    );
    page.does(
        "gl.bindVertexArray(a);
         [gl.isVertexArray(a), gl.getParameter(gl.VERTEX_ARRAY_BINDING) === a].join()",
        "true,true",
        &["BindVertexArray { array: Some(VertexArrayId(1)) }"],
    );
    page.does(
        "gl.deleteVertexArray(null); gl.deleteVertexArray(a);
         [gl.isVertexArray(a), gl.getParameter(gl.VERTEX_ARRAY_BINDING)].join()",
        "false,",
        &["DeleteVertexArray { array: VertexArrayId(1) }"],
    );
    page.does(
        "gl.bindVertexArray(null)",
        "undefined",
        &["BindVertexArray { array: None }"],
    );
    // An extension's are of another interface, whichever context is given them.
    let said = page.eval(
        "var one = canvas().getContext('webgl'), x = one.getExtension('OES_vertex_array_object');
         gl.bindVertexArray(x.createVertexArrayOES())",
    );
    assert!(
        said.contains("is not of type 'WebGLVertexArrayObject'"),
        "{said}"
    );
    let said = page.eval("x.bindVertexArrayOES(gl.createVertexArray())");
    assert!(
        said.contains("is not of type 'WebGLVertexArrayObjectOES'"),
        "{said}"
    );
    let said = page.eval("gl.bindVertexArray()");
    assert!(said.contains("1 argument required"), "{said}");
}

/// Each of the `uniform` functions that WebGL 2 has with more arguments, or alone.
#[test]
fn a_uniform_has_a_part_of_a_list() {
    let mut page = Page::with_context_2().and_program();
    for (letter, kind, array) in [
        ("f", "Float", "Float32Array"),
        ("i", "Int", "Int32Array"),
        ("ui", "Uint", "Uint32Array"),
    ] {
        for count in 1..=4 {
            let name = format!("gl.uniform{count}{letter}v");
            let told = |numbers: &[usize]| {
                let numbers: Vec<_> = numbers.iter().map(ToString::to_string).collect();
                format!("{kind}{count} at 1: {}", numbers.join(" "))
            };
            let all: Vec<_> = (0..count * 3).collect();
            page.does(
                &format!(
                    "var all = {array}.from({{ length: {0} }}, (_, at) => at);
                     var one = at('lights[1]');
                     {name}(one, all); {name}(one, all, {count}); {name}(one, all, 1, {count});
                     {name}(one, [...all], {count}, {count}); {name}(one, all, undefined, {count})",
                    count * 3
                ),
                "undefined",
                &[
                    &told(&all),
                    &told(&all[count..]),
                    &told(&all[1..=count]),
                    &told(&all[count..count * 2]),
                    &told(&all[..count]),
                ],
            );
        }
    }
    page.does(
        "gl.uniform1ui(at('picture'), -1); gl.uniform2ui(at('picture'), 1, 2);
         gl.uniform3ui(at('picture'), 1, 2, 3); gl.uniform4ui(at('picture'), 1, 2, 3, 4);",
        "undefined",
        &[
            "Uint1 at 6: 4294967295",
            "Uint2 at 6: 1 2",
            "Uint3 at 6: 1 2 3",
            "Uint4 at 6: 1 2 3 4",
        ],
    );
    for (columns, rows) in [2, 3, 4]
        .map(|side| [2, 3, 4].map(|other| (side, other)))
        .concat()
    {
        let (size, name) = match columns == rows {
            true => (columns * rows, format!("{columns}")),
            false => (columns * rows, format!("{columns}x{rows}")),
        };
        let numbers = |from: i32| {
            let numbers: Vec<_> = (from..from + size).map(|at| at.to_string()).collect();
            numbers.join(" ")
        };
        page.does(
            &format!(
                "var all = Float32Array.from({{ length: {size} + 1 }}, (_, at) => at);
                 gl.uniformMatrix{name}fv(at('how'), false, all, 1);
                 gl.uniformMatrix{name}fv(at('how'), true, all, 0, {size})"
            ),
            "undefined",
            &[
                &format!("Matrix{name} at 7: {}", numbers(1)),
                &format!("Matrix{name} at 7 by row: {}", numbers(0)),
            ],
        );
    }
}

/// There are no such numbers, or no whole number of values.
#[test]
fn parts_of_a_list_that_there_are_not() {
    let mut page = Page::with_context_2().and_program();
    for list in ["[1, 2, 3, 4]", "new Float32Array([1, 2, 3, 4])"] {
        for part in ["1", "4", "5", "-1", "0, 3", "2, 4", "0, 5", "1, -1"] {
            page.does(
                &format!("gl.uniform2fv(at('lights'), {list}, {part}); gl.getError()"),
                "1281",
                &[],
            );
        }
        page.does(
            &format!("gl.uniform2fv(null, {list}, 2); gl.getError()"),
            "0",
            &[],
        );
    }
}

/// WebGL 1 doesn't look at more than its own arguments.
#[test]
fn webgl_1_has_all_of_a_list() {
    let mut page = Page::with_context().and_program();
    page.does(
        "gl.uniform1fv(at('lights'), [1, 2, 3], 1, 1);
         gl.uniformMatrix2fv(at('turn'), false, new Float32Array([1, 2, 3, 4]), 9, 9)",
        "undefined",
        &["Float1 at 0: 1 2 3", "Matrix2 at 5: 1 2 3 4"],
    );
}

#[test]
fn where_an_output_is() {
    let mut page = Page::with_context_2().and_program();
    page.does(
        "[gl.getFragDataLocation(p, 'dye'), gl.getError()].join()",
        "2,0",
        &["where ProgramId(1) has \"dye\""],
    );
    page.does(
        "gl.deleteProgram(p); gl.useProgram(null);
         [gl.getFragDataLocation(p, 'dye'), gl.getError()].join()",
        "-1,1281",
        &[
            "UseProgram { program: None }",
            "DeleteProgram { program: ProgramId(1) }",
        ],
    );
}

/// It needs none for what is WebGL 2's own.
#[test]
fn the_extensions_of_webgl_2() {
    let mut page = Page::with_context_2();
    page.does(
        "[gl.getExtension('OES_vertex_array_object'), gl.getExtension('ANGLE_instanced_arrays'),
          gl.getExtension('WEBGL_draw_buffers'), String(gl.getExtension('WEBGL_multi_draw')),
          gl.getSupportedExtensions().length].join()",
        ",,,[object WEBGL_multi_draw],36",
        &["EnableExtension(WebglMultiDraw)"],
    );
}
