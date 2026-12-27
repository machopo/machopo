//! The renderer's policy as machopo has it: `pub mod linux` of `renderer_sandbox.rs`, copied out.
fn main() {
    let from = "../../../../crates/shell/src/renderer_sandbox.rs";
    println!("cargo:rerun-if-changed={from}");
    let text = std::fs::read_to_string(from).unwrap();
    let start = text.find("pub mod linux {").unwrap();
    let end = start + text[start..].find("\n}\n").unwrap() + 3;
    std::fs::write(format!("{}/policy.rs", std::env::var("OUT_DIR").unwrap()), &text[start..end]).unwrap();
}
