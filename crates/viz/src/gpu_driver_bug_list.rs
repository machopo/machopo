//! The GPUs and drivers that are known to go wrong as they decode a video, in ways
//! that nothing else would tell of: what is decoded isn't checked (Chromium's
//! `gpu::GpuDriverBugList`).
//!
//! Those of [`most_decoders`] are Windows': VP9 is decoded by Direct3D 12 there, and
//! H.264 by Direct3D 11. Chromium decodes by the latter, and doesn't on those that its
//! `disable_d3d11_video_decoder` is for: they are here for both, as the same parts of a
//! driver decode for either. The others are VA-API's.

use protocol::video_decoder::VideoCodec;

use crate::video_decoders::MOST_DECODERS;

const AMD: u32 = 0x1002;
const NVIDIA: u32 = 0x10de;
const INTEL: u32 = 0x8086;

/// How many decoders there may be at once on `gpu`, of any codec, for there to be
/// another of `codec`: none if those are known to give wrong pictures, to crash, or
/// to be too slow to play.
pub fn most_decoders(gpu: &wgpu::AdapterInfo, codec: VideoCodec) -> usize {
    let driver = driver_version(&gpu.driver);
    let goes_wrong = match (gpu.vendor, gpu.device, driver) {
        // Chromium's 328: NVIDIA's drivers before their 451.48, which Windows has
        // for 27.21.14.5148.
        (NVIDIA, _, Some([_, _, third, fourth])) => (third % 10, fourth) < (4, 5148),
        // Its 352, 353, 354 and 465.
        (INTEL, 0x0166, _) => true,
        (INTEL, 0x8a56, Some([26..=27, ..])) => true,
        (AMD, 0x98e4, Some([24..=27, ..])) => true,
        (INTEL, 0x9a49 | 0x9a78, Some([27, 20, 100, 8439])) => true,
        // Meteor Lake and Arrow Lake: a picture's colors are wrong when it is drawn
        // from the texture that it was decoded to, and right in a copy.
        (INTEL, 0x7d00..=0x7dff | 0xb600..=0xb6ff, _) => true,
        _ => false,
    };
    let goes_wrong_with_it = match codec {
        VideoCodec::H264 => false,
        VideoCodec::Vp9 => goes_wrong_with_vp9(gpu.vendor, gpu.device, driver),
    };
    if goes_wrong || goes_wrong_with_it {
        0
    } else if gpu.vendor == INTEL && is_older_than_xe(&gpu.name) {
        // Its driver crashes when two queues decode, and each decoder has one.
        1
    } else {
        MOST_DECODERS
    }
}

/// Whether those of VP9 alone are, by Chromium's `disable_accelerated_vp9_decode`.
/// AMD's that are too old for VP9 aren't here: their driver says that it has no
/// decoder for it.
fn goes_wrong_with_vp9(vendor: u32, device: u32, driver: Option<[u16; 4]>) -> bool {
    match (vendor, device, driver) {
        // Its 225: Broadwell, Skylake and Cherry Trail do a part of the work on the
        // CPU, or where they draw, and are too slow.
        (INTEL, 0x1600..=0x16ff | 0x1900..=0x19ff | 0x2200..=0x22ff, _) => true,
        // Its 397: it crashes.
        (INTEL, 0x591b, Some([26, 20, 100, 6998])) => true,
        // Its 226, some videos hang, and 406, it doesn't take what it is given.
        (INTEL, _, Some(version)) => {
            version < [21, 20, 16, 4542]
                || ([23, 20, 16, 4974]..=[23, 20, 16, 5044]).contains(&version)
        }
        _ => false,
    }
}

/// Whether one of Intel's GPUs is of the generations before Xe, by its name
/// (GStreamer's `is_intel_gen11_or_older`): `HD Graphics 4600`,
/// `Iris Plus Graphics`, `UHD Graphics 630`. A few of Xe's are `UHD Graphics` too,
/// and taken for older.
fn is_older_than_xe(name: &str) -> bool {
    name.contains("HD") || (name.contains("Iris") && !name.contains("Xe"))
}

/// The four numbers of a driver's version on Windows, if it is known.
fn driver_version(driver: &str) -> Option<[u16; 4]> {
    let numbers: Option<Vec<u16>> = driver.split('.').map(|n| n.parse().ok()).collect();
    let version = numbers?.try_into().ok()?;
    // What wgpu says when Windows doesn't.
    (version != [0; 4]).then_some(version)
}

/// Whether nothing is known to decode well through VA-API on `gpu`, whatever the
/// driver there says of itself: it isn't even loaded.
pub fn has_no_good_vaapi_driver(gpu: &wgpu::AdapterInfo) -> bool {
    // NVIDIA's own driver has none, and one that others made for it by its own way
    // to decode doesn't work in a sandbox. Chromium and Firefox take none either.
    gpu.vendor == NVIDIA
}

/// Whether the VA-API driver that says it is `name` goes wrong: Mesa's before 25.0.5
/// write past the end of an array when a picture has more slices than it has room
/// for, and how many there are is the video's to say (Chromium's
/// `IsMesaGalliumDecodeBlocked`). One whose version can't be read is taken for such.
pub fn vaapi_driver_goes_wrong(name: &str) -> bool {
    const FIXED: [u32; 3] = [25, 0, 5];
    name.starts_with(MESA) && mesa_version(name).is_none_or(|version| version < FIXED)
}

/// Whether `driver` is one that ANGLE draws WebGL well by, as far as is known: not one
/// older than Vulkan 1.3, which are "rarely reliable enough", or that doesn't say which it
/// is (Chromium's `ANGLEVulkanMeetsMinRequirements`).
#[cfg(target_os = "linux")]
pub fn draws_webgl(driver: &viz_platform::linux::VulkanDriver) -> bool {
    driver.version >= (1, 3) && driver.id != 0
}

/// Whether `gpu` is one that ANGLE draws WebGL well by, as far as is known. Of those that
/// Chromium's lists have for Windows, the others have no driver that Viz could draw by
/// either: they are older than Direct3D 12.
#[cfg(windows)]
pub fn draws_webgl(gpu: &wgpu::AdapterInfo) -> bool {
    const VMWARE: u32 = 0x15ad;
    const MATROX: u32 = 0x102b;
    // Its `software_rendering_list.json`'s 68, and `gpu_driver_bug_list.json`'s 86.
    !matches!(gpu.vendor, VMWARE | MATROX)
}

/// What the names of Mesa's VA-API drivers start with.
const MESA: &str = "Mesa Gallium driver ";

/// The version in a name such as `Mesa Gallium driver 25.0.7-2 for AMD Radeon 890M`
/// (Chromium's `ParseMesaGalliumDriverVersion`): none of one that isn't released,
/// `25.0.5-rc1` or `25.1.0-devel`, which may be older than the release's fixes. What
/// a distribution adds is a number, or Arch's `arch1`.
fn mesa_version(name: &str) -> Option<[u32; 3]> {
    let version = name.strip_prefix(MESA)?.split_whitespace().next()?;
    let (version, revision) = match version.split_once('-') {
        Some((version, revision)) => (version, Some(revision)),
        None => (version, None),
    };
    let is_released = revision.is_none_or(|revision| {
        let number = revision.strip_prefix("arch").unwrap_or(revision);
        number.starts_with(|first: char| first.is_ascii_digit())
    });
    let numbers: Option<Vec<u32>> = version.split('.').map(|n| n.parse().ok()).collect();
    match numbers?.as_slice() {
        [major, minor] if is_released => Some([*major, *minor, 0]),
        [major, minor, patch] if is_released => Some([*major, *minor, *patch]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(name: &str, vendor: u32, device: u32, driver: &str) -> wgpu::AdapterInfo {
        let mut gpu = wgpu::AdapterInfo::new(wgpu::DeviceType::Other, wgpu::Backend::Dx12);
        gpu.name = name.into();
        gpu.vendor = vendor;
        gpu.device = device;
        gpu.driver = driver.into();
        gpu
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn webgl_is_drawn_by_vulkan_1_3_that_says_whose_it_is() {
        let draws = |version, id| {
            draws_webgl(&viz_platform::linux::VulkanDriver {
                version,
                id,
                device_uuid: [7; 16],
            })
        };
        assert!(draws((1, 3), 3) && draws((1, 4), 3) && draws((2, 0), 3));
        assert!(!draws((1, 2), 3) && !draws((1, 1), 3) && !draws((0, 9), 3));
        assert!(!draws((1, 4), 0));
    }

    #[cfg(windows)]
    #[test]
    fn webgl_is_drawn_but_by_vmwares_and_matroxs() {
        for (vendor, draws) in [
            (AMD, true),
            (NVIDIA, true),
            (INTEL, true),
            // WARP.
            (0x1414, true),
            (0x15ad, false),
            (0x102b, false),
        ] {
            assert_eq!(
                draws_webgl(&gpu("", vendor, 0x8c, "")),
                draws,
                "{vendor:#x}"
            );
        }
    }

    #[test]
    fn mesa_decodes_from_the_version_that_counts_slices_on() {
        for (version, goes_wrong) in [
            ("25.0.5", false),
            ("25.0.7-2", false),
            ("25.2.8-0ubuntu0.24.04.1", false),
            ("26.3.2", false),
            ("26.0.1-arch1.3", false),
            ("25.1", false),
            ("100.0.0", false),
            ("25.0.4", true),
            ("25.0.4-9", true),
            ("25.0", true),
            ("24.3.9", true),
            ("9.9.9", true),
            // Not released, or not known to be.
            ("25.0.5-rc1", true),
            ("26.0.0-devel", true),
            ("26.0.0-arch", true),
            ("26.0.0-", true),
            ("26.0-rc1", true),
            ("26.0.0rc1", true),
            ("26.0.0.1", true),
            ("26", true),
            ("26..0", true),
            ("99999999999.0.0", true),
            ("", true),
        ] {
            let name = format!("Mesa Gallium driver {version} for AMD Radeon 890M (radeonsi)");
            assert_eq!(vaapi_driver_goes_wrong(&name), goes_wrong, "{version}");
        }
        assert!(vaapi_driver_goes_wrong("Mesa Gallium driver "));
        // Another's versions are its own.
        let intel = "Intel iHD driver for Intel(R) Gen Graphics - 23.1.0 ()";
        assert!(!vaapi_driver_goes_wrong(intel));
    }

    #[test]
    fn nothing_decodes_through_vaapi_on_nvidia() {
        for (vendor, none) in [(NVIDIA, true), (AMD, false), (INTEL, false)] {
            assert_eq!(has_no_good_vaapi_driver(&gpu("", vendor, 0x2206, "")), none);
        }
    }

    /// Some of Intel's GPUs and drivers decode H.264, and go wrong with VP9.
    #[test]
    fn some_gpus_go_wrong_with_vp9_alone() {
        const KABY_LAKE: (&str, u32) = ("Intel(R) HD Graphics 630", 0x591b);
        const XE: (&str, u32) = ("Intel(R) Iris(R) Xe Graphics", 0x9a49);
        const GOOD: &str = "31.0.101.2130";
        for ((name, device), driver, most) in [
            // By their generation, whatever their driver is.
            (("Intel(R) HD Graphics 5500", 0x1616), GOOD, 0),
            (("Intel(R) HD Graphics", 0x1600), "0.0.0.0", 0),
            (("Intel(R) HD Graphics", 0x16ff), GOOD, 0),
            (("Intel(R) HD Graphics 530", 0x1912), GOOD, 0),
            (("Intel(R) HD Graphics", 0x1900), GOOD, 0),
            (("Intel(R) HD Graphics", 0x19ff), GOOD, 0),
            (("Intel(R) HD Graphics 400", 0x22b1), GOOD, 0),
            (("Intel(R) HD Graphics", 0x2200), GOOD, 0),
            (("Intel(R) HD Graphics", 0x22ff), GOOD, 0),
            // Those next to them.
            (("Intel(R) HD Graphics", 0x15ff), GOOD, 1),
            (("Intel(R) HD Graphics", 0x1700), GOOD, 1),
            (("Intel(R) HD Graphics", 0x18ff), GOOD, 1),
            (("Intel(R) HD Graphics", 0x1a00), GOOD, 1),
            (("Intel(R) HD Graphics", 0x21ff), GOOD, 1),
            (("Intel(R) HD Graphics", 0x2300), GOOD, 1),
            (KABY_LAKE, GOOD, 1),
            // By their driver.
            (KABY_LAKE, "20.19.15.5171", 0),
            (KABY_LAKE, "21.20.16.4541", 0),
            (KABY_LAKE, "21.20.16.4542", 1),
            (KABY_LAKE, "23.20.16.4973", 1),
            (KABY_LAKE, "23.20.16.4974", 0),
            (KABY_LAKE, "23.20.16.5018", 0),
            (KABY_LAKE, "23.20.16.5044", 0),
            (KABY_LAKE, "23.20.16.5045", 1),
            (KABY_LAKE, "0.0.0.0", 1),
            // By both.
            (KABY_LAKE, "26.20.100.6997", 1),
            (KABY_LAKE, "26.20.100.6998", 0),
            (KABY_LAKE, "26.20.100.6999", 1),
            (("Intel(R) HD Graphics 630", 0x5912), "26.20.100.6998", 1),
            (XE, GOOD, MOST_DECODERS),
        ] {
            let gpu = gpu(name, INTEL, device, driver);
            let mosts = [VideoCodec::Vp9, VideoCodec::H264].map(|codec| most_decoders(&gpu, codec));
            let of_h264 = if device == XE.1 { MOST_DECODERS } else { 1 };
            assert_eq!(mosts, [most, of_h264], "{name}, {device:#x}, {driver}");
        }
        // Another's numbers mean other GPUs and drivers.
        for (vendor, device, driver) in [
            (AMD, 0x1616, "15.200.1062.1004"),
            (AMD, 0x591b, "26.20.100.6998"),
            (NVIDIA, 0x1912, "31.0.15.4900"),
        ] {
            let gpu = gpu("", vendor, device, driver);
            let most = most_decoders(&gpu, VideoCodec::Vp9);
            assert_eq!(most, MOST_DECODERS, "{vendor:#x}, {device:#x}, {driver}");
        }
    }

    /// Those that go wrong with H.264 do with VP9 as well.
    #[test]
    fn gpus_that_go_wrong_decode_few_videos_or_none() {
        const ANY: usize = MOST_DECODERS;
        for (name, vendor, device, driver, most) in [
            // By their driver, 451.22, 391.35 and 500.49 among them.
            (
                "NVIDIA GeForce RTX 3080",
                0x10de,
                0x2206,
                "27.21.14.5148",
                ANY,
            ),
            ("NVIDIA GeForce RTX 3080", 0x10de, 0x2206, "31.0.15.49", ANY),
            (
                "NVIDIA GeForce GTX 1080",
                0x10de,
                0x1b80,
                "27.21.14.5147",
                0,
            ),
            (
                "NVIDIA GeForce GTX 1080",
                0x10de,
                0x1b80,
                "27.21.14.5122",
                0,
            ),
            (
                "NVIDIA GeForce GTX 1080",
                0x10de,
                0x1b80,
                "23.21.13.9135",
                0,
            ),
            (
                "AMD Radeon(TM) R3 Graphics",
                0x1002,
                0x98e4,
                "23.20.15033.1",
                ANY,
            ),
            (
                "AMD Radeon(TM) R3 Graphics",
                0x1002,
                0x98e4,
                "24.20.13017.1",
                0,
            ),
            (
                "AMD Radeon(TM) R3 Graphics",
                0x1002,
                0x98e4,
                "27.20.1034.6",
                0,
            ),
            (
                "AMD Radeon(TM) R3 Graphics",
                0x1002,
                0x98e4,
                "30.0.14023.1",
                ANY,
            ),
            (
                "AMD Radeon RX 7900 XTX",
                0x1002,
                0x744c,
                "32.0.32031.5009",
                ANY,
            ),
            ("AMD Radeon RX 5700 XT", 0x1002, 0x731f, "27.20.1034.6", ANY),
            ("Intel(R) UHD Graphics", 0x8086, 0x8a56, "25.20.100.6472", 1),
            ("Intel(R) UHD Graphics", 0x8086, 0x8a56, "26.20.100.7263", 0),
            ("Intel(R) UHD Graphics", 0x8086, 0x8a56, "27.20.100.9466", 0),
            ("Intel(R) UHD Graphics", 0x8086, 0x8a56, "30.0.101.1069", 1),
            (
                "Intel(R) Iris(R) Xe Graphics",
                0x8086,
                0x9a49,
                "27.20.100.8439",
                0,
            ),
            (
                "Intel(R) Iris(R) Xe Graphics",
                0x8086,
                0x9a78,
                "27.20.100.8439",
                0,
            ),
            (
                "Intel(R) Iris(R) Xe Graphics",
                0x8086,
                0x9a49,
                "27.20.100.8440",
                ANY,
            ),
            (
                "Intel(R) Iris(R) Xe Graphics",
                0x8086,
                0x9a40,
                "27.20.100.8439",
                ANY,
            ),
            // Whatever their driver is.
            (
                "Intel(R) HD Graphics 4000",
                0x8086,
                0x0166,
                "10.18.10.5161",
                0,
            ),
            (
                "Intel(R) Arc(TM) Graphics",
                0x8086,
                0x7d55,
                "32.0.101.6078",
                0,
            ),
            (
                "Intel(R) Arc(TM) 140T GPU (16GB)",
                0x8086,
                0x7d51,
                "32.0.101.9175",
                0,
            ),
            ("Intel(R) Graphics", 0x8086, 0xb640, "0.0.0.0", 0),
            (
                "Intel(R) Arc(TM) 140V GPU (16GB)",
                0x8086,
                0x64a0,
                "32.0.101.6078",
                ANY,
            ),
            (
                "Intel(R) Arc(TM) B580 Graphics",
                0x8086,
                0xe20b,
                "32.0.101.6078",
                ANY,
            ),
            // By their name.
            (
                "Intel(R) HD Graphics 4600",
                0x8086,
                0x0412,
                "20.19.15.5171",
                1,
            ),
            (
                "Intel(R) Iris(R) Pro Graphics 5200",
                0x8086,
                0x0d26,
                "20.19.15.5171",
                1,
            ),
            (
                "Intel(R) UHD Graphics 630",
                0x8086,
                0x3e92,
                "31.0.101.2130",
                1,
            ),
            (
                "Intel(R) Iris(R) Plus Graphics",
                0x8086,
                0x8a52,
                "31.0.101.2130",
                1,
            ),
            (
                "AMD Radeon HD 8400",
                0x1002,
                0x9830,
                "15.200.1062.1004",
                ANY,
            ),
            // Their driver isn't known, nor to go wrong.
            ("NVIDIA GeForce GTX 1080", 0x10de, 0x1b80, "0.0.0.0", ANY),
            ("NVIDIA GeForce GTX 1080", 0x10de, 0x1b80, "NVIDIA", ANY),
        ] {
            let gpu = gpu(name, vendor, device, driver);
            let of_h264 = most_decoders(&gpu, VideoCodec::H264);
            assert_eq!(of_h264, most, "{name}, {device:#x}, {driver}");
            let of_vp9 = most_decoders(&gpu, VideoCodec::Vp9);
            assert!(of_vp9 <= most, "{name}, {device:#x}, {driver}");
        }
    }
}
