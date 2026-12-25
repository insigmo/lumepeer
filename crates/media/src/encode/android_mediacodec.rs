//! The phone's own H.264 encoder, through `MediaCodec` (ADR 0212).
//!
//! Driven one picture at a time: a frame goes in and its bitstream is waited
//! for, which is what [`VideoEncoder::encode`] promises. The codec is asked for
//! no B-frames and a latency of one picture, or it would hold frames back.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ndk::media::media_codec::{
    DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection,
};
use ndk::media::media_format::MediaFormat;

use super::nv12::bgra_to_nv12;
use super::{EncodedFrame, EncoderConfig, EncoderKind, VideoCodec, VideoEncoder, h264_sps};
use crate::capture::{Frame, PixelFormat};
use crate::error::{MediaError, Result};

const H264: &str = "video/avc";
/// `COLOR_FormatYUV420SemiPlanar`: NV12.
const COLOR_NV12: i32 = 21;
/// `BITRATE_MODE_CBR`.
const BITRATE_CBR: i32 = 2;
/// `COLOR_STANDARD_BT601_NTSC` and `COLOR_RANGE_LIMITED`: what `nv12` makes.
const STANDARD_BT601: i32 = 4;
const RANGE_LIMITED: i32 = 2;
/// `COLOR_TRANSFER_SDR_VIDEO`.
const TRANSFER_SDR: i32 = 3;
/// Seconds between intra frames nobody asked for: the guest asks when it needs
/// one, and an unasked one is the most expensive picture in the stream.
const KEYFRAME_INTERVAL_SECS: i32 = 3_600;
const BITS_PER_KBIT: u32 = 1_000;
/// Pictures a second the codec is told to be ready for.
const OPERATING_RATE: i32 = 120;
/// How long one picture may take. The first after opening takes the longest.
const PATIENCE: Duration = Duration::from_millis(500);

/// `AMEDIACODEC_BUFFER_FLAG_KEY_FRAME` and `..._CODEC_CONFIG`.
const FLAG_KEYFRAME: u32 = 1;
const FLAG_CONFIG: u32 = 2;

/// How the encoders are called that Android itself brings, which run on the
/// processor.
const SOFTWARE: [&str; 2] = ["c2.android.", "OMX.google."];

/// Whether this phone encodes what `config` asks for in hardware, tried once
/// with a real picture.
pub(super) fn hardware_available(config: EncoderConfig) -> bool {
    static H264_WORKS: OnceLock<bool> = OnceLock::new();
    config.codec == VideoCodec::H264
        && *H264_WORKS.get_or_init(|| {
            let grey = Frame::cpu(320, 240, PixelFormat::Bgra8, 0, vec![0x80; 320 * 240 * 4]);
            let tried = MediaCodecEncoder::new(EncoderConfig {
                codec: VideoCodec::H264,
                ..EncoderConfig::default()
            })
            .and_then(|mut encoder| encoder.encode(&grey));
            match tried {
                Ok(encoded) => encoded.keyframe,
                Err(error) => {
                    tracing::warn!(%error, "this phone's H.264 encoder does not work");
                    false
                }
            }
        })
}

/// The phone's H.264 encoder.
pub struct MediaCodecEncoder {
    config: EncoderConfig,
    /// Opened with the first frame, whose size it needs.
    open: Option<Open>,
    force_keyframe: bool,
    last_pts: i64,
}

struct Open {
    codec: MediaCodec,
    width: u32,
    height: u32,
    /// Bytes from one row to the next in the buffers the codec takes.
    stride: usize,
    /// Rows from the luma plane to the chroma plane in them.
    slice_height: usize,
    /// SPS and PPS, which the codec hands out once and a guest needs with
    /// every intra frame.
    parameter_sets: Vec<u8>,
}

impl std::fmt::Debug for MediaCodecEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaCodecEncoder")
            .field("config", &self.config)
            .field("open", &self.open.is_some())
            .finish_non_exhaustive()
    }
}

// SAFETY: `AMediaCodec` may be used from any thread, one at a time, which is
// what the `&mut self` of every method here gives. The bindings leave it out
// only because the type holds a raw pointer.
unsafe impl Send for Open {}

impl Drop for Open {
    fn drop(&mut self) {
        // Deleted by the binding right after; stopped first so that nothing
        // is still being encoded into buffers that go away.
        let _ = self.codec.stop();
    }
}

fn refused(what: &str, error: impl std::fmt::Display) -> MediaError {
    MediaError::Encode(format!("MediaCodec {what}: {error}"))
}

fn bits(bitrate_kbps: u32) -> i32 {
    i32::try_from(bitrate_kbps.saturating_mul(BITS_PER_KBIT)).unwrap_or(i32::MAX)
}

impl Open {
    fn new(width: u32, height: u32, config: EncoderConfig) -> Result<Self> {
        let codec = MediaCodec::from_encoder_type(H264)
            .ok_or_else(|| MediaError::EncoderUnavailable("no H.264 encoder".to_owned()))?;
        let name = codec
            .name()
            .map_err(|error| refused("has no name", error))?;
        // The best one comes first. A build for trying things out takes any,
        // because an emulator has no other.
        if !cfg!(debug_assertions) && SOFTWARE.iter().any(|prefix| name.starts_with(prefix)) {
            return Err(MediaError::EncoderUnavailable(format!(
                "{name} would run on the processor"
            )));
        }
        let mut format = MediaFormat::new();
        format.set_str("mime", H264);
        for (key, value) in [
            ("width", i32::try_from(width).unwrap_or(i32::MAX)),
            ("height", i32::try_from(height).unwrap_or(i32::MAX)),
            ("color-format", COLOR_NV12),
            ("bitrate", bits(config.bitrate_kbps)),
            ("bitrate-mode", BITRATE_CBR),
            ("frame-rate", i32::from(config.fps)),
            ("i-frame-interval", KEYFRAME_INTERVAL_SECS),
            ("max-bframes", 0),
            ("latency", 1),
            // Realtime, and at a pace that keeps the codec's clock up: one
            // that idles between pictures takes far longer for each.
            ("priority", 0),
            ("operating-rate", OPERATING_RATE),
            ("color-standard", STANDARD_BT601),
            ("color-range", RANGE_LIMITED),
            ("color-transfer", TRANSFER_SDR),
        ] {
            format.set_i32(key, value);
        }
        codec
            .configure(&format, None, MediaCodecDirection::Encoder)
            .map_err(|error| refused("refused the format", error))?;
        codec.start().map_err(|error| refused("start", error))?;
        let taken = codec.input_format();
        let rows = |key: &str, least: u32| {
            taken
                .i32(key)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(0)
                .max(least as usize)
        };
        let stride = rows("stride", width);
        let slice_height = rows("slice-height", height);
        tracing::info!(
            name,
            width,
            height,
            stride,
            slice_height,
            "H.264 encoder opened"
        );
        Ok(Self {
            codec,
            width,
            height,
            stride,
            slice_height,
            parameter_sets: Vec::new(),
        })
    }

    /// Hands the codec one NV12 picture.
    fn put(&self, nv12: &[u8], pts: i64) -> Result<()> {
        let DequeuedInputBufferResult::Buffer(mut buffer) = self
            .codec
            .dequeue_input_buffer(PATIENCE)
            .map_err(|error| refused("gave no input buffer", error))?
        else {
            return Err(refused("gave no input buffer", "timed out"));
        };
        let width = self.width as usize;
        let height = self.height as usize;
        let room = buffer.buffer_mut();
        // The last row needs no padding after it.
        let size = self.stride * (self.slice_height + height / 2 - 1) + width;
        let room = room
            .get_mut(..size)
            .ok_or_else(|| refused("input buffer", "smaller than its own layout"))?;
        let (luma, chroma) = nv12.split_at(width * height);
        for (first, plane) in [(0, luma), (self.slice_height, chroma)] {
            for (row, pixels) in plane.chunks_exact(width).enumerate() {
                let start = (first + row) * self.stride;
                for (into, from) in room[start..start + width].iter_mut().zip(pixels) {
                    into.write(*from);
                }
            }
        }
        self.codec
            .queue_input_buffer(buffer, 0, size, pts.unsigned_abs(), 0)
            .map_err(|error| refused("took no picture", error))
    }

    /// Waits for the bitstream of the picture handed in last.
    fn take(&mut self) -> Result<(Vec<u8>, bool)> {
        let until = Instant::now() + PATIENCE;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(refused("gave no picture", "timed out"));
            }
            let DequeuedOutputBufferInfoResult::Buffer(buffer) = self
                .codec
                .dequeue_output_buffer(left)
                .map_err(|error| refused("gave no picture", error))?
            else {
                continue;
            };
            let flags = buffer.info().flags();
            let data = buffer.buffer().to_vec();
            self.codec
                .release_output_buffer(buffer, false)
                .map_err(|error| refused("took no buffer back", error))?;
            if flags & FLAG_CONFIG != 0 {
                self.parameter_sets = h264_sps::without_reordering(&data).unwrap_or(data);
                continue;
            }
            let keyframe = flags & FLAG_KEYFRAME != 0;
            return Ok(if keyframe {
                ([self.parameter_sets.as_slice(), &data].concat(), true)
            } else {
                (data, false)
            });
        }
    }
}

impl MediaCodecEncoder {
    /// An encoder that opens with its first frame.
    ///
    /// # Errors
    /// [`MediaError::EncoderUnavailable`] for a codec other than H.264.
    pub fn new(config: EncoderConfig) -> Result<Self> {
        if config.codec != VideoCodec::H264 {
            return Err(MediaError::EncoderUnavailable(format!(
                "MediaCodec is not used for {:?}",
                config.codec
            )));
        }
        Ok(Self {
            config,
            open: None,
            force_keyframe: false,
            last_pts: -1,
        })
    }

    fn set(&self, key: &str, value: i32) -> Result<()> {
        let Some(open) = &self.open else {
            return Ok(());
        };
        let mut format = MediaFormat::new();
        format.set_i32(key, value);
        open.codec
            .set_parameters(format)
            .map_err(|error| refused(key, error))
    }

    fn encode_opened(&mut self, frame: &Frame) -> Result<EncodedFrame> {
        let (nv12, width, height) = bgra_to_nv12(frame)?;
        if !matches!(&self.open, Some(open) if (open.width, open.height) == (width, height)) {
            // A new codec begins with an intra frame. The old one goes first:
            // a phone has few of them.
            self.open = None;
            self.open = Some(Open::new(width, height, self.config)?);
            self.force_keyframe = false;
        }
        if std::mem::take(&mut self.force_keyframe) {
            self.set("request-sync", 0)?;
        }
        // Never the same time twice: the codec would throw the picture away.
        let pts = i64::try_from(frame.timestamp_us)
            .unwrap_or(i64::MAX)
            .max(self.last_pts + 1);
        self.last_pts = pts;
        let Some(open) = &mut self.open else {
            return Err(refused("is not open", "no frame"));
        };
        open.put(&nv12, pts)?;
        let (data, keyframe) = open.take()?;
        Ok(EncodedFrame {
            keyframe,
            timestamp_us: frame.timestamp_us,
            data,
        })
    }
}

impl VideoEncoder for MediaCodecEncoder {
    fn encode(&mut self, frame: &Frame) -> Result<EncodedFrame> {
        let encoded = self.encode_opened(frame);
        if encoded.is_err() {
            // A picture that comes out late would be taken for the next one
            // from then on. The next frame opens a new codec.
            self.open = None;
        }
        encoded
    }

    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<()> {
        if bitrate_kbps != self.config.bitrate_kbps {
            self.set("video-bitrate", bits(bitrate_kbps))?;
            self.config.bitrate_kbps = bitrate_kbps;
        }
        Ok(())
    }

    fn request_keyframe(&mut self) -> Result<()> {
        self.force_keyframe = true;
        Ok(())
    }

    fn kind(&self) -> EncoderKind {
        EncoderKind::Hardware
    }
}
