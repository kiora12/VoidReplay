// Isolated 1080p D3D11 benchmark. No input simulation, audio, disk I/O in
// the measured loop, desktop sampling or process enumeration.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <shellapi.h>
#include <d3d11.h>
#include <dxgi1_6.h>
#include <d3dcompiler.h>
#include <wrl/client.h>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cwchar>
#include <fcntl.h>
#include <io.h>
#include <share.h>
#include <sys/stat.h>
#include <vector>
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "shell32.lib")
#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "d3dcompiler.lib")
#pragma comment(lib, "dxgi.lib")

namespace {
using Microsoft::WRL::ComPtr;
constexpr int width = 1920, height = 1080;
void checked(HRESULT hr) { if (FAILED(hr)) throw hr; }
int64_t tick() { LARGE_INTEGER t{}; QueryPerformanceCounter(&t); return t.QuadPart; }
int64_t frequency() { LARGE_INTEGER f{}; QueryPerformanceFrequency(&f); return f.QuadPart; }
const int64_t hz = frequency();
int64_t us(int64_t t) { return t / hz * 1000000 + t % hz * 1000000 / hz; }

// A 10 s orbit above a lake. Every pixel traces the same number of terrain
// layers, including sky and water. Noise is deterministic and generated once.
constexpr char source[] = R"shader(
cbuffer Params : register(b0) { float2 orbit; int layers; float pad; };
Texture2D<float> noiseMap : register(t0);
SamplerState wrapLinear : register(s0);
float4 vs(uint id: SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2,-2) + float2(-1,1), 0, 1);
}
float gridNoise(float2 p) { return noiseMap.SampleLevel(wrapLinear, p / 512.0, 0); }
float terrain(float2 p) {
    float a = gridNoise(p);
    p = float2(1.7*p.x-1.3*p.y,1.3*p.x+1.7*p.y);
    float b = gridNoise(p + 0.35*a);
    float c = gridNoise(p * 2.19 + 0.52*b);
    float d = gridNoise(p * 5.26 + 0.2*c);
    return a * 0.51 + b * 0.27 + c * 0.15 + d * 0.07;
}
float4 ps(float4 pos: SV_Position) : SV_Target {
    float2 uv = (pos.xy - float2(960,570)) / 1080;
    float2 q = float2(uv.x, -uv.y);
    float2 water = float2(uv.x*63.0,uv.y*970.0) + orbit*2.7;
    float ripple = gridNoise(water) + 0.45 * gridNoise(water * 2.6) - 0.725;
    float wet = smoothstep(-0.002,0.002,uv.y);
    q.y = abs(q.y) + ripple * wet * (0.008 + 0.07*uv.y);
    q.x += 0.014*orbit.x + 0.004*wet*ripple;
    float2 sun = float2(0.35,0.229) + orbit * 0.012;
    float d = length(q-sun);
    float3 sky = lerp(float3(0.98,0.70,0.49),float3(0.21,0.38,0.62),saturate(q.y*1.94));
    sky += float3(0.84,0.48,0.16)*(0.32*exp(-7*d) + 0.64*(1-smoothstep(0.036,0.039,d)));
    sky *= 0.90 + 0.18*terrain(q*float2(6,40)+orbit*0.52+43);
    float3 color = sky;
    [loop] for (int i=0; i<layers; ++i) {
        float z = 1.0 - (i+0.5)/layers;
        float2 p = float2(q.x*(9.1*z+3.0),z*10) + 64 + orbit*float2(0.87,0.53);
        p.y += q.y * 0.96;
        float h = terrain(p);
        float shade = terrain(p+float2(0.051,-0.019))-h;
        float grain = gridNoise(p*147.0);
        float cliff = 0.16 + z*0.17 + 0.25*abs(q.x) - 0.19*(1-z);
        float top = cliff * (0.12 + h * 1.26) - 0.10;
        float coverage = smoothstep(-0.0025,0.0007,top-q.y + 0.0014*grain);
        float snow = smoothstep(0.13,0.2,q.y + shade*0.25 + 0.04*grain);
        float lighting = saturate(0.39-shade*8.5 + 0.06*grain);
        float3 rock = lerp(float3(0.033,0.084,0.15),float3(0.45,0.28,0.24),lighting);
        rock += snow * (0.26+lighting*0.35) * float3(0.96,0.96,1.0);
        float haze = z*z*0.67;
        color = lerp(color, lerp(rock,sky,haze),coverage);
    }
    float3 lake = color*float3(0.52,0.65,0.78) + float3(0.02,0.07,0.10)*(0.85+ripple);
    lake += float3(0.44,0.29,0.13)*exp(-17*abs(q.x-sun.x))*saturate(ripple*2+0.3);
    return float4(saturate(lerp(color,lake,wet)),1);
}
)shader";

ComPtr<ID3DBlob> compile(const char* name, const char* profile) {
    ComPtr<ID3DBlob> blob, errors;
    HRESULT hr = D3DCompile(source, sizeof(source)-1, "framebench", nullptr, nullptr, name,
        profile, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &blob, &errors);
    if (FAILED(hr) && errors) OutputDebugStringA(static_cast<const char*>(errors->GetBufferPointer()));
    checked(hr);
    return blob;
}

struct Row {
    int64_t started, submit, present, finish;
    double gpu = -1;
    HRESULT status;
    bool minimized;
};
struct Timer {
    ComPtr<ID3D11Query> disjoint, start, end;
    size_t index = SIZE_MAX;
    void init(ID3D11Device* gpu) {
        D3D11_QUERY_DESC spec{D3D11_QUERY_TIMESTAMP_DISJOINT,0};
        checked(gpu->CreateQuery(&spec, &disjoint));
        spec.Query = D3D11_QUERY_TIMESTAMP;
        checked(gpu->CreateQuery(&spec, &start));
        checked(gpu->CreateQuery(&spec, &end));
    }
    bool collect(ID3D11DeviceContext* ctx, std::vector<Row>& rows) {
        if (index == SIZE_MAX) return true;
        D3D11_QUERY_DATA_TIMESTAMP_DISJOINT freq{};
        UINT64 a{}, b{};
        constexpr UINT mode = D3D11_ASYNC_GETDATA_DONOTFLUSH;
        if (ctx->GetData(disjoint.Get(), &freq, sizeof(freq), mode) != S_OK ||
            ctx->GetData(start.Get(), &a, sizeof(a), mode) != S_OK ||
            ctx->GetData(end.Get(), &b, sizeof(b), mode) != S_OK) return false;
        if (!freq.Disjoint && freq.Frequency && b > a)
            rows[index].gpu = static_cast<double>(b-a) * 1e6 / static_cast<double>(freq.Frequency);
        index = SIZE_MAX;
        return true;
    }
};

struct Scene {
    ComPtr<ID3D11Device> gpu;
    ComPtr<ID3D11DeviceContext> ctx;
    ComPtr<IDXGISwapChain1> swap;
    ComPtr<ID3D11RenderTargetView> target;
    ComPtr<ID3D11VertexShader> vs;
    ComPtr<ID3D11PixelShader> ps;
    ComPtr<ID3D11ShaderResourceView> map;
    ComPtr<ID3D11SamplerState> filter;
    ComPtr<ID3D11Buffer> params;
    std::array<Timer,32> timers{};
    DXGI_ADAPTER_DESC1 desc{};
    BOOL tearing = FALSE;

    void init(HWND window) {
        ComPtr<IDXGIFactory2> factory;
        checked(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
        ComPtr<IDXGIAdapter1> adapter;
        for (UINT n = 0;; ++n) {
            checked(factory->EnumAdapters1(n, adapter.ReleaseAndGetAddressOf()));
            checked(adapter->GetDesc1(&desc));
            if (desc.VendorId == 0x10de && std::wcsstr(desc.Description, L"GeForce") &&
                !(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) break;
        }
        checked(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, 0, nullptr, 0,
            D3D11_SDK_VERSION, &gpu, nullptr, &ctx));
        ComPtr<IDXGIDevice1> latency;
        checked(gpu.As(&latency));
        checked(latency->SetMaximumFrameLatency(2));
        ComPtr<IDXGIFactory5> f5;
        if (SUCCEEDED(factory.As(&f5)))
            f5->CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &tearing, sizeof(tearing));
        DXGI_SWAP_CHAIN_DESC1 sc{};
        sc.Width=width; sc.Height=height; sc.Format=DXGI_FORMAT_B8G8R8A8_UNORM;
        sc.SampleDesc.Count=1; sc.BufferUsage=DXGI_USAGE_RENDER_TARGET_OUTPUT;
        sc.BufferCount=3; sc.SwapEffect=DXGI_SWAP_EFFECT_FLIP_DISCARD;
        sc.Flags=tearing ? DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING : 0;
        checked(factory->CreateSwapChainForHwnd(gpu.Get(), window, &sc, nullptr, nullptr, &swap));
        checked(factory->MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES));
        ComPtr<ID3D11Texture2D> back;
        checked(swap->GetBuffer(0, IID_PPV_ARGS(&back)));
        checked(gpu->CreateRenderTargetView(back.Get(), nullptr, &target));
        auto vertex=compile("vs","vs_5_0"), pixel=compile("ps","ps_5_0");
        checked(gpu->CreateVertexShader(vertex->GetBufferPointer(),vertex->GetBufferSize(),nullptr,&vs));
        checked(gpu->CreatePixelShader(pixel->GetBufferPointer(),pixel->GetBufferSize(),nullptr,&ps));
        std::vector<unsigned char> bytes(512*512);
        uint32_t seed=0x9e3779b9;
        for (auto& b : bytes) {
            seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5;
            b=static_cast<unsigned char>(seed >> 24);
        }
        D3D11_TEXTURE2D_DESC tex{};
        tex.Width=512; tex.Height=512; tex.MipLevels=tex.ArraySize=tex.SampleDesc.Count=1;
        tex.Format=DXGI_FORMAT_R8_UNORM; tex.Usage=D3D11_USAGE_IMMUTABLE;
        tex.BindFlags=D3D11_BIND_SHADER_RESOURCE;
        D3D11_SUBRESOURCE_DATA content{bytes.data(),512,0};
        ComPtr<ID3D11Texture2D> noise;
        checked(gpu->CreateTexture2D(&tex,&content,&noise));
        checked(gpu->CreateShaderResourceView(noise.Get(),nullptr,&map));
        D3D11_SAMPLER_DESC sampler{};
        sampler.Filter=D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT;
        sampler.AddressU=sampler.AddressV=sampler.AddressW=D3D11_TEXTURE_ADDRESS_WRAP;
        sampler.MaxAnisotropy=1; sampler.ComparisonFunc=D3D11_COMPARISON_NEVER;
        checked(gpu->CreateSamplerState(&sampler,&filter));
        D3D11_BUFFER_DESC cb{};
        cb.ByteWidth=16; cb.Usage=D3D11_USAGE_DEFAULT; cb.BindFlags=D3D11_BIND_CONSTANT_BUFFER;
        checked(gpu->CreateBuffer(&cb,nullptr,&params));
        ctx->VSSetShader(vs.Get(),nullptr,0);
        ctx->PSSetShader(ps.Get(),nullptr,0);
        ctx->PSSetConstantBuffers(0,1,params.GetAddressOf());
        ctx->PSSetSamplers(0,1,filter.GetAddressOf());
        ctx->PSSetShaderResources(0,1,map.GetAddressOf());
        ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        D3D11_VIEWPORT viewport{0,0,float(width),float(height),0,1};
        ctx->RSSetViewports(1,&viewport);
        for (auto& timer : timers) timer.init(gpu.Get());
    }

    void draw(float phase, int complexity) {
        struct Params { float x,y; int n; float pad; };
        const Params p{cosf(phase),sinf(phase),complexity,0};
        ctx->UpdateSubresource(params.Get(),0,nullptr,&p,0,0);
        ctx->OMSetRenderTargets(1,target.GetAddressOf(),nullptr);
        ctx->Draw(3,0);
    }
};

LRESULT CALLBACK proc(HWND window, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_DESTROY) { PostQuitMessage(0); return 0; }
    if (msg == WM_MOUSEACTIVATE) return MA_NOACTIVATE;
    if (msg == WM_ERASEBKGND) return 1;
    return DefWindowProcW(window,msg,w,l);
}

int run(HINSTANCE instance, int seconds, FILE* csv, int complexity) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    WNDCLASSW cls{};
    cls.hInstance=instance; cls.lpfnWndProc=proc; cls.lpszClassName=L"VoidReplayFrameBench";
    if (!RegisterClassW(&cls)) return 3;
    HWND window=CreateWindowExW(WS_EX_NOACTIVATE,cls.lpszClassName,L"VOID Test Pattern",
        WS_POPUP,0,0,width,height,nullptr,nullptr,instance,nullptr);
    if (!window) return 3;
    Scene scene;
    scene.init(window);
    std::vector<Row> rows;
    rows.reserve(size_t(seconds)*400);
    if (!SetWindowPos(window,HWND_BOTTOM,0,0,width,height,SWP_SHOWWINDOW|SWP_NOACTIVATE)) return 3;
    auto* ctx=scene.ctx.Get();
    int status=0;
    const int64_t epoch=tick();
    int64_t previous=epoch;
    bool running=true;
    while (running) {
        MSG msg{};
        while (PeekMessageW(&msg,nullptr,0,0,PM_REMOVE)) {
            if (msg.message==WM_QUIT) { running=false; break; }
            TranslateMessage(&msg); DispatchMessageW(&msg);
        }
        const auto start=tick();
        if (!running || start-epoch >= seconds*hz) break;
        Timer& timer=scene.timers[rows.size()%scene.timers.size()];
        const bool available=timer.collect(ctx,rows);
        Row row{};
        row.started=previous;
        row.minimized=IsIconic(window)!=FALSE;
        row.submit=tick();
        if (available) {
            timer.index=rows.size();
            ctx->Begin(timer.disjoint.Get());
            ctx->End(timer.start.Get());
        }
        const float phase=float(double((start-epoch) % (10*hz)) * 6.283185307179586 / double(10*hz));
        scene.draw(phase,complexity);
        if (available) {
            ctx->End(timer.end.Get());
            ctx->End(timer.disjoint.Get());
        }
        row.present=tick();
        row.status=scene.swap->Present(0,scene.tearing ? DXGI_PRESENT_ALLOW_TEARING : 0);
        row.finish=tick();
        rows.push_back(row);
        previous=row.present;
        if (FAILED(row.status)) { status=4; break; }
        if (row.status==DXGI_STATUS_OCCLUDED) {
            // Still submit the draw and time its GPU work. An occluded Present
            // is not a displayed frame. Limit queued work on this path.
            ctx->Flush();
            if (rows.size() >= 3) {
                auto& prior=scene.timers[(rows.size()-3)%scene.timers.size()];
                while (!prior.collect(ctx,rows) && tick()-row.finish < hz/10) Sleep(1);
            }
        }
    }
    if (IsWindow(window)) DestroyWindow(window);
    ctx->Flush();
    const auto deadline=tick()+hz*2;
    for (auto& timer : scene.timers)
        while (!timer.collect(ctx,rows) && tick()<deadline) Sleep(1);
    std::fputs("frame,elapsed_us,present_qpc_us,frame_us,cpu_submit_us,present_us,gpu_us,"
               "present_hr,occluded,minimized,complexity,tearing,adapter_luid,adapter\n",csv);
    size_t n=0;
    for (const auto& r : rows) {
        std::fprintf(csv,"%zu,%lld,%lld,%lld,%lld,%lld,%.3f,%ld,%d,%d,%d,%d,%08X%08X,\"%ls\"\n",
            n,us(r.present-epoch),us(r.present),n ? us(r.present-r.started) : 0LL,
            us(r.present-r.submit),us(r.finish-r.present),r.gpu,r.status,
            int(r.status==DXGI_STATUS_OCCLUDED),int(r.minimized),complexity,int(scene.tearing),
            unsigned(scene.desc.AdapterLuid.HighPart),unsigned(scene.desc.AdapterLuid.LowPart),
            scene.desc.Description);
        ++n;
    }
    if (std::ferror(csv)) return 5;
    if (status) return status;
    return running && n ? 0 : 6;
}
} // namespace

int WINAPI wWinMain(HINSTANCE instance,HINSTANCE,PWSTR,int) {
    int count=0;
    LPWSTR* args=CommandLineToArgvW(GetCommandLineW(),&count);
    if (!args || count<3 || count>4) return 1;
    auto number=[](const wchar_t* text) {
        wchar_t* end=nullptr;
        long n=std::wcstol(text,&end,10);
        return (end && !*end) ? int(n) : -1;
    };
    const int seconds=number(args[1]), complexity=count==4 ? number(args[3]) : 48;
    if (seconds<1 || seconds>600 || complexity<4 || complexity>256) return 1;
    int fd=-1;
    if (_wsopen_s(&fd,args[2],_O_WRONLY|_O_BINARY|_O_CREAT|_O_EXCL,_SH_DENYWR,
                  _S_IREAD|_S_IWRITE)!=0) return 2;
    LocalFree(args);
    auto* csv=_fdopen(fd,"wb");
    if (!csv) { _close(fd); return 2; }
    int status=0;
    try { status=run(instance,seconds,csv,complexity); }
    catch (HRESULT hr) {
        std::fprintf(csv,"D3D11 failed,0x%08X\n",static_cast<unsigned>(hr));
        status=4;
    } catch (...) { status=7; }
    if (std::fclose(csv)) return 5;
    return status;
}
