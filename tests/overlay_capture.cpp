// Standalone WGC exclusion smoke test. Both test windows are opaque and
// non-activating. Never map the display: copy only one pixel inside both
// markers, classify it, then report counts. No frames are written to disk.
#define NOMINMAX
#include <windows.h>
#include <dwmapi.h>
#include <d3d11_4.h>
#include <windows.graphics.capture.interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <winrt/Windows.Graphics.DirectX.Direct3D11.h>
#include "../native/overlay_capture.h"
#include <cstdio>
#include <stdexcept>

#pragma comment(lib, "windowsapp.lib")
#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "dwmapi.lib")
#pragma comment(lib, "gdi32.lib")
#pragma comment(lib, "user32.lib")

namespace {
using namespace winrt::Windows::Graphics::Capture;
using winrt::Windows::Graphics::DirectX::DirectXPixelFormat;
using winrt::Windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
using ::Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess;
using winrt::com_ptr;
using winrt::check_hresult;

constexpr auto lowerColor = RGB(16, 224, 16);
constexpr auto upperColor = RGB(224, 16, 16);
constexpr int edge = 96;

LRESULT CALLBACK paint(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_PAINT) {
        PAINTSTRUCT ps{};
        HDC dc = BeginPaint(w, &ps);
        SetDCBrushColor(dc, static_cast<COLORREF>(GetWindowLongPtrW(w, GWLP_USERDATA)));
        FillRect(dc, &ps.rcPaint, static_cast<HBRUSH>(GetStockObject(DC_BRUSH)));
        EndPaint(w, &ps);
        return 0;
    }
    return DefWindowProcW(w, msg, wp, lp);
}

struct Marker {
    HWND w;
    HWND content{};
    Marker(POINT center, COLORREF color, bool child = false) {
        w = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            L"VoidReplayMarker", L"VOID test", WS_POPUP, center.x - edge/2, center.y - edge/2,
            edge, edge, nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
        if (!w) winrt::throw_last_error();
        if (child) {
            // WebView2 also paints in a child HWND. Keep GDI redirection for
            // the test and leave the parent's own client area black.
            content = CreateWindowExW(0, L"VoidReplayMarker", nullptr, WS_CHILD | WS_VISIBLE,
                0, 0, edge, edge, w, nullptr, GetModuleHandleW(nullptr), nullptr);
            if (!content) {
                const auto error = GetLastError();
                DestroyWindow(w);
                winrt::throw_hresult(HRESULT_FROM_WIN32(error));
            }
        } else {
            content = w;
        }
        SetWindowLongPtrW(content, GWLP_USERDATA, color);
    }
    ~Marker() { DestroyWindow(w); }
    void show() const {
        winrt::check_bool(SetWindowPos(w, HWND_TOPMOST, 0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW));
        refresh();
    }
    void refresh() const {
        winrt::check_bool(RedrawWindow(w, nullptr, nullptr,
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN));
    }
    void affinity(DWORD value) const {
        winrt::check_bool(SetWindowDisplayAffinity(w, value));
        DWORD actual{};
        winrt::check_bool(GetWindowDisplayAffinity(w, &actual));
        if (actual != value) throw std::runtime_error("Wrong window display affinity");
    }
};

struct Device {
    com_ptr<ID3D11Device> gpu;
    com_ptr<ID3D11DeviceContext> context;
    com_ptr<ID3D11Texture2D> pixel;
    IDirect3DDevice wgc{nullptr};
    Device() {
        check_hresult(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
            gpu.put(), nullptr, context.put()));
        context.as<ID3D11Multithread>()->SetMultithreadProtected(TRUE);
        com_ptr<IInspectable> obj;
        check_hresult(CreateDirect3D11DeviceFromDXGIDevice(gpu.as<IDXGIDevice>().get(), obj.put()));
        wgc = obj.as<IDirect3DDevice>();
        D3D11_TEXTURE2D_DESC desc{};
        desc.Width = desc.Height = desc.ArraySize = desc.MipLevels = desc.SampleDesc.Count = 1;
        desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        check_hresult(gpu->CreateTexture2D(&desc, nullptr, pixel.put()));
    }
    COLORREF classify(const Direct3D11CaptureFrame& frame, UINT x, UINT y) const {
        com_ptr<ID3D11Texture2D> src;
        check_hresult(frame.Surface().as<IDirect3DDxgiInterfaceAccess>()
            ->GetInterface(IID_PPV_ARGS(src.put())));
        D3D11_BOX box{x, y, 0, x+1, y+1, 1};
        context->CopySubresourceRegion(pixel.get(), 0, 0, 0, 0, src.get(), 0, &box);
        D3D11_MAPPED_SUBRESOURCE data{};
        check_hresult(context->Map(pixel.get(), 0, D3D11_MAP_READ, 0, &data));
        auto bgr = static_cast<const BYTE*>(data.pData);
        const bool red = bgr[2] > 170 && bgr[1] < 80 && bgr[0] < 80;
        const bool green = bgr[1] > 170 && bgr[2] < 80 && bgr[0] < 80;
        context->Unmap(pixel.get(), 0);
        return red ? upperColor : green ? lowerColor : 0;
    }
};

struct Counts {
    int lower{}, upper{}, other{};
    void add(COLORREF which) {
        if (which == lowerColor) ++lower;
        else if (which == upperColor) ++upper;
        else ++other;
    }
    void report(const char* role) const {
        std::printf("  %s: lower=%d upper=%d other=%d\n", role, lower, upper, other);
    }
};

struct Capture {
    static constexpr int depth = 4;
    GraphicsCaptureItem item{nullptr};
    Direct3D11CaptureFramePool pool{nullptr};
    GraphicsCaptureSession session{nullptr};
    Capture(const Device& d, HMONITOR display) {
        const auto factory = winrt::get_activation_factory<GraphicsCaptureItem,
            IGraphicsCaptureItemInterop>();
        check_hresult(factory->CreateForMonitor(display, winrt::guid_of<GraphicsCaptureItem>(),
            winrt::put_abi(item)));
        pool = Direct3D11CaptureFramePool::CreateFreeThreaded(d.wgc,
            DirectXPixelFormat::B8G8R8A8UIntNormalized, depth, item.Size());
        session = pool.CreateCaptureSession(item);
        session.IsCursorCaptureEnabled(false);
    }
    ~Capture() {
        try { session.Close(); } catch (...) {}
        try { pool.Close(); } catch (...) {}
    }
    void poll(const Device& d, POINT center, RECT area, Counts& counts) const {
        for (int n = 0; n < depth; ++n) {
            auto f = pool.TryGetNextFrame();
            if (!f) break;
            const auto size = f.ContentSize();
            if (size.Width != area.right - area.left || size.Height != area.bottom - area.top)
                throw std::runtime_error("Monitor geometry changed");
            counts.add(d.classify(f, center.x - area.left, center.y - area.top));
            f.Close();
        }
    }
};

void check_markers(POINT center, HWND upper, HWND lower) {
    if (GetAncestor(WindowFromPoint(center), GA_ROOT) != upper)
        throw std::runtime_error("Upper marker obscured; cancelled");
    RECT rect{};
    if (!IsWindowVisible(lower) || !GetWindowRect(lower, &rect) || !PtInRect(&rect, center))
        throw std::runtime_error("Lower marker missing; cancelled");
    for (HWND next = GetWindow(upper, GW_HWNDNEXT); next; next = GetWindow(next, GW_HWNDNEXT)) {
        if (next == lower) return;
        if (IsWindowVisible(next) && GetWindowRect(next, &rect) && PtInRect(&rect, center))
            throw std::runtime_error("Lower marker obscured; cancelled");
    }
    throw std::runtime_error("Unexpected marker Z order; cancelled");
}

bool scenario(bool hidden) {
    std::printf("Initially %s tool window with child HWND\n", hidden ? "hidden" : "visible");
    const auto monitor = MonitorFromPoint(POINT{}, MONITOR_DEFAULTTOPRIMARY);
    MONITORINFO info{sizeof(info)};
    winrt::check_bool(GetMonitorInfoW(monitor, &info));
    const POINT center{info.rcWork.right - 120, info.rcWork.top + 120};
    Device device;
    Marker lower(center, lowerColor), upper(center, upperColor, true);
    upper.affinity(WDA_EXCLUDEFROMCAPTURE);
    lower.show();
    if (!hidden) upper.show();
    check_hresult(DwmFlush());
    Capture filtered(device, monitor), external(device, monitor);
    filtered.session.StartCapture();
    external.session.StartCapture();
    for (int step = 0; step < 3; ++step) {
        const bool shared = step != 0;
        if (step == 2) {
            std::puts("Hide/show after removing WDA");
            ShowWindow(upper.w, SW_HIDE);
            check_hresult(DwmFlush());
            check_hresult(DwmFlush());
            upper.show();
        }
        if (step == 1) {
            // A hidden HWND can appear in the API's exclusion list without
            // being filtered on screen. Show it under WDA first, then apply
            // the exclusion to the already active local session.
            if (hidden) upper.show();
            check_hresult(DwmFlush());
            if (!exclude_overlay(filtered.session, reinterpret_cast<uintptr_t>(upper.w)))
                throw std::runtime_error("exclude_overlay rejected active session");
            check_hresult(DwmFlush());
            upper.affinity(WDA_NONE);
        }
        Counts local{}, outside{};
        const auto start = GetTickCount64();
        do {
            MSG msg{};
            while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) DispatchMessageW(&msg);
            lower.refresh();
            if (shared || !hidden) upper.refresh();
            check_hresult(DwmFlush());
            if (shared || !hidden) check_markers(center, upper.w, lower.w);
            else if (WindowFromPoint(center) != lower.w)
                throw std::runtime_error("Lower marker obscured; cancelled");
            filtered.poll(device, center, info.rcMonitor, local);
            external.poll(device, center, info.rcMonitor, outside);
            if (local.upper || (local.lower >= 3 && (shared ? outside.upper : outside.lower) >= 3))
                break;
            Sleep(12);
        } while (GetTickCount64() - start < 2500);
        std::puts(shared ? "WDA_NONE" : "WDA_EXCLUDEFROMCAPTURE");
        local.report("filtered");
        outside.report("external");
        if (local.upper || local.other || local.lower < 3 || outside.other ||
            (shared ? outside.upper < 3 : (outside.upper || outside.lower < 3)))
            return false;
    }
    return true;
}

void run() {
    winrt::check_bool(SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2));
    WNDCLASSW cls{};
    cls.lpfnWndProc = paint;
    cls.hInstance = GetModuleHandleW(nullptr);
    cls.lpszClassName = L"VoidReplayMarker";
    winrt::check_bool(RegisterClassW(&cls));
    bool ok = scenario(false);
    ok &= scenario(true);
    if (!ok) throw std::runtime_error("Unexpected WGC marker observations");
}
} // namespace

int main() {
    try {
        winrt::init_apartment(winrt::apartment_type::multi_threaded);
        run();
        winrt::uninit_apartment();
        std::puts("PASS");
        return 0;
    } catch (const winrt::hresult_error& e) {
        std::fprintf(stderr, "WGC error 0x%08X %s\n", static_cast<unsigned>(e.code().value),
            winrt::to_string(e.message()).c_str());
    } catch (const std::exception& e) {
        std::fprintf(stderr, "FAIL: %s\n", e.what());
    }
    return 1;
}
