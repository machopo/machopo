//! Of what a context's buffers are for, and what is read back of them.

use std::ops::Range;

use super::framebuffer::{area, array};
use super::*;

const DATA: [u32; 7] = [
    gl::ARRAY_BUFFER,
    gl::COPY_READ_BUFFER,
    gl::COPY_WRITE_BUFFER,
    gl::PIXEL_PACK_BUFFER,
    gl::PIXEL_UNPACK_BUFFER,
    gl::TRANSFORM_FEEDBACK_BUFFER,
    gl::UNIFORM_BUFFER,
];
const COPIED: [u32; 2] = [gl::COPY_READ_BUFFER, gl::COPY_WRITE_BUFFER];

#[test]
fn a_buffer_of_webgl_2_may_be_bound_to_more() {
    let (mut one, _) = context();
    let (mut two, _) = context_2();
    let (buffer, indices) = (two.create_buffer(), two.create_buffer());
    assert!(two.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, Some(&indices)));
    for target in DATA {
        assert!(two.bind_buffer(target, Some(&buffer)), "{target:#x}");
        assert!(two.bind_buffer(target, None), "{target:#x}");
        // What indices are read from is copied to and from, and nothing else.
        let (is_bound, wanted) = match COPIED.contains(&target) {
            true => (true, vec![]),
            false => (false, vec![gl::INVALID_OPERATION]),
        };
        assert_eq!(two.bind_buffer(target, Some(&indices)), is_bound);
        assert_eq!(errors(&mut two), wanted, "{target:#x}");
        // WebGL 1 has the first of them.
        let is_there = target == gl::ARRAY_BUFFER;
        assert_eq!(one.bind_buffer(target, None), is_there);
        assert_eq!(errors(&mut one).is_empty(), is_there, "{target:#x}");
    }
    // Which it is is said by what it is first bound to.
    for target in DATA {
        let buffer = two.create_buffer();
        assert!(!two.is_buffer(&buffer));
        assert!(two.bind_buffer(target, Some(&buffer)) && two.is_buffer(&buffer));
        assert!(!two.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, Some(&buffer)));
        assert_eq!(errors(&mut two), [gl::INVALID_OPERATION], "{target:#x}");
    }
}

/// Then a page's calls say where in it the pixels are, and no array.
#[test]
fn an_array_is_no_place_for_pixels_while_a_buffer_is_bound() {
    let (mut context, gpu) = context_2();
    gpu.process().drawn = Some([1, 1]);
    let texture = context.create_texture();
    assert!(context.bind_texture(gl::TEXTURE_2D, Some(&texture)));
    let (mut fill, mut read) = (vec![], vec![]);
    let image = Image {
        target: gl::TEXTURE_2D,
        level: 0,
        width: 1,
        height: 1,
        format: gl::RGBA,
        kind: gl::UNSIGNED_BYTE,
    };
    let rgba = gl::RGBA.cast_signed();
    let s3tc = 0x83F0;
    context.enable_extension("WEBGL_compressed_texture_s3tc");
    let mut all = |context: &mut Context| {
        let pixels = Some((ArrayKind::Uint8, &[1, 2, 3, 4][..]));
        fill.clear();
        context.tex_image_2d(image, rgba, 0, pixels);
        fill.push(errors(context));
        context.tex_sub_image_2d(image, [0, 0], pixels);
        fill.push(errors(context));
        let (format, kind) = (image.format, image.kind);
        let taken = context.takes_source(image.target, Some(rgba), format, kind);
        assert_eq!(taken.is_none(), fill[0] != NONE);
        fill.push(errors(context));
        context.compressed_tex_image_2d(image.target, 0, s3tc, 4, 4, 0, &[0; 8]);
        fill.push(errors(context));
        context.compressed_tex_sub_image_2d(image.target, 0, 0, 0, 4, 4, s3tc, &[0; 8]);
        fill.push(errors(context));
        read.clear();
        read = context.read_pixels(area(0, 0, 1, 1), Some((ArrayKind::Uint8, 4)));
        (fill.clone(), read.len(), errors(context))
    };
    let fine = vec![vec![]; 5];
    let wrong = vec![vec![gl::INVALID_OPERATION]; 5];
    assert_eq!(all(&mut context), (fine.clone(), 1, vec![]));
    let buffer = context.create_buffer();
    for (target, wanted) in [
        (gl::PIXEL_UNPACK_BUFFER, (wrong, 1, vec![])),
        (
            gl::PIXEL_PACK_BUFFER,
            (fine.clone(), 0, vec![gl::INVALID_OPERATION]),
        ),
        (gl::UNIFORM_BUFFER, (fine.clone(), 1, vec![])),
    ] {
        assert!(context.bind_buffer(target, Some(&buffer)));
        assert_eq!(all(&mut context), wanted, "{target:#x}");
        assert!(context.bind_buffer(target, None));
        assert_eq!(all(&mut context), (fine.clone(), 1, vec![]));
    }
    // One that is deleted is bound no more, and another one is.
    let other = context.create_buffer();
    assert!(context.bind_buffer(gl::PIXEL_UNPACK_BUFFER, Some(&buffer)));
    assert!(context.bind_buffer(gl::PIXEL_PACK_BUFFER, Some(&other)));
    assert!(context.delete_buffer(&buffer));
    let wanted = (fine.clone(), 0, vec![gl::INVALID_OPERATION]);
    assert_eq!(all(&mut context), wanted);
    assert!(context.delete_buffer(&other));
    assert_eq!(all(&mut context), (fine, 1, vec![]));
}

/// A page that has its canvas as an image doesn't have it in its buffer.
#[test]
fn the_canvas_is_read_past_the_buffer_that_is_bound() {
    let (mut context, gpu) = context_2();
    gpu.process().drawn = Some([300, 150]);
    let buffer = context.create_buffer();
    let target = gl::PIXEL_PACK_BUFFER;
    assert!(context.bind_buffer(target, Some(&buffer)));
    context.send();
    gpu.told();
    assert!(context.read_canvas().is_some());
    context.send();
    let told = |buffer| format!("{:?}", Command::BindBuffer { target, buffer });
    let id = Some(BufferId(1));
    assert_eq!(gpu.told(), [told(None), told(id)]);
}

/// What is read of a buffer of these bytes, over 0x77 of an array of 6.
fn read(
    context: &mut Context,
    offset: i64,
    buffer: Option<&Buffer>,
    to: Option<Range<usize>>,
) -> (Vec<u8>, Vec<u32>) {
    let read = context.read_buffer(gl::COPY_READ_BUFFER, offset, buffer, to);
    (array(&read, 6), errors(context))
}

#[test]
fn a_buffers_bytes_go_where_the_page_wants_them() {
    let (mut context, gpu) = context_2();
    gpu.process().buffer = vec![1, 2, 3, 4];
    let buffer = context.create_buffer();
    let its = Some(&buffer);
    let mut read = |offset, buffer, to| read(&mut context, offset, buffer, to);
    assert_eq!(
        read(0, its, Some(1..5)),
        (vec![0x77, 1, 2, 3, 4, 0x77], vec![])
    );
    assert_eq!(
        read(2, its, Some(0..1)),
        (vec![3, 0x77, 0x77, 0x77, 0x77, 0x77], vec![])
    );
    let asked = gpu.process().asked.concat();
    let of = |offset, bytes| {
        let target = gl::COPY_READ_BUFFER;
        let which = BytesOf {
            target,
            offset,
            bytes,
        };
        format!("{:?}", Question::BufferBytes(which))
    };
    assert_eq!(asked, of(0, 4) + &of(2, 1));
    // None of them is no error, wherever; nor is one that ANGLE finds, which it tells.
    let as_it_was = vec![0x77; 6];
    assert_eq!(read(9, its, Some(6..6)), (as_it_was.clone(), vec![]));
    assert_eq!(read(2, its, Some(0..3)), (as_it_was.clone(), vec![]));
    for (offset, buffer, to, error) in [
        (-1, None, None, gl::INVALID_VALUE),
        (0, None, None, gl::INVALID_OPERATION),
        (0, its, None, gl::INVALID_VALUE),
    ] {
        assert_eq!(
            read(offset, buffer, to),
            (as_it_was.clone(), vec![error]),
            "{offset}"
        );
    }
    let nowhere = context.read_buffer(gl::ACTIVE_UNIFORMS, 0, None, None);
    assert_eq!(nowhere, []);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    gpu.process().loss = Some(Loss::Gpu);
    let lost = context.read_buffer(gl::COPY_READ_BUFFER, 0, its, Some(0..4));
    assert_eq!(lost, []);
    assert!(context.is_lost());
}

/// The last of them first: nothing is written if that isn't there.
#[test]
fn much_of_a_buffer_is_read_in_pieces() {
    let (mut context, gpu) = context_2();
    let len = MAX_READ_BYTES + 2;
    let mut bytes = vec![0; len];
    (bytes[0], bytes[MAX_READ_BYTES - 1]) = (1, 2);
    (bytes[MAX_READ_BYTES], bytes[MAX_READ_BYTES + 1]) = (3, 4);
    gpu.process().buffer = bytes.clone();
    let buffer = context.create_buffer();
    let its = Some(&buffer);
    let target = gl::ARRAY_BUFFER;
    let read = context.read_buffer(target, 0, its, Some(1..len + 1));
    assert_eq!(array(&read, len + 1)[1..], bytes);
    let asked = std::mem::take(&mut gpu.process().asked);
    let of = |offset: usize, bytes: usize| {
        let which = BytesOf {
            target,
            offset: offset as i64,
            bytes: bytes as u32,
        };
        format!("{:?}", Question::BufferBytes(which))
    };
    assert_eq!(asked, [of(MAX_READ_BYTES, 2), of(0, MAX_READ_BYTES)]);
    let read = context.read_buffer(target, 1, its, Some(0..len));
    assert_eq!(read, []);
    assert_eq!(gpu.process().asked, [of(MAX_READ_BYTES + 1, 2)]);
}
