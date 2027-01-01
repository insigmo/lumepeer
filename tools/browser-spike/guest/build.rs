//! Takes the picture's reassembly out of `crates/knocknock` as it stands, so
//! the spike measures the product's own code. The rest of the network code
//! needed more than the spike gave it before it ran in a browser (ADR 0201).

use std::path::Path;

fn main() {
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    for name in ["fec.rs", "video_datagram.rs"] {
        let path = Path::new("../../../crates/knocknock/src").join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let source = std::fs::read_to_string(&path)
            .expect("the transport crate's source")
            .replace("\r\n", "\n");
        let body = source
            .split("#[cfg(test)]\nmod tests")
            .next()
            .expect("a file has a beginning")
            .lines()
            .filter(|line| !line.starts_with("//!"))
            .collect::<Vec<_>>()
            .join("\n")
            .replace("use crate::fec;", "use super::fec;")
            // The one constant it takes from its crate, which the core holds
            // too and a test keeps equal.
            .replace("use crate::constants::", "use lumepeer_core::constants::");
        std::fs::write(Path::new(&out).join(name), body).expect("OUT_DIR is writable");
    }
}
