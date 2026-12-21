// Standalone test source. Starts without activating, runs for N seconds and
// exits on its own. No recorder, global keyboard hooks or network access.
#define NOMINMAX
#include <windows.h>
#include <mmsystem.h>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cwchar>
#include <cstdio>
#include <fcntl.h>
#include <io.h>
#include <share.h>
#include <string>
#include <sys/stat.h>
#include <vector>
#pragma comment(lib, "winmm.lib")
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "gdi32.lib")

namespace {
constexpr ULONG rate = 48000;
constexpr ULONG pulseSamples = rate / 10;

// Optional fixture-side timing. Reserve memory before opening waveOut,
// then write only after its shutdown. GDI completion here means returning
// from WM_PAINT, not a guarantee of presentation by the desktop compositor.
class Trace {
    struct Row {
        int64_t start, polled, drawn, sample;
        unsigned paints;
        bool audio, redraw;
    };
    std::wstring path;
    std::vector<Row> rows;
    int64_t frequency = 0;
public:
    Trace(long seconds, LONG period) {
        constexpr auto key = L"VOIDREPLAY_FIXTURE_TRACE";
        const auto n = GetEnvironmentVariableW(key, nullptr, 0);
        if (!n) return;
        path.resize(n);
        if (GetEnvironmentVariableW(key, path.data(), n) != n - 1) return;
        path.resize(n - 1);
        LARGE_INTEGER hz{};
        if (!QueryPerformanceFrequency(&hz)) return;
        rows.reserve(size_t(seconds) * (1000 / period + 12));
        frequency = hz.QuadPart;
    }

    int64_t now() const {
        if (!frequency) return 0;
        LARGE_INTEGER ticks{};
        QueryPerformanceCounter(&ticks);
        return ticks.QuadPart / frequency * 1000000 +
            (ticks.QuadPart % frequency) * 1000000 / frequency;
    }

    void add(int64_t start, int64_t polled, uint64_t sample, unsigned count, bool audio, BOOL redraw) {
        if (frequency) rows.push_back({start, polled, now(), int64_t(sample), count, audio, redraw != 0});
    }

    ~Trace() {
        if (rows.empty()) return;
        // Never truncate an existing trace. Only publish a complete file.
        const auto tmp = path + L".tmp";
        int fd = -1;
        if (_wsopen_s(&fd, tmp.c_str(), _O_WRONLY | _O_BINARY | _O_CREAT | _O_EXCL,
                      _SH_DENYRW, _S_IREAD | _S_IWRITE) != 0) return;
        auto* file = _fdopen(fd, "wb");
        if (!file) { _close(fd); return; }
        std::setvbuf(file, nullptr, _IOFBF, 65536);
        std::fputs("qpc_us,loop_gap_us,audio_poll_us,redraw_us,paint_count,redraw_ok,"
                   "audio_ok,sample_48k,sample_delta,unchanged_us,flash\n", file);
        auto prev = rows.front();
        int64_t changed = prev.polled;
        for (const auto& r : rows) {
            if (r.sample != prev.sample) changed = r.polled;
            std::fprintf(file, "%lld,%lld,%lld,%lld,%u,%d,%d,%lld,%lld,%lld,%d\n",
                r.start, r.start - prev.start, r.polled - r.start, r.drawn - r.polled,
                r.paints, int(r.redraw), int(r.audio), r.sample, r.sample - prev.sample,
                r.polled - changed, int(r.sample >= rate && r.sample % rate < pulseSamples));
            prev = r;
        }
        const bool ok = std::ferror(file) == 0;
        if (std::fclose(file) == 0 && ok) MoveFileW(tmp.c_str(), path.c_str());
    }
};

// Keep four one-second buffers queued. Video follows the position of this
// audio stream rather than counting WM_PAINT messages. This avoids cumulative
// drift between the endpoint oscillator and an independent video clock.
class Pulse {
    HWAVEOUT device{};
    std::array<WAVEHDR, 4> headers{};
    std::array<std::vector<int16_t>, 4> data;
    std::array<int16_t, pulseSamples> wave{};

public:
    bool start(bool silent) {
        WAVEFORMATEX fmt{WAVE_FORMAT_PCM, 1, rate, rate * 2, 2, 16, 0};
        if (waveOutOpen(&device, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) != MMSYSERR_NOERROR)
            return false;
        if (waveOutPause(device) != MMSYSERR_NOERROR) return false;
        for (ULONG i = 0; i < pulseSamples; ++i) {
            // 1 kHz at about -42 dBFS, short ramps to keep the edges quiet.
            const double level = std::min({1.0, i / 48.0, (pulseSamples - 1 - i) / 48.0});
            wave[i] = silent ? 0 : static_cast<int16_t>(256.0 * level * std::sin(i * 6.283185307179586 / 48));
        }
        for (size_t n = 0; n < headers.size(); ++n) {
            auto& hdr = headers[n];
            data[n].resize(rate);
            if (n != 0) std::copy(wave.begin(), wave.end(), data[n].begin());
            hdr.lpData = reinterpret_cast<char*>(data[n].data());
            hdr.dwBufferLength = rate * 2;
            if (waveOutPrepareHeader(device, &hdr, sizeof(hdr)) != MMSYSERR_NOERROR ||
                waveOutWrite(device, &hdr, sizeof(hdr)) != MMSYSERR_NOERROR) return false;
        }
        return waveOutRestart(device) == MMSYSERR_NOERROR;
    }

    bool update(uint64_t& sample) {
        for (auto& hdr : headers) {
            if (!(hdr.dwFlags & WHDR_DONE)) continue;
            // Buffer 0 initially contained one second of leading silence.
            if (&hdr == headers.data()) std::copy(wave.begin(), wave.end(), data[0].begin());
            if (waveOutWrite(device, &hdr, sizeof(hdr)) != MMSYSERR_NOERROR) return false;
        }
        MMTIME pos{};
        pos.wType = TIME_SAMPLES;
        if (waveOutGetPosition(device, &pos, sizeof(pos)) != MMSYSERR_NOERROR) return false;
        switch (pos.wType) {
            case TIME_SAMPLES: sample = pos.u.sample; break;
            case TIME_MS: sample = uint64_t(pos.u.ms) * rate / 1000; break;
            case TIME_BYTES: sample = pos.u.cb / 2; break;
            default: return false;
        }
        return true;
    }

    ~Pulse() {
        if (!device) return;
        waveOutReset(device);
        for (auto& hdr : headers)
            if (hdr.dwFlags & WHDR_PREPARED) waveOutUnprepareHeader(device, &hdr, sizeof(hdr));
        waveOutClose(device);
    }
};

struct Pattern {
    static constexpr int width = 960, height = 540;
    HDC back = CreateCompatibleDC(nullptr);
    HBITMAP image{};
    HFONT font{};
    HGDIOBJ oldImage{}, oldFont{};
    uint64_t sample = 0;
    unsigned paintCount = 0;
    bool audio = false;

    bool init(HWND window) {
        HDC screen = GetDC(window);
        image = CreateCompatibleBitmap(screen, width, height);
        ReleaseDC(window, screen);
        if (!image || !back) return false;
        oldImage = SelectObject(back, image);
        font = CreateFontW(-32, 0, 0, 0, FW_SEMIBOLD, FALSE, FALSE, FALSE, DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, FIXED_PITCH, L"Consolas");
        oldFont = SelectObject(back, font);
        SetBkMode(back, TRANSPARENT);
        SetTextColor(back, RGB(238, 241, 252));
        return true;
    }

    void box(int x, int y, int w, int h, COLORREF color) {
        RECT r{x, y, x + w, y + h};
        SetDCBrushColor(back, color);
        FillRect(back, &r, static_cast<HBRUSH>(GetStockObject(DC_BRUSH)));
    }

    void draw(HWND window, HDC dest) {
        constexpr COLORREF bars[] = { RGB(255,255,255), RGB(255,255,0), RGB(0,255,255),
            RGB(0,255,0), RGB(255,0,255), RGB(255,0,0), RGB(0,0,255), RGB(0,0,0) };
        box(0, 0, width, height, RGB(0,0,0));
        for (int i = 0; i < 8; ++i) box(i * 120, 0, 120, 96, bars[i]);
        const bool flash = sample >= rate && sample % rate < pulseSamples;
        if (flash) box(312, 154, 336, 232, RGB(255,255,255));
        const int x = int((sample % (rate * 2)) * (width - 40) / (rate * 2));
        box(0, 411, width, 10, RGB(38,39,50));
        box(x, 396, 40, 40, RGB(156,117,255));
        const auto ms = sample * 1000 / rate;
        wchar_t label[100]{};
        swprintf_s(label, L"%02llu:%02llu.%03llu    %s", ms / 60000,
            (ms / 1000) % 60, ms % 1000, audio ? L"1 кГц / 100 мс" : L"НЕТ АУДИОУСТРОЙСТВА");
        RECT caption{0, 435, width, 504};
        DrawTextW(back, label, -1, &caption, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        for (int i = 0; i < 16; ++i) {
            const int v = i * 17;
            box(i * 60, 504, 60, 36, RGB(v,v,v));
        }
        RECT client{};
        GetClientRect(window, &client);
        StretchBlt(dest, 0, 0, client.right, client.bottom, back, 0, 0, width, height, SRCCOPY);
        ++paintCount;
    }

    ~Pattern() {
        if (oldImage) SelectObject(back, oldImage);
        if (oldFont) SelectObject(back, oldFont);
        if (font) DeleteObject(font);
        if (image) DeleteObject(image);
        if (back) DeleteDC(back);
    }
};

LRESULT CALLBACK windowProc(HWND window, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_DESTROY) { PostQuitMessage(0); return 0; }
    if (msg == WM_ERASEBKGND) return 1;
    if (msg == WM_PAINT) {
        auto* pattern = reinterpret_cast<Pattern*>(GetWindowLongPtrW(window, GWLP_USERDATA));
        PAINTSTRUCT ps{};
        auto dc = BeginPaint(window, &ps);
        if (pattern) pattern->draw(window, dc);
        EndPaint(window, &ps);
        return 0;
    }
    return DefWindowProcW(window, msg, w, l);
}
} // namespace

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, PWSTR args, int) {
    wchar_t* end{};
    const long seconds = *args ? std::wcstol(args, &end, 10) : 150;
    if (seconds < 1 || seconds > 21600 || (end && *end)) return 1;
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    WNDCLASSW cls{};
    cls.hInstance = instance;
    const bool game = GetEnvironmentVariableW(L"VOIDREPLAY_FIXTURE_GAME", nullptr, 0) != 0;
    cls.lpszClassName = game ? L"SDL_app" : L"VoidReplayFixture";
    cls.hCursor = LoadCursor(nullptr, IDC_ARROW);
    cls.lpfnWndProc = windowProc;
    if (!RegisterClassW(&cls)) return 1;
    Pattern pattern;
    const bool resize = GetEnvironmentVariableW(L"VOIDREPLAY_FIXTURE_RESIZE", nullptr, 0) != 0;
    const bool bench = game || resize || GetEnvironmentVariableW(L"VOIDREPLAY_BENCH_1080", nullptr, 0) != 0;
    RECT bounds{0, 0, bench ? 1920 : Pattern::width, bench ? 1080 : Pattern::height};
    const DWORD style = bench ? WS_POPUP : WS_OVERLAPPEDWINDOW;
    AdjustWindowRect(&bounds, style, FALSE);
    auto window = CreateWindowExW(0, cls.lpszClassName, L"VOID Test Pattern", style,
        game ? GetSystemMetrics(SM_CXSCREEN) - 2 : (bench ? 0 : CW_USEDEFAULT),
        game ? GetSystemMetrics(SM_CYSCREEN) - 2 : (bench ? 0 : CW_USEDEFAULT),
        bounds.right - bounds.left, bounds.bottom - bounds.top,
        nullptr, nullptr, instance, nullptr);
    if (!window || !pattern.init(window)) return 1;
    SetWindowLongPtrW(window, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(&pattern));
    if (!game) ShowWindow(window, SW_SHOWNOACTIVATE);
    if (bench) SetWindowPos(window, HWND_BOTTOM, 0, 0, 0, 0,
                           SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
    // Give WGC enough fresh frames for a 60 Hz recording despite variable
    // GDI present times. Only the player benchmark opts into a shorter period.
    wchar_t step[4]{};
    if (bench) GetEnvironmentVariableW(L"VOIDREPLAY_BENCH_STEP_MS", step, 4);
    const LONG period = step[1] == 0 && step[0] == L'3' ? 3 :
                        step[1] == 0 && step[0] == L'6' ? 6 : 16;
    Trace trace(seconds, period);
    Pulse pulse;
    pattern.audio = pulse.start(bench && !resize && !GetEnvironmentVariableW(L"VOIDREPLAY_BENCH_SOUND", nullptr, 0));
    const auto start = GetTickCount64();
    HANDLE timer = CreateWaitableTimerExW(nullptr, nullptr, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
    LARGE_INTEGER first{};
    first.QuadPart = -10000;
    if (timer && !SetWaitableTimer(timer, &first, period, nullptr, nullptr, FALSE)) {
        CloseHandle(timer);
        timer = nullptr;
    }
    bool running = true, narrow = false, sizeError = false;
    while (running) {
        MSG msg{};
        while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            if (msg.message == WM_QUIT) { running = false; break; }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        const auto elapsed = GetTickCount64() - start;
        if (!running || elapsed >= uint64_t(seconds) * 1000) break;
        const auto pollStart = trace.now();
        if (pattern.audio && !pulse.update(pattern.sample)) pattern.audio = false;
        if (!pattern.audio) pattern.sample = elapsed * rate / 1000;
        const auto pollEnd = trace.now();
        if (resize) {
            // Normal replay cuts at 6 and 17 seconds. Each clip must contain
            // both transitions, away from flashes on whole-second boundaries.
            const auto ms = pattern.sample * 1000 / rate;
            const bool next = (ms >= 3350 && ms < 4500) || (ms >= 14350 && ms < 15500);
            if (next != narrow) {
                const int w = next ? 1280 : 1920, h = next ? 960 : 1080;
                RECT actual{};
                if (!SetWindowPos(window, nullptr, 0, 0, w, h, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER) ||
                    !GetClientRect(window, &actual) || actual.right != w || actual.bottom != h) {
                    sizeError = true;
                    break;
                }
                narrow = next;
            }
        }
        const BOOL drawn = RedrawWindow(window, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW);
        trace.add(pollStart, pollEnd, pattern.sample, pattern.paintCount, pattern.audio, drawn);
        MsgWaitForMultipleObjectsEx(timer ? 1 : 0, timer ? &timer : nullptr, timer ? 100 : 16,
            QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    }
    if (timer) CloseHandle(timer);
    if (IsWindow(window)) DestroyWindow(window);
    if (sizeError) return 3;
    return pattern.audio ? 0 : 2;
}
