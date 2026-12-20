// One blocking call per capture session. All media and Sink calls run on its
// worker thread. WGC notifications only signal an event, even during teardown.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include "vr.h"
#include "frame_clock.h"
#include <windows.h>
#include <dwmapi.h>
#include <d3d11_4.h>
#include <dxgi1_6.h>
#include <windows.graphics.capture.interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Graphics.Capture.h>
#include <winrt/Windows.Graphics.DirectX.Direct3D11.h>
#include <winrt/Windows.System.Profile.h>
#include "overlay_capture.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <cstdio>
#include <memory>
#include <stdexcept>
#include <string>

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/hwcontext.h>
#include <libavutil/opt.h>
}
#pragma comment(lib, "windowsapp.lib")
#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "dxgi.lib")
#pragma comment(lib, "user32.lib")

namespace {
// A process has at most one capture controller. Only the UI thread issues
// requests. The WGC thread acknowledges them through its own session's sink.
std::atomic<int> overlayRequest{0};
using winrt::com_ptr;
using namespace winrt::Windows::Graphics::Capture;
using winrt::Windows::Graphics::SizeInt32;
using winrt::Windows::Graphics::DirectX::DirectXPixelFormat;
using winrt::Windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
using ::Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess;
using Error = std::runtime_error;

void check(HRESULT hr, const char* action) {
    if (SUCCEEDED(hr)) return;
    char code[20]{};
    std::snprintf(code, sizeof(code), " (0x%08X)", static_cast<unsigned>(hr));
    throw Error(std::string(action) + code);
}

void ff(int result, const char* action) {
    if (result >= 0) return;
    char msg[AV_ERROR_MAX_STRING_SIZE]{};
    av_strerror(result, msg, sizeof(msg));
    throw Error(std::string(action) + ". FFmpeg: " + msg);
}

template<class T> T* allocated(T* p) {
    if (!p) throw std::bad_alloc();
    return p;
}

template<class T, void (*Release)(T**)> struct AvDeleter {
    void operator()(T* ptr) const noexcept { Release(&ptr); }
};
template<class T, void (*Release)(T**)> using AvPtr = std::unique_ptr<T, AvDeleter<T, Release>>;
using Frame = AvPtr<AVFrame, av_frame_free>;
using Packet = AvPtr<AVPacket, av_packet_free>;
using Codec = AvPtr<AVCodecContext, avcodec_free_context>;
using Buffer = AvPtr<AVBufferRef, av_buffer_unref>;

struct Apartment {
    Apartment() { winrt::init_apartment(winrt::apartment_type::multi_threaded); }
    ~Apartment() { winrt::uninit_apartment(); }
};

struct Wake {
    winrt::handle signal{CreateEventW(nullptr, FALSE, FALSE, nullptr)};
    std::atomic_bool closed{false};
    Wake() { if (!signal) winrt::throw_last_error(); }
};

com_ptr<IDXGIFactory1> factory() {
    com_ptr<IDXGIFactory1> result;
    check(CreateDXGIFactory1(IID_PPV_ARGS(result.put())), "Не удалось открыть DXGI");
    return result;
}

void check_sdr(IDXGIFactory1* dxgi, HMONITOR display) {
    if (!display) return;
    for (UINT n = 0;; ++n) {
        com_ptr<IDXGIAdapter1> adapter;
        if (FAILED(dxgi->EnumAdapters1(n, adapter.put()))) return;
        for (UINT i = 0;; ++i) {
            com_ptr<IDXGIOutput> out;
            if (FAILED(adapter->EnumOutputs(i, out.put()))) break;
            auto out6 = out.try_as<IDXGIOutput6>();
            DXGI_OUTPUT_DESC1 desc{};
            if (!out6 || FAILED(out6->GetDesc1(&desc)) || desc.Monitor != display) continue;
            if (desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
                throw Error("Дисплей работает в HDR. Включите SDR в параметрах экрана и повторите захват.");
            return;
        }
    }
}

struct Gpu {
    com_ptr<ID3D11Device> device;
    com_ptr<ID3D11DeviceContext> context;
    com_ptr<ID3D11VideoDevice> video;
    com_ptr<ID3D11VideoContext1> processor;

    Gpu(IDXGIFactory1* dxgi, Sink sink) {
        com_ptr<IDXGIAdapter1> adapter;
        DXGI_ADAPTER_DESC1 desc{};
        for (UINT i = 0;; ++i) {
            adapter = nullptr;
            HRESULT hr = dxgi->EnumAdapters1(i, adapter.put());
            if (hr == DXGI_ERROR_NOT_FOUND)
                throw Error("Адаптер NVIDIA не найден. Для захвата требуется GeForce с NVENC и актуальный драйвер.");
            check(hr, "Не удалось перечислить видеокарты");
            check(adapter->GetDesc1(&desc), "Не удалось определить видеокарту");
            if (desc.VendorId == 0x10de && !(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) break;
        }
        LARGE_INTEGER ver{};
        char info[600]{};
        const auto name = winrt::to_string(desc.Description);
        const bool versionKnown = SUCCEEDED(adapter->CheckInterfaceSupport(__uuidof(IDXGIDevice), &ver));
        std::snprintf(info, sizeof(info),
            "%s, LUID %08X:%08X, DXGI UMD %s%u.%u.%u.%u, FFmpeg %s",
            name.c_str(), static_cast<unsigned>(desc.AdapterLuid.HighPart),
            static_cast<unsigned>(desc.AdapterLuid.LowPart), versionKnown ? "" : "н/д ",
            HIWORD(ver.HighPart), LOWORD(ver.HighPart), HIWORD(ver.LowPart), LOWORD(ver.LowPart),
            av_version_info());
        sink.event(sink.ctx, 0, 0, info);
        check(D3D11CreateDevice(adapter.get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, nullptr, 0,
            D3D11_SDK_VERSION, device.put(), nullptr, context.put()), "Не удалось создать устройство D3D11");
        context.as<ID3D11Multithread>()->SetMultithreadProtected(TRUE);
        video = device.as<ID3D11VideoDevice>();
        processor = context.as<ID3D11VideoContext1>();
    }

    IDirect3DDevice wgc_device() const {
        auto dxgi = device.as<IDXGIDevice>();
        com_ptr<IInspectable> obj;
        check(CreateDirect3D11DeviceFromDXGIDevice(dxgi.get(), obj.put()), "Не удалось подключить D3D11 к WGC");
        return obj.as<IDirect3DDevice>();
    }
};

// FFmpeg h264_nvenc produces Annex B. A key flag alone is insufficient for
// seeking in the replay buffer. Confirm the actual IDR and both parameter sets.
bool has_nal(const uint8_t* bytes, int size, int type) {
    for (int i = 0; i + 3 < size; ++i) {
        if (!bytes[i] && !bytes[i+1] && bytes[i+2] == 1 && (bytes[i+3] & 31) == type)
            return true;
    }
    return false;
}

struct Surface {
    Frame frame{allocated(av_frame_alloc())};
    com_ptr<ID3D11VideoProcessorOutputView> view;
};

class Encoder {
    Sink sink;
    std::array<Surface, 8> surfaces{};
    Packet packet{allocated(av_packet_alloc())};
    Codec codec;
    int64_t lastIdr = -1;
    int64_t lastPts = -1;
    int64_t requestedIdr = -1;
    size_t cursor = 0;

    void receive() {
        for (;;) {
            const int r = avcodec_receive_packet(codec.get(), packet.get());
            if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return;
            ff(r, "Ошибка чтения потока NVENC");
            if (packet->pts <= lastPts || packet->dts != packet->pts)
                throw Error("NVENC вернул неожиданные временные метки H.264.");
            const bool idr = (packet->flags & AV_PKT_FLAG_KEY) &&
                has_nal(packet->data, packet->size, 5);
            if (idr) {
                lastIdr = packet->pts;
                // A frame-count GOP may have ended slightly before the
                // wall-clock deadline. Avoid forcing a second IDR right away.
                requestedIdr = std::max(requestedIdr, lastIdr);
            }
            if (lastIdr < 0 || packet->pts - lastIdr > 2000000)
                throw Error("NVENC не выдаёт пригодные кадры IDR. Проверьте драйвер NVIDIA.");
            lastPts = packet->pts;
            sink.packet(sink.ctx, 0, packet->pts, packet->duration > 0 ?
                packet->duration : framePeriod(), idr, packet->data, packet->size);
            av_packet_unref(packet.get());
        }
    }

public:
    Encoder(Sink s, Gpu& gpu, int width, int height, int fps, int bitrate, bool fast) : sink(s) {
        const auto* encoder = avcodec_find_encoder_by_name("h264_nvenc");
        if (!encoder) throw Error("В этой сборке FFmpeg отсутствует h264_nvenc.");
        bool supportsD3d = false;
        for (int i = 0; const auto* config = avcodec_get_hw_config(encoder, i); ++i) {
            if (config->pix_fmt == AV_PIX_FMT_D3D11 &&
                config->methods & AV_CODEC_HW_CONFIG_METHOD_HW_FRAMES_CTX) supportsD3d = true;
        }
        if (!supportsD3d) throw Error("В этой сборке FFmpeg нет входа D3D11 у h264_nvenc.");

        Buffer hw(allocated(av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA)));
        auto* device = reinterpret_cast<AVHWDeviceContext*>(hw->data);
        auto* d3d = static_cast<AVD3D11VADeviceContext*>(device->hwctx);
        gpu.device.copy_to(&d3d->device);
        ff(av_hwdevice_ctx_init(hw.get()), "Ошибка настройки устройства FFmpeg D3D11");
        Buffer pool(allocated(av_hwframe_ctx_alloc(hw.get())));
        auto* frames = reinterpret_cast<AVHWFramesContext*>(pool->data);
        frames->format = AV_PIX_FMT_D3D11;
        frames->sw_format = AV_PIX_FMT_NV12;
        frames->width = width;
        frames->height = height;
        // Individual NV12 textures, not slices of a texture array. Allocate
        // exactly once here. No hardware frame allocations during recording.
        frames->initial_pool_size = 0;
        static_cast<AVD3D11VAFramesContext*>(frames->hwctx)->BindFlags = D3D11_BIND_RENDER_TARGET;
        ff(av_hwframe_ctx_init(pool.get()), "Ошибка настройки пула NV12");
        for (auto& surface : surfaces) {
            ff(av_hwframe_get_buffer(pool.get(), surface.frame.get(), 0), "Недостаточно памяти для текстур NV12");
        }

        codec.reset(allocated(avcodec_alloc_context3(encoder)));
        codec->hw_frames_ctx = pool.release();
        codec->width = width;
        codec->height = height;
        codec->pix_fmt = AV_PIX_FMT_D3D11;
        codec->time_base = {1, 1000000};
        codec->framerate = {fps, 1};
        codec->sample_aspect_ratio = {1, 1};
        codec->color_range = AVCOL_RANGE_MPEG;
        codec->colorspace = AVCOL_SPC_BT709;
        codec->color_primaries = AVCOL_PRI_BT709;
        codec->color_trc = AVCOL_TRC_BT709;
        codec->bit_rate = bitrate;
        codec->rc_max_rate = bitrate;
        codec->rc_buffer_size = bitrate;
        codec->max_b_frames = 0;
        codec->gop_size = fps;
        codec->flags |= AV_CODEC_FLAG_GLOBAL_HEADER | AV_CODEC_FLAG_CLOSED_GOP;
        const auto set = [&](const char* name, const char* value) {
            ff(av_opt_set(codec->priv_data, name, value, 0), name);
        };
        set("preset", fast ? "p2" : "p4");
        set("tune", "ll");
        set("profile", "high");
        set("rc", "cbr");
        set("forced-idr", "1");
        set("rc-lookahead", "0");
        set("zerolatency", "1");
        set("surfaces", "6");
        // Leave enough submitted work for the video engine to run alongside
        // a busy 3D queue. Preserve ordering, source PTS, GOP and rate control.
        set("delay", fast && fps == 60 ? "3" : "0");
        ff(avcodec_open2(codec.get(), encoder, nullptr),
            "Не удалось запустить NVENC. Проверьте драйвер NVIDIA и закройте другие программы записи");
        if (!has_nal(codec->extradata, codec->extradata_size, 7) ||
            !has_nal(codec->extradata, codec->extradata_size, 8))
            throw Error("Отсутствуют SPS/PPS для H.264. Проверьте версию FFmpeg.");
        sink.config(sink.ctx, 0, codec->extradata, codec->extradata_size, width, height);
    }

    int64_t framePeriod() const { return (1000000 + codec->framerate.num/2) / codec->framerate.num; }

    // NVENC holds its own AVFrame ref until it has finished reading the
    // texture. Reuse only slots with no outstanding consumer.
    Surface* acquire() {
        for (size_t n = 0; n < surfaces.size(); ++n) {
            auto& surface = surfaces[cursor++];
            cursor %= surfaces.size();
            if (av_frame_is_writable(surface.frame.get())) return &surface;
        }
        return nullptr;
    }

    void reset_views() {
        for (auto& surface : surfaces) surface.view = nullptr;
    }

    void submit(Surface& surface, int64_t pts) {
        const bool force = requestedIdr < 0 || pts - requestedIdr >= 1000000;
        auto* frame = surface.frame.get();
        frame->pts = pts;
        frame->duration = framePeriod();
        frame->pict_type = force ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
        ff(avcodec_send_frame(codec.get(), frame), "Ошибка передачи текстуры NV12 в NVENC");
        if (force) requestedIdr = pts;
        receive();
    }

    bool has_output() const noexcept { return lastPts >= 0; }

    void finish() {
        ff(avcodec_send_frame(codec.get(), nullptr), "Ошибка завершения кодирования NVENC");
        receive();
    }
};

// Consume the WGC texture while the frame is checked out. A video processor
// input view must never outlive that frame. Keep the copy path for surfaces
// that the driver cannot use directly or that require even-size padding.
class Converter {
    Gpu& gpu;
    com_ptr<ID3D11VideoProcessorEnumerator> formats;
    com_ptr<ID3D11VideoProcessor> processor;
    com_ptr<ID3D11Texture2D> input;
    com_ptr<ID3D11VideoProcessorInputView> view;
    SizeInt32 size{};
    UINT frameIndex = 0;
    bool tryDirect = false;
    const int width, height, fps;

    void resize(SizeInt32 src, Encoder& encoder) {
        encoder.reset_views();
        view = nullptr;
        input = nullptr;
        processor = nullptr;
        formats = nullptr;
        frameIndex = 0;
        size = src;
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC desc{};
        desc.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        desc.InputFrameRate = desc.OutputFrameRate = {static_cast<UINT>(fps), 1};
        desc.InputWidth = (src.Width + 1) & ~1;
        desc.InputHeight = (src.Height + 1) & ~1;
        desc.OutputWidth = width;
        desc.OutputHeight = height;
        desc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        check(gpu.video->CreateVideoProcessorEnumerator(&desc, formats.put()),
            "Не удалось создать преобразователь BGRA в NV12");
        const auto srcSpace = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        const auto dstSpace = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
        BOOL supported = FALSE;
        check(formats.as<ID3D11VideoProcessorEnumerator1>()->CheckVideoProcessorFormatConversion(
            DXGI_FORMAT_B8G8R8A8_UNORM, srcSpace, DXGI_FORMAT_NV12, dstSpace, &supported),
            "Не удалось проверить поддержку преобразования BT.709");
        if (!supported) throw Error("Драйвер D3D11 не поддерживает BGRA → NV12 BT.709.");
        check(gpu.video->CreateVideoProcessor(formats.get(), 0, processor.put()),
            "Не удалось создать видеопроцессор D3D11");

        tryDirect = !(src.Width & 1) && !(src.Height & 1);

        const double scale = std::min(double(width) / src.Width, double(height) / src.Height);
        const int w = std::clamp(int(src.Width * scale + 0.5) & ~1, 2, width);
        const int h = std::clamp(int(src.Height * scale + 0.5) & ~1, 2, height);
        const int x = ((width - w) / 2) & ~1;
        const int y = ((height - h) / 2) & ~1;
        RECT area{0, 0, src.Width, src.Height};
        RECT fit{x, y, x + w, y + h};
        RECT full{0, 0, width, height};
        D3D11_VIDEO_COLOR black{};
        black.RGBA.A = 1.f;
        auto* vp = processor.get();
        auto* ctx = gpu.processor.get();
        ctx->VideoProcessorSetStreamFrameFormat(vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        ctx->VideoProcessorSetStreamAutoProcessingMode(vp, 0, FALSE);
        ctx->VideoProcessorSetStreamColorSpace1(vp, 0, srcSpace);
        ctx->VideoProcessorSetOutputColorSpace1(vp, dstSpace);
        ctx->VideoProcessorSetStreamSourceRect(vp, 0, TRUE, &area);
        ctx->VideoProcessorSetStreamDestRect(vp, 0, TRUE, &fit);
        ctx->VideoProcessorSetOutputTargetRect(vp, TRUE, &full);
        ctx->VideoProcessorSetOutputBackgroundColor(vp, FALSE, &black);
    }

public:
    Converter(Gpu& g, int w, int h, int rate) : gpu(g), width(w), height(h), fps(rate) {}

    void convert(Direct3D11CaptureFrame const& frame, Encoder& encoder, Surface& target) {
        const auto src = frame.ContentSize();
        if (src.Width != size.Width || src.Height != size.Height) resize(src, encoder);
        com_ptr<ID3D11Texture2D> texture;
        check(frame.Surface().as<IDirect3DDxgiInterfaceAccess>()->GetInterface(IID_PPV_ARGS(texture.put())),
            "Не удалось получить текстуру WGC");
        if (!target.view) {
            auto* output = reinterpret_cast<ID3D11Texture2D*>(target.frame->data[0]);
            D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out{};
            out.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            check(gpu.video->CreateVideoProcessorOutputView(output, formats.get(), &out, target.view.put()),
                "Не удалось создать выход NV12 видеопроцессора");
        }
        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable = TRUE;
        stream.InputFrameOrField = frameIndex;
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC in{};
        in.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
        if (tryDirect) {
            D3D11_TEXTURE2D_DESC desc{};
            texture->GetDesc(&desc);
            com_ptr<ID3D11VideoProcessorInputView> borrowed;
            if (desc.Width == static_cast<UINT>(size.Width) && desc.Height == static_cast<UINT>(size.Height)
                && desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM && desc.ArraySize == 1 && desc.SampleDesc.Count == 1
                && SUCCEEDED(gpu.video->CreateVideoProcessorInputView(texture.get(), formats.get(), &in, borrowed.put()))) {
                stream.pInputSurface = borrowed.get();
                if (SUCCEEDED(gpu.processor->VideoProcessorBlt(processor.get(), target.view.get(), frameIndex, 1, &stream))) {
                    ++frameIndex;
                    return;
                }
            }
            // Retry direct input only on a new source size.
            tryDirect = false;
        }
        if (!input) {
            D3D11_TEXTURE2D_DESC tex{};
            tex.Width = (size.Width + 1) & ~1;
            tex.Height = (size.Height + 1) & ~1;
            tex.MipLevels = tex.ArraySize = tex.SampleDesc.Count = 1;
            tex.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
            tex.Usage = D3D11_USAGE_DEFAULT;
            tex.BindFlags = D3D11_BIND_RENDER_TARGET;
            check(gpu.device->CreateTexture2D(&tex, nullptr, input.put()), "Не удалось создать текстуру BGRA");
            check(gpu.video->CreateVideoProcessorInputView(input.get(), formats.get(), &in, view.put()),
                "Не удалось создать вход видеопроцессора");
        }
        D3D11_BOX region{0, 0, 0, static_cast<UINT>(size.Width), static_cast<UINT>(size.Height), 1};
        gpu.context->CopySubresourceRegion(input.get(), 0, 0, 0, 0, texture.get(), 0, &region);
        stream.pInputSurface = view.get();
        check(gpu.processor->VideoProcessorBlt(processor.get(), target.view.get(), frameIndex++, 1, &stream),
            "Сбой преобразования кадра BGRA → NV12");
    }
};

struct Capture {
    Direct3D11CaptureFramePool pool{nullptr};
    GraphicsCaptureSession session{nullptr};
    ~Capture() {
        try { if (session) session.Close(); } catch (...) {}
        try { if (pool) pool.Close(); } catch (...) {}
    }
};

void record(Sink sink, uintptr_t target, bool monitor, int width, int height, int fps, int bitrate,
            bool fast, uintptr_t excludeOverlay) {
    if (!target || width < 2 || height < 2 || width > 8192 || height > 8192 ||
        (width & 1) || (height & 1) || fps < 1 || fps > 240 || bitrate < 1000)
        throw Error("Проверьте выбранное окно, размер видео, частоту и битрейт.");
    if (!GraphicsCaptureSession::IsSupported())
        throw Error("Захват Windows Graphics Capture недоступен. Проверьте параметры конфиденциальности.");
    const auto window = monitor ? nullptr : reinterpret_cast<HWND>(target);
    if (!monitor && (!IsWindow(window) || window == GetDesktopWindow() || window == GetShellWindow()))
        throw Error("Выберите доступное окно игры. Для записи экрана выберите монитор явно.");
    const auto display = [&]() {
        return monitor ? reinterpret_cast<HMONITOR>(target) : MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
    };
    auto dxgi = factory();
    HMONITOR current = display();
    check_sdr(dxgi.get(), current);
    auto interop = winrt::get_activation_factory<GraphicsCaptureItem, IGraphicsCaptureItemInterop>();
    GraphicsCaptureItem item{nullptr};
    const auto iid = winrt::guid_of<GraphicsCaptureItem>();
    if (monitor) {
        check(interop->CreateForMonitor(current, iid, winrt::put_abi(item)), "Монитор недоступен для записи");
    } else {
        check(interop->CreateForWindow(window, iid, winrt::put_abi(item)), "Окно недоступно для записи");
    }

    // Neither event handler can outlive its shared event handle. In
    // particular, they never refer to the caller's opaque Rust pointer.
    auto wake = std::make_shared<Wake>();
    auto onClose = item.Closed(winrt::auto_revoke, [wake](auto&&, auto&&) noexcept {
        wake->closed.store(true);
        SetEvent(wake->signal.get());
    });
    Gpu gpu(dxgi.get(), sink);
    Encoder encoder(sink, gpu, width, height, fps, bitrate, fast);
    char profile[124]{};
    std::snprintf(profile,sizeof(profile),"NVENC H.264 %s %dx%d %d fps %d kbps",fast?"P2":"P4",width,height,fps,bitrate/1000);
    sink.event(sink.ctx, 0, 0, profile);
    Converter converter(gpu, width, height, fps);
    auto device = gpu.wgc_device();
    SizeInt32 poolSize = item.Size();
    if (poolSize.Width <= 0 || poolSize.Height <= 0)
        throw Error("Разверните окно игры перед началом захвата.");
    constexpr auto format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    constexpr int depth = 4;
    Capture capture;
    capture.pool = Direct3D11CaptureFramePool::CreateFreeThreaded(device, format, depth, poolSize);
    auto onFrame = capture.pool.FrameArrived(winrt::auto_revoke, [wake](auto&&, auto&&) noexcept {
        SetEvent(wake->signal.get());
    });
    capture.session = capture.pool.CreateCaptureSession(item);
    if (sink.stopped(sink.ctx)) return;
    // A hidden HWND can appear in the exclusion list but fail to be excluded
    // after ShowWindow. WDA stays in force until the visible HWND is filtered.
    const bool needExclusion = monitor && excludeOverlay != 0;
    int handledRequest = 0;
    capture.session.StartCapture();
    const auto started = GetTickCount64();
    auto nextDeviceCheck = started + 1000;
    FrameClock clock(fps);
    uint64_t captured = 0, submitted = 0;
    const auto drop = [&](int n) { sink.event(sink.ctx, 2, n, "Пропущены кадры захвата"); };
    try {
        while (!sink.stopped(sink.ctx) && !wake->closed.load()) {
            if (needExclusion) {
                const int request = overlayRequest.load(std::memory_order_acquire);
                if (request != handledRequest && request > 0) {
                    handledRequest = request;
                    const HWND overlay = reinterpret_cast<HWND>(excludeOverlay);
                    if (IsWindowVisible(overlay) &&
                        exclude_overlay(capture.session, excludeOverlay) &&
                        IsWindowVisible(overlay) && request == overlayRequest.load(std::memory_order_acquire)) {
                        sink.event(sink.ctx, 6, request, "WGC: оверлей исключён только из записи VOID");
                    } else {
                        sink.event(sink.ctx, 0, 0, "WGC: действует общее скрытие оверлея");
                    }
                }
            }
            if (wake->closed.load()) break;
            const auto now = GetTickCount64();
            if (now >= nextDeviceCheck) {
                if (window && !IsWindow(window)) {
                    wake->closed.store(true);
                    break;
                }
                check(gpu.device->GetDeviceRemovedReason(), "Видеоустройство потеряно. Запустите повтор заново");
                if (!encoder.has_output() && now - started > 8000)
                    throw Error("Нет видеопакетов. Разверните игру и проверьте захват и NVENC.");
                const auto screen = display();
                if (screen != current || !dxgi->IsCurrent()) {
                    dxgi = factory();
                    current = screen;
                    check_sdr(dxgi.get(), current);
                }
                nextDeviceCheck = now + 1000;
            }
            // Several WGC frames can arrive together when the game saturates
            // the GPU. Drain the bounded pool in timestamp order. Its event is
            // auto-reset and may coalesce multiple FrameArrived callbacks.
            auto frame = capture.pool.TryGetNextFrame();
            if (!frame) {
                if (WaitForSingleObject(wake->signal.get(), 80) == WAIT_FAILED)
                    winrt::throw_last_error();
                continue;
            }
            ++captured;
            const auto size = frame.ContentSize();
            if (size.Width <= 0 || size.Height <= 0) {
                frame.Close();
                continue;
            }
            if (size.Width != poolSize.Width || size.Height != poolSize.Height) {
                // A larger source would already be clipped by the old pool.
                frame.Close();
                poolSize = size;
                capture.pool.Recreate(device, format, depth, poolSize);
                drop(1);
                continue;
            }
            const int64_t pts = frame.SystemRelativeTime().count() / 10;
            if (!clock.ready(pts)) {
                // Deliberate rate limiting is not an overload drop.
                frame.Close();
                continue;
            }
            auto* targetFrame = encoder.acquire();
            if (!targetFrame) {
                frame.Close();
                drop(1);
                continue;
            }
            converter.convert(frame, encoder, *targetFrame);
            frame.Close();
            encoder.submit(*targetFrame, pts);
            clock.submit(pts);
            ++submitted;
        }
    } catch (const winrt::hresult_error&) {
        if (!wake->closed.load() && (!window || IsWindow(window))) throw;
        wake->closed.store(true);
    }
    encoder.finish();
    char stats[128]{};
    std::snprintf(stats, sizeof(stats), "WGC %llu, NVENC %llu", static_cast<unsigned long long>(captured),
        static_cast<unsigned long long>(submitted));
    sink.event(sink.ctx, 0, 0, stats);
    if (wake->closed.load()) sink.event(sink.ctx, 1, 0, "Источник видео закрыт");
}
} // namespace

extern "C" int vr_request_overlay_filter() {
    // Called on the UI thread after WebView has painted. Keep compositor
    // waits off the WGC/NVENC thread, even when the game is under load.
    if (FAILED(DwmFlush())) return 0;
    const int previous = overlayRequest.load(std::memory_order_relaxed);
    const int next = previous == INT_MAX ? 1 : previous + 1;
    overlayRequest.store(next, std::memory_order_release);
    return next;
}

extern "C" int vr_video(Sink sink, uintptr_t hwnd, int monitor, int width, int height, int fps,
                        int bitrate, int fast, uintptr_t excludeOverlay) {
    if (!sink.stopped || !sink.config || !sink.packet || !sink.event) return -1;
    try {
        Apartment apartment;
        try {
            const auto version = winrt::Windows::System::Profile::AnalyticsInfo::VersionInfo().DeviceFamilyVersion();
            const auto v = std::stoull(version.c_str());
            const auto text = "Windows, сборка " + std::to_string((v >> 16) & 65535) + "." + std::to_string(v & 65535);
            sink.event(sink.ctx, 0, 0, text.c_str());
        } catch (...) {} // Version information is optional.
        record(sink, hwnd, monitor != 0, width, height, fps, bitrate, fast != 0, excludeOverlay);
        return 0;
    } catch (const winrt::hresult_error& e) {
        try {
            const auto msg = "Ошибка WGC/D3D11. " + winrt::to_string(e.message());
            sink.event(sink.ctx, -1, e.code().value, msg.c_str());
        } catch (...) {
            sink.event(sink.ctx, -1, e.code().value, "Ошибка WGC/D3D11.");
        }
    } catch (const std::exception& e) {
        sink.event(sink.ctx, -1, 0, e.what());
    } catch (...) {
        sink.event(sink.ctx, -1, 0, "Неизвестная ошибка видеозахвата.");
    }
    return -1;
}
