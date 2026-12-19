//! Callback struct packing per OS.

/// Pack 4 on Linux, 8 Windows.
pub const PACK: usize = by_os(4, 8);

/// Picks the Linux or Windows value.
pub const fn by_os(linux: usize, windows: usize) -> usize {
    if cfg!(windows) { windows } else { linux }
}

/// Builds callback structs field by field.
#[derive(Debug)]
pub struct Packed {
    buf: Vec<u8>,
    align: usize,
}

impl Packed {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            align: 1,
        }
    }

    fn field(mut self, bytes: &[u8], align: usize) -> Self {
        let at = self.buf.len().next_multiple_of(align.min(PACK));
        self.buf.resize(at, 0);
        self.buf.extend_from_slice(bytes);
        self.align = self.align.max(align.min(PACK));
        self
    }

    pub fn u8(self, v: u8) -> Self {
        self.field(&[v], 1)
    }

    pub fn bool(self, v: bool) -> Self {
        self.u8(u8::from(v))
    }

    pub fn u16(self, v: u16) -> Self {
        self.field(&v.to_le_bytes(), 2)
    }

    pub fn u32(self, v: u32) -> Self {
        self.field(&v.to_le_bytes(), 4)
    }

    pub fn i32(self, v: i32) -> Self {
        self.field(&v.to_le_bytes(), 4)
    }

    pub fn u64(self, v: u64) -> Self {
        self.field(&v.to_le_bytes(), 8)
    }

    /// `CSteamID`; 1-byte packed class.
    pub fn steam_id(self, v: u64) -> Self {
        self.field(&v.to_le_bytes(), 1)
    }

    /// Byte array field, zero padded.
    pub fn bytes(self, v: &[u8], len: usize) -> Self {
        let mut arr = vec![0u8; len];
        let n = v.len().min(len);
        arr[..n].copy_from_slice(&v[..n]);
        self.field(&arr, 1)
    }

    /// Pads to the struct alignment.
    pub fn finish(mut self) -> Vec<u8> {
        let len = self.buf.len().next_multiple_of(self.align);
        self.buf.resize(len, 0);
        self.buf
    }
}

impl Default for Packed {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "pack_tests.rs"]
mod tests;
