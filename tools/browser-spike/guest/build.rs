//! Takes the picture's reassembly out of `crates/net` as it stands, so the
//! spike measures the product's own code and shows what stops that code from
//! running in a browser: `std::time::Instant` and nothing else.

use std::path::Path;

fn main() {
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    for name in ["fec.rs", "video_datagram.rs"] {
        let path = Path::new("../../../crates/net/src").join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let source = std::fs::read_to_string(&path)
            .expect("the net crate's source")
            .replace("\r\n", "\n");
        let body = source
            .split("#[cfg(test)]\nmod tests")
            .next()
            .expect("a file has a beginning")
            .lines()
            .filter(|line| !line.starts_with("//!"))
            .collect::<Vec<_>>()
            .join("\n")
            .replace(
                "use std::time::{Duration, Instant};",
                "use web_time::{Duration, Instant};",
            )
            .replace("use crate::fec;", "use super::fec;");
        std::fs::write(Path::new(&out).join(name), body).expect("OUT_DIR is writable");
    }
}
