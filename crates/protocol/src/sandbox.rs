//! A document's and a frame's sandbox flags (HTML's sandboxing flag set,
//! Chromium's `network::mojom::WebSandboxFlags`), re-exported from
//! [`site::sandbox`] (with its [`crate::MaxWireLen`] registered in `bounded`).

pub use site::sandbox::{ParsedSandbox, SandboxFlags, is_token, parse};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MaxWireLen;

    #[test]
    fn sandbox_flags_wire_roundtrip_stays_within_max_wire_len() {
        for flags in [
            SandboxFlags::NONE,
            SandboxFlags::ALL,
            parse("allow-scripts allow-same-origin").flags,
        ] {
            let mut bytes = Vec::new();
            ipc::codec::encode(&flags, &mut ipc::codec::NoRegions, &mut bytes).expect("encode");
            assert!(bytes.len() <= SandboxFlags::MAX_WIRE_LEN);
            let decoded: SandboxFlags =
                ipc::codec::decode(&bytes, &mut ipc::codec::NoRegions).expect("decode");
            assert_eq!(decoded, flags);
        }
    }
}
