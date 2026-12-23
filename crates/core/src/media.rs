//! What travels on `rd/media/1` once it is encoded.
//!
//! Plain data with no codec behind it, so a guest that hands the bitstream to
//! somebody else's decoder — a browser's, a phone's — needs none of
//! `lumepeer-media` to name it (ADR 0201). `lumepeer-media` re-exports both
//! where it produces them.

/// One encoded video frame.
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    /// Whether this frame can be decoded without previous frames.
    pub keyframe: bool,
    /// Monotonic timestamp in microseconds, copied from the capture frame.
    pub timestamp_us: u64,
    /// Bitstream bytes.
    pub data: Vec<u8>,
}

/// One encoded audio chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChunk {
    /// Encoded Opus payload.
    pub data: Vec<u8>,
    /// Monotonic capture timestamp in microseconds.
    pub timestamp_us: u64,
}
