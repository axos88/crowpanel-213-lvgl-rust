//! JD79661 refresh-waveform lookup tables (LUTs).
//!
//! Each LUT register takes [`LUT_LEN`] (56) bytes, but only the first 8 (one
//! phase group) are ever non-zero, so we store just those heads and zero-pad in
//! [`bytes`]. A group is `[0x01, level, drive_frames, phase1, phase2, 0, 0, repeat]`,
//! where `level` (byte 1) selects the drive direction and `drive_frames` (byte 2)
//! sets how long it's applied.
//!
//! Transitions are named (old pixel -> new pixel), with `W` = white and
//! `B` = black. The panel takes five LUTs (see [`Lut`]): VCOM (0x20), W->W (0x21),
//! B->B (0x24), B->W (0x22), W->B (0x23). Both sets are tuned to the framebuffer
//! polarity (bit 1 = white), so the driver sends frames as-is with no inversion.
//!
//! - [`Set::Gc`] — full refresh: drives every pixel to target. Clean but flashes.
//! - [`Set::Du`] — differential: paired with the OLD/NEW RAM so only changed
//!   pixels move. The *unchanged* transitions (W->W, B->B) are zero-drive
//!   (`level = 0x00`) which keeps it flash-free; the *changing* ones (B->W, W->B)
//!   use a short 4-frame drive so two passes fully clear ghosting while staying
//!   fast (~127 FPM). Below ~4 frames/pass ghosting returns — the per-pass drive
//!   has a hard floor that more passes can't compensate for, and a single pass
//!   ghosts regardless of drive strength.

/// Bytes the panel expects per LUT register write (heads are zero-padded to it).
pub const LUT_LEN: usize = 56;

/// The meaningful 8-byte phase group of one LUT (the rest is zero).
type Head = [u8; 8];

/// Which waveform set is loaded. Used to skip re-writing the same set (the panel
/// retains its LUTs between refreshes).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Set {
    /// Full refresh ([`GC`]).
    Gc,
    /// Differential ([`DU`]).
    Du,
}

/// One of the panel's five waveform LUTs: the common VCOM plus the four pixel
/// transitions, named (old -> new) with `W` = white and `B` = black. Declared in
/// register order, so each maps to register `0x20 + index`.
#[derive(Clone, Copy)]
pub enum Lut {
    /// Common-electrode reference (0x20).
    Vcom,
    /// White -> white (0x21).
    Ww,
    /// Black -> white (0x22).
    Bw,
    /// White -> black (0x23).
    Wb,
    /// Black -> black (0x24).
    Bb,
}

impl Lut {
    /// All five, in register order (the order the panel expects them written).
    pub const ALL: [Lut; 5] = [Lut::Vcom, Lut::Ww, Lut::Bw, Lut::Wb, Lut::Bb];

    /// The panel register this LUT is written to (`0x20 + index`).
    pub fn reg(self) -> u8 {
        0x20 + self.index() as u8
    }

    /// Index of this LUT within [`ALL`](Self::ALL) and a set's head table.
    fn index(self) -> usize {
        match self {
            Lut::Vcom => 0,
            Lut::Ww => 1,
            Lut::Bw => 2,
            Lut::Wb => 3,
            Lut::Bb => 4,
        }
    }
}

/// The full [`LUT_LEN`]-byte register contents for `lut` in `set`: the stored
/// 8-byte head, zero-padded.
pub fn bytes(set: Set, lut: Lut) -> [u8; LUT_LEN] {
    let head = match set {
        Set::Gc => &GC,
        Set::Du => &DU,
    }[lut.index()];
    let mut table = [0u8; LUT_LEN];
    table[..head.len()].copy_from_slice(&head);
    table
}

/// Full-refresh (global clean) waveform — two 20-frame phases, drives all pixels.
/// Order matches [`Lut::ALL`]: VCOM, W->W, B->W, W->B, B->B.
const GC: [Head; 5] = [
    [0x01, 0x00, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01], // 0x20 VCOM
    [0x01, 0x60, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01], // 0x21 W->W
    [0x01, 0x20, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01], // 0x22 B->W
    [0x01, 0x10, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01], // 0x23 W->B
    [0x01, 0x90, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01], // 0x24 B->B
];

/// Differential (flash-free) waveform — short 4-frame drive on the changing
/// transitions, zero drive on the unchanged ones. Run 2 passes (see module doc).
/// Order matches [`Lut::ALL`]: VCOM, W->W, B->W, W->B, B->B.
const DU: [Head; 5] = [
    [0x01, 0x00, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00], // 0x20 VCOM
    [0x01, 0x00, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00], // 0x21 W->W (zero drive)
    [0x01, 0x40, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00], // 0x22 B->W
    [0x01, 0x80, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00], // 0x23 W->B
    [0x01, 0x00, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00], // 0x24 B->B (zero drive)
];
