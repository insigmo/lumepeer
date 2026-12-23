//! The picture on QUIC datagrams (ADR 0189): one encoded frame cut into equal
//! shards, Reed–Solomon parity per block of shards, and the guest's
//! reassembly back into frames, in order.
//!
//! The stream path (`crate::media`) stalls every later frame for a round trip
//! behind one lost packet. Here a lost packet costs nothing when a block's
//! parity covers it, and only its own frame when not: [`Reassembler`] hands
//! every frame on the moment it and all frames before it are settled, and
//! declares a frame lost — rather than waiting for it — once a later frame has
//! started arriving and [`REORDER_BUDGET`] more brought nothing.
//!
//! Every datagram is untrusted input. The header is checked against itself
//! and against the frame's first datagram before anything is stored (only a
//! smaller cut of the same frame, sent again after the datagrams shrank, may
//! replace it), and what a guest holds is bounded by [`MAX_FRAMES_AHEAD`]
//! frames and [`MAX_REASSEMBLY_BYTES`], so a host that sends garbage costs
//! its own guest a picture and nothing else.

use std::collections::BTreeMap;

use lumepeer_core::clock::{Duration, Instant};
use lumepeer_core::constants::MAX_MEDIA_FRAME_BYTES;

use crate::fec;

/// First byte of every picture datagram: the layout below.
pub const DATAGRAM_VIDEO_VERSION: u8 = 1;
/// Bytes of the header in front of every shard.
///
/// `version u8 · frame id u64 · flags u8 · timestamp µs u64 · frame length u32
/// · block u16 · blocks u16 · shard u8 · data shards u8 · parity shards u8`,
/// little endian.
pub const DATAGRAM_HEADER_BYTES: usize = 29;
/// Most data shards in one block. A frame with more is cut into several
/// blocks, so a keyframe's parity is not one 200-shard matrix to invert.
pub const MAX_BLOCK_DATA_SHARDS: usize = 64;
/// Most parity shards one block may carry: as many as its data, at most.
pub const MAX_BLOCK_PARITY_SHARDS: usize = 64;
/// Smallest shard a frame larger than it may be cut into. A host whose path
/// cannot carry this much in one datagram stays on the stream.
pub const MIN_SHARD_BYTES: usize = 256;
/// Parity, in permille of the data, before the host has measured its link.
/// Sunshine's default.
pub const PARITY_START_PERMILLE: u32 = 200;
/// Least parity, on a link that loses nothing.
pub const PARITY_MIN_PERMILLE: u32 = 100;
/// Most parity, on a link that loses a tenth of its packets or more.
pub const PARITY_MAX_PERMILLE: u32 = 500;
/// How long a frame that cannot be completed yet is waited for once a later
/// frame has started arriving: the reordering a path may do, and nothing more
/// (ADR 0189 decision 4).
pub const REORDER_BUDGET: Duration = Duration::from_millis(30);
/// How long an incomplete frame is waited for when nothing at all arrives
/// after it — the last change before a still screen. Longer than a round
/// trip, since the host's congestion window may be what holds its last shards.
pub const STALL_BUDGET: Duration = Duration::from_millis(300);
/// Frames ahead of the one being waited for that are held at all.
pub const MAX_FRAMES_AHEAD: u64 = 128;
/// Shard bytes held across every frame being reassembled.
pub const MAX_REASSEMBLY_BYTES: usize = 32 * 1024 * 1024;

const FLAG_KEYFRAME: u8 = 0b0000_0001;

/// Parity, in permille of the data, for a link that loses `loss_permille` of
/// the host's packets: 10 % plus four times the loss, between
/// [`PARITY_MIN_PERMILLE`] and [`PARITY_MAX_PERMILLE`] (ADR 0189 decision 2).
#[must_use]
pub fn parity_permille(loss_permille: u32) -> u32 {
    PARITY_MIN_PERMILLE
        .saturating_add(loss_permille.saturating_mul(4))
        .min(PARITY_MAX_PERMILLE)
}

/// The parity one frame is sent with: a keyframe is what a guest that lost
/// a frame waits for, and losing it too costs another round trip and
/// another keyframe, so it carries twice the path's parity, still capped at
/// [`PARITY_MAX_PERMILLE`] (ADR 0189 decision 3).
#[must_use]
pub fn frame_parity_permille(path_permille: u32, keyframe: bool) -> u32 {
    if keyframe {
        path_permille.saturating_mul(2).min(PARITY_MAX_PERMILLE)
    } else {
        path_permille
    }
}

/// One datagram's header, as read off the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    frame: u64,
    keyframe: bool,
    timestamp_us: u64,
    length: usize,
    block: usize,
    blocks: usize,
    shard: usize,
    data_shards: usize,
    parity_shards: usize,
}

/// How a frame of `length` bytes is cut with shards of `shard` bytes:
/// `(data shards, blocks)`.
const fn layout(length: usize, shard: usize) -> (usize, usize) {
    let data = length.div_ceil(shard);
    (data, data.div_ceil(MAX_BLOCK_DATA_SHARDS))
}

/// The first data shard of `block` and how many it holds, for a frame of
/// `data` data shards in `blocks` near-equal blocks.
const fn block_span(data: usize, blocks: usize, block: usize) -> (usize, usize) {
    let base = data / blocks;
    let extra = data % blocks;
    let start = block * base + if block < extra { block } else { extra };
    (start, base + if block < extra { 1 } else { 0 })
}

/// Parity shards for a block of `data_shards` at `permille`: rounded up, at
/// least one, at most [`MAX_BLOCK_PARITY_SHARDS`].
fn parity_shards(data_shards: usize, permille: u32) -> usize {
    let permille = usize::try_from(permille).unwrap_or(usize::MAX);
    data_shards
        .saturating_mul(permille)
        .div_ceil(1000)
        .clamp(1, MAX_BLOCK_PARITY_SHARDS)
}

impl Header {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "every field is bounded by `packetise` before it is written"
    )]
    fn write(&self, out: &mut Vec<u8>) {
        out.push(DATAGRAM_VIDEO_VERSION);
        out.extend_from_slice(&self.frame.to_le_bytes());
        out.push(if self.keyframe { FLAG_KEYFRAME } else { 0 });
        out.extend_from_slice(&self.timestamp_us.to_le_bytes());
        out.extend_from_slice(&(self.length as u32).to_le_bytes());
        out.extend_from_slice(&(self.block as u16).to_le_bytes());
        out.extend_from_slice(&(self.blocks as u16).to_le_bytes());
        out.push(self.shard as u8);
        out.push(self.data_shards as u8);
        out.push(self.parity_shards as u8);
    }

    /// Parses and checks one datagram's header against itself: `None` for
    /// anything a well-behaved host could not have sent.
    fn read(datagram: &[u8]) -> Option<(Self, &[u8])> {
        let (head, shard) = datagram.split_at_checked(DATAGRAM_HEADER_BYTES)?;
        if head[0] != DATAGRAM_VIDEO_VERSION || shard.is_empty() {
            return None;
        }
        let u64_at = |at: usize| Some(u64::from_le_bytes(head.get(at..at + 8)?.try_into().ok()?));
        let u16_at = |at: usize| {
            Some(usize::from(u16::from_le_bytes(
                head.get(at..at + 2)?.try_into().ok()?,
            )))
        };
        let length =
            usize::try_from(u32::from_le_bytes(head.get(18..22)?.try_into().ok()?)).ok()?;
        let header = Self {
            frame: u64_at(1)?,
            keyframe: head[9] & FLAG_KEYFRAME != 0,
            timestamp_us: u64_at(10)?,
            length,
            block: u16_at(22)?,
            blocks: u16_at(24)?,
            shard: usize::from(head[26]),
            data_shards: usize::from(head[27]),
            parity_shards: usize::from(head[28]),
        };
        if length == 0
            || length > MAX_MEDIA_FRAME_BYTES
            || shard.len() < MIN_SHARD_BYTES.min(length)
        {
            return None;
        }
        let (data, blocks) = layout(length, shard.len());
        if header.blocks != blocks || header.block >= blocks {
            return None;
        }
        let (_, expected) = block_span(data, blocks, header.block);
        if header.data_shards != expected
            || header.parity_shards == 0
            || header.parity_shards > MAX_BLOCK_PARITY_SHARDS
            || header.shard >= header.data_shards + header.parity_shards
        {
            return None;
        }
        Some((header, shard))
    }
}

/// Cuts one encoded frame into the datagrams that carry it, parity included,
/// in the order they go on the wire.
///
/// `max_datagram` is what the connection takes right now
/// (`max_datagram_size`); shards are as large as it allows, or as the frame
/// if that is smaller. Blocks are interleaved — the first shard of every
/// block, then the second — so a burst of losses is spread across blocks
/// rather than taking one whole (ADR 0189 decision 2).
///
/// `None` when the frame is empty or over [`MAX_MEDIA_FRAME_BYTES`], or the
/// datagram has no room for a [`MIN_SHARD_BYTES`] shard.
#[must_use]
pub fn packetise(
    frame: u64,
    keyframe: bool,
    timestamp_us: u64,
    data: &[u8],
    max_datagram: usize,
    parity_permille: u32,
) -> Option<Vec<Vec<u8>>> {
    let length = data.len();
    let room = max_datagram.checked_sub(DATAGRAM_HEADER_BYTES)?;
    if length == 0 || length > MAX_MEDIA_FRAME_BYTES || room < MIN_SHARD_BYTES {
        return None;
    }
    let shard_bytes = room.min(length);
    let (data_shards, blocks) = layout(length, shard_bytes);

    let mut per_block: Vec<Vec<Vec<u8>>> = Vec::with_capacity(blocks);
    for block in 0..blocks {
        let (start, count) = block_span(data_shards, blocks, block);
        let shards: Vec<Vec<u8>> = (start..start + count)
            .map(|i| {
                let from = i * shard_bytes;
                let to = (from + shard_bytes).min(length);
                let mut shard = data[from..to].to_vec();
                shard.resize(shard_bytes, 0);
                shard
            })
            .collect();
        let refs: Vec<&[u8]> = shards.iter().map(Vec::as_slice).collect();
        let parity = fec::parity(&refs, parity_shards(count, parity_permille))?;
        let mut all = shards;
        all.extend(parity);
        per_block.push(all);
    }

    let widest = per_block.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = Vec::with_capacity(per_block.iter().map(Vec::len).sum());
    for shard in 0..widest {
        for (block, shards) in per_block.iter().enumerate() {
            let Some(bytes) = shards.get(shard) else {
                continue;
            };
            let (_, count) = block_span(data_shards, blocks, block);
            let mut datagram = Vec::with_capacity(DATAGRAM_HEADER_BYTES + shard_bytes);
            Header {
                frame,
                keyframe,
                timestamp_us,
                length,
                block,
                blocks,
                shard,
                data_shards: count,
                parity_shards: shards.len() - count,
            }
            .write(&mut datagram);
            datagram.extend_from_slice(bytes);
            out.push(datagram);
        }
    }
    Some(out)
}

/// What [`Reassembler::poll`] hands on, in frame order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// A whole frame, exactly as the host's encoder made it.
    Frame {
        /// The frame's id: the count of frames the host had sent, with it.
        id: u64,
        /// Whether it is an intra frame.
        keyframe: bool,
        /// The host's capture timestamp.
        timestamp_us: u64,
        /// The encoded bitstream.
        data: Vec<u8>,
    },
    /// Frames `first..=last` could not be completed and never will be.
    Lost {
        /// The first frame lost.
        first: u64,
        /// The last frame lost.
        last: u64,
    },
}

/// Counters for the guest's log and statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReassemblyStats {
    /// Datagrams accepted.
    pub packets: u64,
    /// Datagrams refused: malformed, inconsistent with their frame, or over
    /// the memory bound.
    pub rejected: u64,
    /// Datagrams for a frame already handed on or given up.
    pub late: u64,
    /// Data shards rebuilt from parity.
    pub recovered: u64,
    /// Frames handed on whole.
    pub frames: u64,
    /// Frames declared lost.
    pub lost: u64,
}

/// One block of one frame while its shards arrive.
#[derive(Debug)]
struct BlockAssembly {
    data_shards: usize,
    shards: Vec<Option<Vec<u8>>>,
    have: usize,
}

/// One frame while its datagrams arrive.
#[derive(Debug)]
struct Assembly {
    keyframe: bool,
    timestamp_us: u64,
    length: usize,
    shard_bytes: usize,
    blocks: usize,
    first_seen: Instant,
    last_seen: Instant,
    pending: BTreeMap<usize, BlockAssembly>,
    /// Each block's data once it is whole, in block order.
    decoded: Vec<Option<Vec<u8>>>,
    done: usize,
}

impl Assembly {
    /// An empty frame for the cut `header` belongs to, first seen at
    /// `first_seen`.
    fn new(header: &Header, shard_bytes: usize, first_seen: Instant) -> Self {
        Self {
            keyframe: header.keyframe,
            timestamp_us: header.timestamp_us,
            length: header.length,
            shard_bytes,
            blocks: header.blocks,
            first_seen,
            last_seen: first_seen,
            pending: BTreeMap::new(),
            decoded: vec![None; header.blocks],
            done: 0,
        }
    }

    fn complete(&self) -> bool {
        self.done == self.blocks
    }

    /// Shard bytes this frame holds right now.
    fn held(&self) -> usize {
        let pending: usize = self
            .pending
            .values()
            .map(|block| block.have * self.shard_bytes)
            .sum();
        let decoded: usize = self.decoded.iter().flatten().map(Vec::len).sum();
        pending + decoded
    }

    fn into_data(self) -> Vec<u8> {
        let mut data: Vec<u8> = self.decoded.into_iter().flatten().flatten().collect();
        data.truncate(self.length);
        data
    }
}

/// The guest's half of the datagram path: datagrams in, whole frames out, in
/// order (ADR 0189).
#[derive(Debug)]
pub struct Reassembler {
    /// The frame being waited for.
    next: u64,
    /// Frames from `next` on with at least one datagram in.
    frames: BTreeMap<u64, Assembly>,
    /// Shard bytes held across `frames`.
    bytes: usize,
    /// A datagram arrived so far ahead that everything before this must be
    /// given up.
    skip_to: u64,
    stats: ReassemblyStats,
}

impl Reassembler {
    /// Starts waiting for frame `first`: one past the last frame the stream
    /// carried before the switch.
    #[must_use]
    pub const fn new(first: u64) -> Self {
        Self {
            next: first,
            frames: BTreeMap::new(),
            bytes: 0,
            skip_to: first,
            stats: ReassemblyStats {
                packets: 0,
                rejected: 0,
                late: 0,
                recovered: 0,
                frames: 0,
                lost: 0,
            },
        }
    }

    /// The newest frame id up to which every frame is settled — handed on or
    /// declared lost. What the guest acknowledges (ADR 0189 decision 5).
    #[must_use]
    pub const fn settled(&self) -> u64 {
        self.next.saturating_sub(1)
    }

    /// Counters so far.
    #[must_use]
    pub const fn stats(&self) -> ReassemblyStats {
        self.stats
    }

    /// Takes one datagram that arrived at `now`.
    pub fn push(&mut self, datagram: &[u8], now: Instant) {
        let Some((header, shard)) = Header::read(datagram) else {
            self.stats.rejected += 1;
            return;
        };
        if header.frame < self.next.max(self.skip_to) {
            self.stats.late += 1;
            return;
        }
        if header.frame - self.next >= MAX_FRAMES_AHEAD {
            // Everything this far behind will not be waited for: the newest
            // frames are what matters, and only a keyframe can follow a gap.
            self.skip_to = self.skip_to.max(header.frame + 1 - MAX_FRAMES_AHEAD);
        }
        if self.bytes.saturating_add(shard.len()) > MAX_REASSEMBLY_BYTES {
            self.stats.rejected += 1;
            return;
        }

        let assembly = self
            .frames
            .entry(header.frame)
            .or_insert_with(|| Assembly::new(&header, shard.len(), now));
        if assembly.keyframe != header.keyframe
            || assembly.timestamp_us != header.timestamp_us
            || assembly.length != header.length
        {
            self.stats.rejected += 1;
            return;
        }
        if shard.len() < assembly.shard_bytes && !assembly.complete() {
            // The host cut this frame again, smaller: the connection's
            // datagrams shrank under it. The new cut replaces what the first
            // one brought, and the first one's stragglers are refused below.
            self.bytes = self.bytes.saturating_sub(assembly.held());
            *assembly = Assembly::new(&header, shard.len(), assembly.first_seen);
        }
        if assembly.shard_bytes != shard.len() || assembly.blocks != header.blocks {
            self.stats.rejected += 1;
            return;
        }
        assembly.last_seen = now;
        if assembly.decoded[header.block].is_some() {
            // Parity behind a block that is already whole.
            self.stats.late += 1;
            return;
        }
        let total = header.data_shards + header.parity_shards;
        let block = assembly
            .pending
            .entry(header.block)
            .or_insert_with(|| BlockAssembly {
                data_shards: header.data_shards,
                shards: vec![None; total],
                have: 0,
            });
        if block.data_shards != header.data_shards || block.shards.len() != total {
            self.stats.rejected += 1;
            return;
        }
        self.stats.packets += 1;
        if block.shards[header.shard].is_some() {
            return;
        }
        block.shards[header.shard] = Some(shard.to_vec());
        block.have += 1;
        self.bytes += shard.len();
        if block.have < block.data_shards {
            return;
        }

        // Enough of the block is in: rebuild what is missing and keep only
        // the data.
        let Some(mut block) = assembly.pending.remove(&header.block) else {
            return;
        };
        let missing = block.shards[..block.data_shards]
            .iter()
            .filter(|shard| shard.is_none())
            .count();
        self.bytes -= block.have * shard.len();
        if !fec::reconstruct(&mut block.shards, block.data_shards) {
            // Cannot happen with a consistent header; give the frame up.
            self.stats.rejected += 1;
            return;
        }
        self.stats.recovered += missing as u64;
        let data: Vec<u8> = block
            .shards
            .into_iter()
            .take(block.data_shards)
            .flatten()
            .flatten()
            .collect();
        self.bytes += data.len();
        assembly.decoded[header.block] = Some(data);
        assembly.done += 1;
    }

    /// When [`Self::poll`] next has something to decide without a datagram
    /// arriving, if ever.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        if self.skip_to > self.next {
            return Some(Instant::now());
        }
        let own = self.frames.get(&self.next);
        if own.is_some_and(Assembly::complete) {
            return Some(Instant::now());
        }
        let later = self
            .frames
            .range(self.next + 1..)
            .map(|(_, assembly)| assembly.first_seen)
            .min();
        match (own, later) {
            (Some(own), Some(later)) => Some(own.last_seen.max(later) + REORDER_BUDGET),
            (None, Some(later)) => Some(later + REORDER_BUDGET),
            (Some(own), None) => Some(own.last_seen + STALL_BUDGET),
            (None, None) => None,
        }
    }

    /// Everything that can be decided at `now`, in frame order.
    pub fn poll(&mut self, now: Instant) -> Vec<Delivery> {
        let mut out = Vec::new();
        loop {
            if self.skip_to > self.next {
                let first = self.next;
                let last = self.skip_to - 1;
                self.give_up_through(last);
                Self::note_lost(&mut out, first, last);
                self.stats.lost += last - first + 1;
                continue;
            }
            if self.frames.get(&self.next).is_some_and(Assembly::complete) {
                let Some(assembly) = self.frames.remove(&self.next) else {
                    break;
                };
                self.bytes = self.bytes.saturating_sub(assembly.held());
                let (keyframe, timestamp_us) = (assembly.keyframe, assembly.timestamp_us);
                out.push(Delivery::Frame {
                    id: self.next,
                    keyframe,
                    timestamp_us,
                    data: assembly.into_data(),
                });
                self.stats.frames += 1;
                self.next += 1;
                continue;
            }
            if self.deadline().is_some_and(|due| now >= due) {
                let lost = self.next;
                self.give_up_through(lost);
                Self::note_lost(&mut out, lost, lost);
                self.stats.lost += 1;
                continue;
            }
            break;
        }
        out
    }

    /// Drops every frame up to `last` and waits for the one after it.
    fn give_up_through(&mut self, last: u64) {
        let keep = self.frames.split_off(&(last + 1));
        let dropped = std::mem::replace(&mut self.frames, keep);
        for assembly in dropped.values() {
            self.bytes = self.bytes.saturating_sub(assembly.held());
        }
        self.next = last + 1;
        self.skip_to = self.skip_to.max(self.next);
    }

    /// Records frames `first..=last` as lost, merged with a loss just before.
    fn note_lost(out: &mut Vec<Delivery>, first: u64, last: u64) {
        if let Some(Delivery::Lost { last: previous, .. }) = out.last_mut()
            && *previous + 1 == first
        {
            *previous = last;
            return;
        }
        out.push(Delivery::Lost { first, last });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deterministic stand-in for random loss.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    fn frame_bytes(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| u8::try_from(i % 251).unwrap_or(0).wrapping_add(seed))
            .collect()
    }

    fn packets(id: u64, data: &[u8], permille: u32) -> Vec<Vec<u8>> {
        packetise(id, id == 1, id * 1000, data, 1200, permille).unwrap_or_default()
    }

    fn frames(out: &[Delivery]) -> Vec<(u64, usize)> {
        out.iter()
            .filter_map(|d| match d {
                Delivery::Frame { id, data, .. } => Some((*id, data.len())),
                Delivery::Lost { .. } => None,
            })
            .collect()
    }

    #[test]
    fn parity_follows_the_measured_loss() {
        assert_eq!(parity_permille(0), 100);
        assert_eq!(parity_permille(7), 128);
        assert_eq!(parity_permille(100), 500);
        assert_eq!(parity_permille(u32::MAX), 500);
        assert_eq!(frame_parity_permille(100, false), 100);
        assert_eq!(frame_parity_permille(100, true), 200);
        assert_eq!(frame_parity_permille(200, true), 400);
        assert_eq!(frame_parity_permille(400, true), 500);
        assert_eq!(parity_shards(1, 100), 1);
        assert_eq!(parity_shards(25, 128), 4);
        assert_eq!(parity_shards(64, 500), 32);
    }

    #[test]
    fn a_frame_is_cut_into_blocks_that_fit_the_datagram() {
        // 200 KB at 1200-byte datagrams: 1171-byte shards, 171 of them, in
        // three blocks of 57.
        let data = frame_bytes(200_000, 3);
        let out = packetise(7, true, 99, &data, 1200, 200).unwrap_or_default();
        assert!(out.iter().all(|d| d.len() == 1200));
        let (header, _) = Header::read(&out[0]).unwrap_or_else(|| unreachable!());
        assert_eq!(
            (header.blocks, header.data_shards, header.parity_shards),
            (3, 57, 12)
        );
        assert_eq!(out.len(), 3 * (57 + 12));
        // Interleaved: the first three datagrams are shard 0 of each block.
        let firsts: Vec<(usize, usize)> = out[..3]
            .iter()
            .filter_map(|d| Header::read(d).map(|(h, _)| (h.block, h.shard)))
            .collect();
        assert_eq!(firsts, vec![(0, 0), (1, 0), (2, 0)]);
        // A small frame is one shard of its own size, and a copy as parity.
        let small = packetise(8, false, 0, &[1, 2, 3], 1200, 200).unwrap_or_default();
        assert_eq!(small.len(), 2);
        assert_eq!(small[0].len(), DATAGRAM_HEADER_BYTES + 3);
    }

    #[test]
    fn packetise_refuses_what_cannot_be_sent() {
        assert!(packetise(1, false, 0, &[], 1200, 200).is_none());
        assert!(packetise(1, false, 0, &[1; 2000], DATAGRAM_HEADER_BYTES + 100, 200).is_none());
        assert!(packetise(1, false, 0, &vec![0; MAX_MEDIA_FRAME_BYTES + 1], 1400, 200).is_none());
    }

    #[test]
    fn frames_come_back_whole_and_in_order_whatever_the_arrival_order() {
        let now = Instant::now();
        let first = frame_bytes(30_000, 1);
        let second = frame_bytes(5_000, 2);
        let mut all: Vec<Vec<u8>> = packets(1, &first, 100);
        all.extend(packets(2, &second, 100));
        // Shuffled, deterministically.
        let mut rng = Lcg(42);
        for i in (1..all.len()).rev() {
            let j = usize::try_from(rng.below(i as u64 + 1)).unwrap_or(0);
            all.swap(i, j);
        }
        let mut reassembler = Reassembler::new(1);
        let mut out = Vec::new();
        for datagram in &all {
            reassembler.push(datagram, now);
            out.extend(reassembler.poll(now));
        }
        assert_eq!(frames(&out), vec![(1, 30_000), (2, 5_000)]);
        match &out[0] {
            Delivery::Frame {
                keyframe,
                timestamp_us,
                data,
                ..
            } => {
                assert!(*keyframe);
                assert_eq!(*timestamp_us, 1000);
                assert_eq!(data, &first);
            }
            Delivery::Lost { .. } => unreachable!(),
        }
        assert_eq!(reassembler.settled(), 2);
        assert_eq!(reassembler.bytes, 0);
    }

    #[test]
    fn parity_repairs_random_loss_up_to_its_share() {
        // 100 frames of a 1080p P-frame's size, 20 % parity, each block
        // losing up to its parity count at random.
        let now = Instant::now();
        let mut rng = Lcg(7);
        let mut reassembler = Reassembler::new(1);
        let mut delivered = 0;
        for id in 1..=100u64 {
            let data = frame_bytes(20_000 + usize::try_from(id).unwrap_or(0) * 300, 5);
            let all = packets(id, &data, 200);
            let (header, _) = Header::read(&all[0]).unwrap_or_else(|| unreachable!());
            let losses = rng.below(header.parity_shards as u64 + 1);
            let mut dropped = std::collections::BTreeSet::new();
            while (dropped.len() as u64) < losses {
                dropped.insert(usize::try_from(rng.below(all.len() as u64)).unwrap_or(0));
            }
            for (i, datagram) in all.iter().enumerate() {
                if !dropped.contains(&i) {
                    reassembler.push(datagram, now);
                }
            }
            for delivery in reassembler.poll(now) {
                if let Delivery::Frame { data: got, .. } = delivery {
                    assert_eq!(got, data);
                    delivered += 1;
                }
            }
        }
        assert_eq!(delivered, 100);
        assert!(reassembler.stats().recovered > 0);
        assert_eq!(reassembler.stats().lost, 0);
    }

    #[test]
    fn a_frame_past_repair_is_declared_lost_once_the_next_one_arrives() {
        let start = Instant::now();
        let mut reassembler = Reassembler::new(1);
        let one = packets(1, &frame_bytes(10_000, 1), 100);
        let two = packets(2, &frame_bytes(10_000, 2), 100);
        let three = packets(3, &frame_bytes(10_000, 3), 100);
        for datagram in &one {
            reassembler.push(datagram, start);
        }
        // Frame 2 (nine data shards, one parity) loses three.
        for datagram in &two[3..] {
            reassembler.push(datagram, start);
        }
        assert_eq!(frames(&reassembler.poll(start)), vec![(1, 10_000)]);
        let later = start + Duration::from_millis(5);
        for datagram in &three {
            reassembler.push(datagram, later);
        }
        // Inside the reordering budget, frame 3 waits behind frame 2.
        assert!(
            reassembler
                .poll(later + Duration::from_millis(10))
                .is_empty()
        );
        assert_eq!(reassembler.settled(), 1);
        let due = reassembler.deadline().unwrap_or(start);
        assert_eq!(due, later + REORDER_BUDGET);
        let out = reassembler.poll(due);
        assert_eq!(out[0], Delivery::Lost { first: 2, last: 2 });
        assert_eq!(frames(&out), vec![(3, 10_000)]);
        assert_eq!(reassembler.settled(), 3);
        // A straggler of the lost frame is late, not a new frame. (The
        // parity behind frames 1 and 3, which were whole without it, already
        // counted as late.)
        let late = reassembler.stats().late;
        reassembler.push(&two[0], due);
        assert_eq!(reassembler.stats().late, late + 1);
        assert!(reassembler.poll(due).is_empty());
    }

    /// The host cuts a frame again when the connection's datagrams shrink
    /// under it: the smaller cut replaces what the first one brought, and the
    /// first one's stragglers do not undo it.
    #[test]
    fn a_frame_cut_again_smaller_replaces_the_first_cut() {
        let start = Instant::now();
        let mut reassembler = Reassembler::new(1);
        let data = frame_bytes(20_000, 4);
        let first = packetise(1, true, 1000, &data, 1414, 100).unwrap_or_default();
        let second = packetise(1, true, 1000, &data, 1162, 100).unwrap_or_default();
        for datagram in &first[..5] {
            reassembler.push(datagram, start);
        }
        for datagram in &second {
            reassembler.push(datagram, start);
        }
        let rejected = reassembler.stats().rejected;
        reassembler.push(&first[5], start);
        assert_eq!(reassembler.stats().rejected, rejected + 1);
        let out = reassembler.poll(start);
        assert_eq!(frames(&out), vec![(1, 20_000)]);
        assert_eq!(
            out[0],
            Delivery::Frame {
                id: 1,
                keyframe: true,
                timestamp_us: 1000,
                data,
            }
        );
        assert_eq!(reassembler.stats().lost, 0);
    }
    #[test]
    fn a_frame_with_nothing_after_it_is_given_up_after_the_stall_budget() {
        let start = Instant::now();
        let mut reassembler = Reassembler::new(5);
        let five = packets(5, &frame_bytes(10_000, 1), 100);
        reassembler.push(&five[0], start);
        assert!(
            reassembler
                .poll(start + Duration::from_millis(299))
                .is_empty()
        );
        assert_eq!(
            reassembler.poll(start + STALL_BUDGET),
            vec![Delivery::Lost { first: 5, last: 5 }]
        );
        assert_eq!(reassembler.bytes, 0);
        // Nothing at all in flight: nothing to wait for.
        assert_eq!(reassembler.deadline(), None);
    }

    #[test]
    fn a_whole_frame_lost_without_a_trace_is_noticed_from_the_next() {
        let start = Instant::now();
        let mut reassembler = Reassembler::new(1);
        for datagram in &packets(2, &frame_bytes(3_000, 2), 100) {
            reassembler.push(datagram, start);
        }
        assert!(reassembler.poll(start).is_empty());
        let out = reassembler.poll(start + REORDER_BUDGET);
        assert_eq!(out[0], Delivery::Lost { first: 1, last: 1 });
        assert_eq!(frames(&out), vec![(2, 3_000)]);
    }

    #[test]
    fn a_datagram_far_ahead_gives_up_everything_before_its_window() {
        let start = Instant::now();
        let mut reassembler = Reassembler::new(1);
        for datagram in &packets(1_000, &frame_bytes(500, 9), 100) {
            reassembler.push(datagram, start);
        }
        let out = reassembler.poll(start);
        assert_eq!(
            out[0],
            Delivery::Lost {
                first: 1,
                last: 1_000 - MAX_FRAMES_AHEAD
            }
        );
        assert_eq!(reassembler.settled(), 1_000 - MAX_FRAMES_AHEAD);
        // Then frames up to 999 are waited for in the usual way, and lost.
        let out = reassembler.poll(start + REORDER_BUDGET);
        assert_eq!(
            out[0],
            Delivery::Lost {
                first: 1_001 - MAX_FRAMES_AHEAD,
                last: 999
            }
        );
        assert_eq!(frames(&out), vec![(1_000, 500)]);
    }

    #[test]
    fn malformed_and_inconsistent_datagrams_are_refused() {
        let now = Instant::now();
        let mut reassembler = Reassembler::new(1);
        let good = packets(1, &frame_bytes(5_000, 1), 100);
        // Too short, wrong version, shard index out of range, block count
        // that does not match the length.
        reassembler.push(&good[0][..DATAGRAM_HEADER_BYTES], now);
        let mut wrong_version = good[0].clone();
        wrong_version[0] = 9;
        reassembler.push(&wrong_version, now);
        let mut bad_shard = good[0].clone();
        bad_shard[26] = 200;
        reassembler.push(&bad_shard, now);
        let mut bad_blocks = good[0].clone();
        bad_blocks[24] = 2;
        reassembler.push(&bad_blocks, now);
        let mut zero_length = good[0].clone();
        zero_length[18..22].copy_from_slice(&0u32.to_le_bytes());
        reassembler.push(&zero_length, now);
        assert_eq!(reassembler.stats().rejected, 5);
        // A datagram that disagrees with its frame's first one about the
        // timestamp.
        reassembler.push(&good[0], now);
        let mut other_time = good[1].clone();
        other_time[10] ^= 1;
        reassembler.push(&other_time, now);
        assert_eq!(reassembler.stats().rejected, 6);
        assert!(reassembler.poll(now).is_empty());
    }

    #[test]
    fn what_a_guest_holds_is_bounded() {
        let now = Instant::now();
        let mut reassembler = Reassembler::new(1);
        // Frame 1 never arrives; frames behind it carry one shard each of a
        // 4 MB frame, which can never complete.
        let big = frame_bytes(4 * 1024 * 1024, 0);
        let all = packetise(2, false, 0, &big, 1400, 100).unwrap_or_default();
        for id in 2..=100u64 {
            for datagram in all.iter().take(400) {
                let mut datagram = datagram.clone();
                datagram[1..9].copy_from_slice(&id.to_le_bytes());
                reassembler.push(&datagram, now);
            }
        }
        assert!(reassembler.bytes <= MAX_REASSEMBLY_BYTES);
        assert!(reassembler.stats().rejected > 0);
    }
}
