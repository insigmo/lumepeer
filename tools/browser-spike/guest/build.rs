//! Takes the picture's reassembly out of `crates/net` as it stands, so the
//! spike measures the product's own code. The rest of that crate needed more
//! than the spike gave it before it ran in a browser (ADR 0201).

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
            .replace("use crate::fec;", "use super::fec;");
        std::fs::write(Path::new(&out).join(name), body).expect("OUT_DIR is writable");
    }
}
