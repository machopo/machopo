//! That the memory of pictures goes back to the system.

use std::process::Command;

use media_ffmpeg::{VideoCodec, VideoDecoder};

use crate::clip::LIMITS;

/// Set in the process of its own that the test runs in.
const ALONE: &str = "MACHOPO_MEDIA_FFMPEG_MEMORY_ALONE";

/// Whether glibc had the system map `block` for itself: it is at the start of a page
/// then, after glibc's own 16 bytes.
fn is_mapped(block: &[u8]) -> bool {
    block.as_ptr().addr() % 4096 == 16
}

/// In a process of its own: what other tests freed may leave its thread's heap with
/// room for a large block, and glibc looks there before it asks the system.
#[test]
fn large_blocks_are_the_systems_again() {
    if std::env::var_os(ALONE).is_none() {
        let test = Command::new(std::env::current_exe().expect("the test's own path"))
            .args(["memory::large_blocks_are_the_systems_again", "--exact"])
            .env(ALONE, "1")
            .output()
            .expect("the test runs again");
        let said = String::from_utf8_lossy(&test.stdout);
        assert!(
            test.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&test.stderr)
        );
        return;
    }
    // The second finds it done.
    for _ in 0..2 {
        VideoDecoder::new(VideoCodec::Vp9, &[], LIMITS, 1).unwrap();
        // By itself glibc would take what is smaller for small from here on.
        drop(vec![1_u8; 16 << 20]);
        // One after the other in its heap, not each would be at the start of a page.
        let blocks: Vec<_> = (0..8).map(|at| vec![1_u8; (1 << 20) + at * 100]).collect();
        assert!(blocks.iter().all(|block| is_mapped(block)));
        // And only the large ones: these are more than the heap has room for.
        let small: Vec<_> = (0..4_000).map(|_| vec![1_u8; 1_000]).collect();
        assert!(!small[3_900..].iter().all(|block| is_mapped(block)));
    }
}
