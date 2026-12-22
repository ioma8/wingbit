//! Lock-free-ish input ring shared from the Rust host to the Wine-side DLL.
//! File layout: [u32 write_pos][u32 read_pos][u32 0][u32 0], then CAP InputEvent
//! records (32 bytes each). Sequence numbers are read with volatile accesses.

use bytemuck::{Pod, Zeroable};
use memmap2::MmapMut;
use std::path::Path;

pub const INPUT_CAP: usize = 4096;
pub const INPUT_SIZE: usize = 16 + INPUT_CAP * 32;

pub const KIND_KEY_DOWN: u32 = 1;
pub const KIND_KEY_UP: u32 = 2;
pub const KIND_MOUSE_MOVE: u32 = 3;
pub const KIND_MOUSE_DOWN: u32 = 4;
pub const KIND_MOUSE_UP: u32 = 5;
pub const KIND_WHEEL: u32 = 6;
pub const KIND_HIDE_WINE: u32 = 7;
pub const KIND_SHOW_WINE: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub struct InputEvent {
    pub kind: u32,
    pub a: u32, // virtual key (keys) or button index (mouse)
    pub x: i32,
    pub y: i32,
    pub data: u32, // wheel delta or small flags
    pub flags: u32,
    pub _pad: [u32; 2],
}

pub struct InputQueue {
    map: MmapMut,
    write_pos: u32,
}

impl InputQueue {
    pub fn new(path: &Path) -> Result<Self, String> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        f.set_len(INPUT_SIZE as u64)
            .map_err(|e| format!("ftruncate input: {e}"))?;
        let mut map = unsafe { MmapMut::map_mut(&f) }.map_err(|e| format!("mmap input: {e}"))?;
        map[..16].fill(0);
        Ok(Self { map, write_pos: 0 })
    }

    pub fn push(&mut self, ev: InputEvent) {
        let rp = unsafe { std::ptr::read_volatile(self.map.as_ptr() as *const u32) };
        let _ = rp;
        let reading = unsafe { std::ptr::read_volatile(self.map.as_ptr().add(4) as *const u32) };
        if self.write_pos.wrapping_sub(reading) >= INPUT_CAP as u32 {
            return; // queue full: drop the newest event rather than overwrite
        }
        let off = 16 + (self.write_pos as usize % INPUT_CAP) * 32;
        self.map[off..off + 32].copy_from_slice(bytemuck::bytes_of(&ev));
        self.write_pos = self.write_pos.wrapping_add(1);
        unsafe { std::ptr::write_volatile(self.map.as_mut_ptr() as *mut u32, self.write_pos) };
    }
}
