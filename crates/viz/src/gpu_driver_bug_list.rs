//! The GPUs and drivers that are known to go wrong as they decode a video, in ways
//! that nothing else would tell of: what is decoded isn't checked (Chromium's
//! `gpu::GpuDriverBugList`).
//!
//! They are Direct3D 12's. Chromium decodes by Direct3D 11, and doesn't on those
//! that its `disable_d3d11_video_decoder` is for: they are here too, as the same
//! parts of a driver decode for both.

use crate::video_decoders::MOST_DECODERS;

const AMD: u32 = 0x1002;
const NVIDIA: u32 = 0x10de;
const INTEL: u32 = 0x8086;

/// How many decoders there may be at once on `gpu`: none if they are known to
/// give wrong pictures, or to crash.
pub fn most_decoders(gpu: &wgpu::AdapterInfo) -> usize {
    let goes_wrong = match (gpu.vendor, gpu.device, driver_version(&gpu.driver)) {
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
    if goes_wrong {
        0
    } else if gpu.vendor == INTEL && is_older_than_xe(&gpu.name) {
        // Its driver crashes when two queues decode, and each decoder has one.
        1
    } else {
        MOST_DECODERS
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

#[cfg(test)]
mod tests {
    use super::*;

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
            let mut gpu = wgpu::AdapterInfo::new(wgpu::DeviceType::Other, wgpu::Backend::Dx12);
            gpu.name = name.into();
            gpu.vendor = vendor;
            gpu.device = device;
            gpu.driver = driver.into();
            assert_eq!(most_decoders(&gpu), most, "{name}, {device:#x}, {driver}");
        }
    }
}
