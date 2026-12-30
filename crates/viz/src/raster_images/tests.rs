use super::*;

fn part(image: u64, (width, height): (u32, u32), rows: u32) -> ImagePart {
    ImagePart {
        image,
        size: Size::new(width, height),
        rows,
    }
}

fn is_invalid<T: std::fmt::Debug>(done: Result<T, ImagesRefused>) -> bool {
    matches!(done, Err(ImagesRefused::Invalid(_)))
}

const ANY: u64 = u64::MAX;

/// An image takes all of its room as it begins, and gives it back as it is let go
/// of, which it can be once all of it has come, and once.
#[test]
fn images_take_room_from_their_first_row_till_they_are_let_go_of() {
    let mut images = RasterImages::default();
    images.take(&[], 0, 0).unwrap();
    images.take(&[part(3, (2, 5), 2)], ANY, ANY).unwrap();
    assert_eq!(images.bytes(), 40);
    images.take(&[part(3, (2, 5), 1)], ANY, ANY).unwrap();
    let rest = [part(3, (2, 5), 2), part(7, (1, 1), 1), part(8, (3, 3), 3)];
    images.take(&rest, ANY, ANY).unwrap();
    assert_eq!(images.bytes(), 40 + 4 + 36);
    images.let_go(&[7, 3]).unwrap();
    assert_eq!(images.bytes(), 36);
    assert!(is_invalid(images.let_go(&[3])));
    images.let_go(&[8]).unwrap();
    assert_eq!(images.bytes(), 0);

    images.take(&[part(9, (2, 5), 4)], ANY, ANY).unwrap();
    assert!(is_invalid(images.let_go(&[9])), "not all of it has come");
}

/// No renderer calls an image as another that there is, sends one before all of the
/// last, or more of it than there is.
#[test]
fn images_come_one_after_another() {
    let coming = part(5, (2, 5), 2);
    for (wrong, why) in [
        (part(6, (2, 5), 2), "another"),
        (part(5, (5, 2), 2), "of another size"),
        (part(5, (2, 5), 4), "too many rows"),
    ] {
        let mut images = RasterImages::default();
        images.take(&[coming], ANY, ANY).unwrap();
        assert!(is_invalid(images.take(&[wrong], ANY, ANY)), "{why}");
    }
    let mut images = RasterImages::default();
    images.take(&[part(5, (1, 1), 1)], ANY, ANY).unwrap();
    assert!(is_invalid(images.take(&[part(5, (1, 1), 1)], ANY, ANY)));
    images.take(&[part(4, (1, 1), 1)], ANY, ANY).unwrap();
    images.let_go(&[5]).unwrap();
    images.take(&[part(5, (1, 1), 1)], ANY, ANY).unwrap();
}

/// Those that a batch draws are the process's as the others are: called as none of
/// them, within the same limits, and let go of; and none come before all of the last.
#[test]
fn images_that_are_drawn_count_as_others() {
    let drawn = |image, (width, height)| BatchImage {
        image,
        size: Size::new(width, height),
        after: 0,
    };
    let mut images = RasterImages::default();
    images.draw(&[], 0, 0).unwrap();
    images.take(&[part(2, (1, 1), 1)], 40, 4).unwrap();
    images
        .draw(&[drawn(1, (2, 3)), drawn(3, (1, 2))], 36, 32)
        .unwrap();
    assert_eq!(images.bytes(), 4 + 24 + 8);
    for taken in [1, 2, 3] {
        assert!(is_invalid(images.draw(&[drawn(taken, (1, 1))], ANY, ANY)));
        assert!(is_invalid(images.take(&[part(taken, (1, 1), 1)], ANY, ANY)));
    }
    assert!(
        is_invalid(images.draw(&[drawn(4, (1, 1))], 36, ANY)),
        "past"
    );
    let no_room = images.draw(&[drawn(4, (1, 1))], ANY, 3);
    assert_eq!(no_room, Err(ImagesRefused::NoMemory));
    images.let_go(&[1, 2, 3]).unwrap();
    assert_eq!(images.bytes(), 0);

    let mut images = RasterImages::default();
    images.take(&[part(1, (1, 2), 1)], ANY, ANY).unwrap();
    images.draw(&[], ANY, ANY).unwrap();
    assert!(is_invalid(images.draw(&[drawn(2, (1, 1))], ANY, ANY)));

    let mut images = RasterImages::default();
    for image in 0..MAX_IMAGES as u64 {
        images.draw(&[drawn(image, (1, 1))], ANY, ANY).unwrap();
    }
    assert!(
        is_invalid(images.draw(&[drawn(ANY, (1, 1))], ANY, ANY)),
        "too many"
    );
}

/// They may be as many bytes, and as many, as the process was told, and as there is
/// room for: what it lets go of first is room for others.
#[test]
fn images_keep_to_the_process_s_limit_and_to_what_is_left() {
    let four = |image| part(image, (1, 1), 1);
    let mut images = RasterImages::default();
    images.take(&[four(1), four(2)], 12, 8).unwrap();
    images.take(&[four(3)], 12, 4).unwrap();
    images.let_go(&[1]).unwrap();
    images.take(&[four(4)], 12, 4).unwrap();
    assert!(is_invalid(images.take(&[four(5)], 12, ANY)), "past its own");

    let mut images = RasterImages::default();
    let taken = images.take(&[four(1), four(2)], 12, 7);
    assert_eq!(taken, Err(ImagesRefused::NoMemory));
    // One that has begun has its room.
    let mut images = RasterImages::default();
    images.take(&[part(1, (1, 2), 1)], 8, 8).unwrap();
    images.take(&[part(1, (1, 2), 1)], 8, 0).unwrap();

    let mut images = RasterImages::default();
    for image in 0..MAX_IMAGES as u64 {
        images.take(&[four(image)], ANY, ANY).unwrap();
    }
    assert!(is_invalid(images.take(&[four(ANY)], ANY, ANY)), "too many");
}
