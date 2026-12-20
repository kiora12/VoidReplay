#pragma once
#include <cstdint>
#include <windows.h>
#include <inspectable.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.Graphics.Capture.h>
#include <winrt/Windows.UI.h>

namespace vr_capture_detail {
// IDisplayGraphicsCaptureSession was added after the original 26100 SDK.
// The IID, method order and UInt64 out parameter match Windows.Graphics.winmd.
// Query the actual display session since support depends on servicing updates.
struct __declspec(uuid("bb91f61b-218a-587d-8580-2701a74c0525")) DisplaySessionAbi : ::IInspectable {
    virtual HRESULT STDMETHODCALLTYPE SetWindowExclusionList(
        void* windowIds, uint64_t* configurationIteration) noexcept = 0;
    virtual HRESULT STDMETHODCALLTYPE GetWindowExclusionList(void** windowIds) noexcept = 0;
};
} // namespace vr_capture_detail

// Configure a fresh monitor session before StartCapture. Keep the existing
// display affinity unless WGC confirms that it excluded the exact overlay.
inline bool exclude_overlay(
    const winrt::Windows::Graphics::Capture::GraphicsCaptureSession& session,
    uintptr_t excludeOverlay) noexcept {
    using winrt::Windows::Foundation::Collections::IIterable;
    using winrt::Windows::Foundation::Collections::IVectorView;
    using winrt::Windows::UI::WindowId;
    const auto hwnd = reinterpret_cast<HWND>(excludeOverlay);
    if (!session || !hwnd || GetAncestor(hwnd, GA_ROOT) != hwnd) return false;
    try {
        const auto display = session.try_as<vr_capture_detail::DisplaySessionAbi>();
        if (!display) return false;
        const WindowId overlay{static_cast<uint64_t>(excludeOverlay)};
        const auto ids = winrt::single_threaded_vector<WindowId>();
        ids.Append(overlay);
        const auto iterable = ids.as<IIterable<WindowId>>();
        uint64_t iteration = 0;
        if (FAILED(display->SetWindowExclusionList(winrt::get_abi(iterable), &iteration)))
            return false;
        IVectorView<WindowId> actual{nullptr};
        if (FAILED(display->GetWindowExclusionList(winrt::put_abi(actual)))) return false;
        return actual && actual.Size() == 1 && actual.GetAt(0) == overlay;
    } catch (...) {
        return false;
    }
}
