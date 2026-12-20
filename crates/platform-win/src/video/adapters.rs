//! Adapter discovery is shared by the UI and the recorder. It queries only
//! DXGI descriptors. In particular, opening the settings panel creates no D3D
//! device, FFmpeg hardware context or recording session.
use windows::{
    Win32::Graphics::Dxgi::{
        DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
        DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
        IDXGIFactory6,
    },
    core::Interface,
};

use super::selection::Adapter;

pub(super) struct GraphicsAdapter {
    pub(super) handle: IDXGIAdapter1,
    desc: DXGI_ADAPTER_DESC1,
}

impl GraphicsAdapter {
    pub(super) fn driver_info(&self) -> String {
        // SAFETY: the live adapter is queried with the SDK's IDXGIDevice IID.
        let umd = unsafe { self.handle.CheckInterfaceSupport(&IDXGIDevice::IID) };
        let version = umd.map_or_else(
            |_| "н/д".into(),
            |bits| {
                format!(
                    "{}.{}.{}.{}",
                    (bits >> 48) & 0xffff,
                    (bits >> 32) & 0xffff,
                    (bits >> 16) & 0xffff,
                    bits & 0xffff
                )
            },
        );
        let luid = self.desc.AdapterLuid;
        format!("LUID {:08X}:{:08X}, DXGI UMD {version}", luid.HighPart, luid.LowPart)
    }
}

pub(super) fn enumerate(
    factory: &IDXGIFactory1,
    mut log: impl FnMut(String),
) -> Vec<Adapter<GraphicsAdapter>> {
    // Prefer the OS's discrete/high-performance ordering over a vendor list.
    // On older DXGI, use dedicated video memory as a secondary heuristic.
    let mut ranked = factory.cast::<IDXGIFactory6>().ok();
    let mut cards = Vec::new();
    for index in 0_u32.. {
        let result = ranked.as_ref().map_or_else(
            || {
                // SAFETY: the live factory accepts a zero-based adapter index.
                unsafe { factory.EnumAdapters1(index) }
            },
            |preferred| {
                // SAFETY: factory and returned adapter are owned COM interfaces.
                // Each index is from this same factory snapshot, starting at zero.
                unsafe {
                    preferred.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                        index,
                        DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                    )
                }
            },
        );
        let handle = match result {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => {
                log(format!("Не удалось перечислить адаптеры DXGI · {error}"));
                if ranked.is_none() || index != 0 {
                    break;
                }
                ranked = None;
                // SAFETY: restart legacy enumeration at zero if the driver
                // rejected the preference query before returning any adapters.
                let Ok(first) = (unsafe { factory.EnumAdapters1(0) }) else {
                    break;
                };
                first
            }
        };
        // SAFETY: handle owns the adapter. The binding returns the descriptor by value.
        let desc = match unsafe { handle.GetDesc1() } {
            Ok(desc) => desc,
            Err(error) => {
                log(format!("Пропущен адаптер DXGI №{index} · {error}"));
                continue;
            }
        };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned() != 0 {
            continue;
        }
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(desc.Description.get(..len).unwrap_or(&[]));
        cards.push(Adapter::new(GraphicsAdapter { handle, desc }, name, desc.VendorId));
    }
    if ranked.is_none() {
        cards.sort_by_key(|card| std::cmp::Reverse(card.device.desc.DedicatedVideoMemory));
    }
    cards
}
