//! Some fullscreen drivers keep returning WGC frames with fresh timestamps
//! but unchanged pixels. Check five short strips only on an explicit monitor.
//! No full-frame readback, waiting on GPU work or retaining a captured surface.
use super::{Gpu, ID3D11Texture2D, SizeInt32};
use std::hash::{DefaultHasher, Hasher};
use windows::Win32::Graphics::{
    Direct3D11::{
        D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11DeviceContext,
    },
    Dxgi::{
        Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        DXGI_ERROR_WAS_STILL_DRAWING,
    },
};

const STRIP: u32 = 16;
const POINTS: [(u32, u32); 5] = [(2, 3), (7, 2), (4, 5), (3, 8), (8, 7)];
const WIDTH: u32 = 5 * STRIP;

#[derive(Default)]
struct History {
    last: Option<u64>,
    changed_at: u64,
    touched: u8,
}

impl History {
    fn frozen(&mut self, hash: u64, now: u64, active: bool, black: bool) -> bool {
        if self.last.replace(hash) != Some(hash) {
            self.changed_at = now;
            self.touched = 0;
            return false;
        }
        self.touched = if active { self.touched.saturating_add(1) } else { 0 };
        let elapsed = now.saturating_sub(self.changed_at);
        // Starting a game and loading a map can be completely black for
        // several seconds. Still react promptly if the player is active.
        (self.touched >= 4 && elapsed >= 1_500) || (black && elapsed >= 12_000)
    }
}

pub(super) struct MonitorWatch {
    staging: ID3D11Texture2D,
    pending: bool,
    next: u64,
    history: History,
}

struct Mapping<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
impl Drop for Mapping<'_> {
    fn drop(&mut self) {
        // SAFETY: constructed only after a successful Map on subresource 0.
        unsafe { self.0.Unmap(self.1, 0) };
    }
}

impl MonitorWatch {
    pub(super) fn new(gpu: &Gpu) -> Option<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: WIDTH,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0.cast_unsigned(),
            ..Default::default()
        };
        let mut staging = None;
        // SAFETY: a single CPU-readable row, no initial data or GPU bind flags.
        unsafe { gpu.device.CreateTexture2D(&raw const desc, None, Some(&raw mut staging)) }
            .ok()?;
        Some(Self { staging: staging?, pending: false, next: 0, history: History::default() })
    }

    /// None means the previous copy is still in flight. Never block the encoder.
    fn read(&mut self, ctx: &ID3D11DeviceContext, now: u64) -> Option<bool> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: only an initialized staging texture from this immediate context
        // is mapped. No retained mapping or competing use on another thread.
        if let Err(error) = unsafe {
            ctx.Map(
                &self.staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0.cast_unsigned(),
                Some(&raw mut mapped),
            )
        } {
            return (error.code() != DXGI_ERROR_WAS_STILL_DRAWING).then_some(true);
        }
        let _mapping = Mapping(ctx, &self.staging);
        if mapped.pData.is_null() || mapped.RowPitch < WIDTH * 4 {
            return Some(true);
        }
        // SAFETY: the five adjacent copies fill this entire first row. Read
        // exactly its BGRA bytes, never pitch padding, before the guard unmaps.
        let row =
            unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), (WIDTH * 4) as usize) };
        let mut hash = DefaultHasher::new();
        let mut black = true;
        for &[b, g, r, _] in row.as_chunks::<4>().0 {
            hash.write(&[b, g, r]);
            black &= b.max(g).max(r) < 5;
        }
        let active = crate::capture::idle_ms().is_some_and(|age| age < 450);
        Some(self.history.frozen(hash.finish(), now, active, black))
    }

    /// Called only after validating the size and converting this live WGC frame.
    pub(super) fn stalled(
        &mut self,
        gpu: &Gpu,
        texture: &ID3D11Texture2D,
        size: SizeInt32,
        now: u64,
    ) -> bool {
        if now < self.next || size.Width < 16 || size.Height < 1 {
            return false;
        }
        self.next = now.saturating_add(250);
        if self.pending {
            match self.read(&gpu.context, now) {
                Some(false) => {}
                result => return result.unwrap_or(false),
            }
        }
        let w = size.Width.cast_unsigned();
        let h = size.Height.cast_unsigned();
        for (dest, (x, y)) in (0..WIDTH).step_by(STRIP as usize).zip(POINTS) {
            let left = (w - STRIP) / 10 * x;
            let top = (h - 1) / 10 * y;
            let area =
                D3D11_BOX { left, right: left + STRIP, top, bottom: top + 1, front: 0, back: 1 };
            // SAFETY: both textures are single-sample BGRA on this device.
            // x,y < 10 keep each source box inside ContentSize, which the
            // converter checked against the allocation. Destination spans [0, WIDTH).
            unsafe {
                gpu.context.CopySubresourceRegion(
                    &self.staging,
                    0,
                    dest,
                    0,
                    0,
                    texture,
                    0,
                    Some(&raw const area),
                );
            };
        }
        self.pending = true;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::History;

    #[test]
    fn requires_repeated_input_or_a_sustained_black_frame() {
        let mut h = History::default();
        for i in 0..20 {
            assert!(!h.frozen(1, i * 250, false, false));
        }
        for i in 20..23 {
            assert!(!h.frozen(1, i * 250, true, false));
        }
        assert!(h.frozen(1, 5_750, true, false));
        for i in 24..100 {
            assert!(!h.frozen(i, i * 250, true, false));
        }
        assert!(!h.frozen(0, 25_000, false, true));
        assert!(!h.frozen(0, 27_999, false, true));
        assert!(!h.frozen(0, 33_000, false, true));
        assert!(h.frozen(0, 37_000, false, true));
    }

    #[test]
    fn black_startup_can_recover_while_play_still_triggers_a_fast_fallback() {
        let mut h = History::default();
        for time in (0..8_000).step_by(250) {
            assert!(!h.frozen(0, time, false, true));
        }
        assert!(!h.frozen(89, 8_000, false, false));
        for time in (8_250..9_750).step_by(250) {
            assert!(!h.frozen(0, time, true, true));
        }
        assert!(h.frozen(0, 9_750, true, true));
    }
}
