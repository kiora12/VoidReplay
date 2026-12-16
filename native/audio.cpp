// WASAPI -> per-source, QPC-aligned PCM -> continuous AAC-LC. All COM calls
// and encoding run on the audio thread, independently of capture and remux.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include "vr.h"
#include <windows.h>
#include <audioclient.h>
#include <audioclientactivationparams.h>
#include <mmdeviceapi.h>
#include <tlhelp32.h>
#include <wrl.h>
#include <ks.h>
#include <ksmedia.h>
#include <initguid.h>
#include <functiondiscoverykeys_devpkey.h>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <vector>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/mathematics.h>
#include <libswresample/swresample.h>
}

namespace {
using namespace Microsoft::WRL;
using Tick = int64_t; // Absolute QPC rescaled to audio frames.
constexpr int hz = 48000, block = 1024;
constexpr Tick holdback = hz / 10; // Allow for endpoint periods and scheduling jitter.
using Pair = std::array<float, 2>;
static_assert(sizeof(Pair) == 2 * sizeof(float));

Tick clock_samples() {
    static const Tick freq = [] { LARGE_INTEGER n; QueryPerformanceFrequency(&n); return n.QuadPart; }();
    LARGE_INTEGER n;
    QueryPerformanceCounter(&n);
    return av_rescale(n.QuadPart, hz, freq);
}
void check(HRESULT hr, const char* message) {
    if (SUCCEEDED(hr)) return;
    char code[32];
    std::snprintf(code, sizeof(code), " (HRESULT 0x%08lX)", static_cast<unsigned long>(hr));
    throw std::runtime_error(std::string(message) + code);
}
void ff(int result, const char* message) {
    if (result >= 0) return;
    char code[AV_ERROR_MAX_STRING_SIZE]{};
    av_strerror(result, code, sizeof(code));
    throw std::runtime_error(std::string(message) + " (" + code + ")");
}
struct Apartment {
    HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ~Apartment() { if (SUCCEEDED(hr)) CoUninitialize(); }
};
struct Close { void operator()(HANDLE h) const { if (h != INVALID_HANDLE_VALUE) CloseHandle(h); } };
using Handle = std::unique_ptr<void, Close>;
struct CoFree { void operator()(void* p) const { CoTaskMemFree(p); } };
struct Prop : PROPVARIANT {
    Prop() : PROPVARIANT{} {}
    ~Prop() { PropVariantClear(this); }
};

ComPtr<IMMDeviceEnumerator> enumerator() {
    ComPtr<IMMDeviceEnumerator> e;
    check(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&e)),
          "Не удалось получить устройства звука");
    return e;
}

// Keep all completion state on the COM object. The OS may retain it after
// timeout or cancellation, so it must not reference the calling stack/Sink.
class Activation final : public RuntimeClass<RuntimeClassFlags<ClassicCom>,
                                            IActivateAudioInterfaceCompletionHandler, FtmBase> {
public:
    Handle done{CreateEventW(nullptr, TRUE, FALSE, nullptr)};
    ComPtr<IAudioClient> client;
    HRESULT status = E_PENDING;
    STDMETHODIMP ActivateCompleted(IActivateAudioInterfaceAsyncOperation* op) override {
        HRESULT result = E_FAIL;
        ComPtr<IUnknown> unknown;
        status = op->GetActivateResult(&result, &unknown);
        if (SUCCEEDED(status)) status = result;
        if (SUCCEEDED(status)) status = unknown ? unknown.As(&client) : E_POINTER;
        SetEvent(done.get());
        return S_OK;
    }
};

struct Cancelled {};
ComPtr<IAudioClient> process_client(DWORD pid, const Sink& sink) {
    auto callback = Make<Activation>();
    if (!callback || !callback->done) throw std::runtime_error("Не удалось создать событие WASAPI");
    AUDIOCLIENT_ACTIVATION_PARAMS settings{};
    settings.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
    settings.ProcessLoopbackParams.TargetProcessId = pid;
    settings.ProcessLoopbackParams.ProcessLoopbackMode = PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE;
    PROPVARIANT param{};
    param.vt = VT_BLOB;
    param.blob = {sizeof(settings), reinterpret_cast<BYTE*>(&settings)};
    ComPtr<IActivateAudioInterfaceAsyncOperation> op;
    check(ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, __uuidof(IAudioClient),
                                      &param, callback.Get(), &op), "Захват звука процесса недоступен");
    const Tick until = clock_samples() + 5 * hz;
    for (;;) {
        if (sink.stopped(sink.ctx)) throw Cancelled{};
        DWORD wait = WaitForSingleObject(callback->done.get(), 50);
        if (wait == WAIT_OBJECT_0) break;
        if (wait != WAIT_TIMEOUT || clock_samples() >= until)
            throw std::runtime_error("WASAPI не ответил при включении звука процесса");
    }
    check(callback->status, "Не удалось получить звук процесса");
    return callback->client;
}

void check_chat(DWORD game, DWORD chat) {
    if (!chat) return;
    if (!game) throw std::runtime_error("В общий звук Windows уже входит чат. Выберите звук игры.");
    Handle snap(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
    PROCESSENTRY32W info{};
    info.dwSize = sizeof(info);
    if (snap.get() == INVALID_HANDLE_VALUE || !Process32FirstW(snap.get(), &info))
        throw std::runtime_error("Не удалось сверить процессы игры и чата");
    std::unordered_map<DWORD, DWORD> parents;
    do { parents[info.th32ProcessID] = info.th32ParentProcessID; }
    while (Process32NextW(snap.get(), &info));
    if (!parents.contains(game) || !parents.contains(chat))
        throw std::runtime_error("Окно игры или чат уже закрыты. Выберите процессы заново.");
    auto includes = [&](DWORD root, DWORD node) {
        for (size_t i = 0; node && i <= parents.size(); ++i) {
            if (node == root) return true;
            auto it = parents.find(node);
            if (it == parents.end()) break;
            node = it->second;
        }
        return false;
    };
    if (includes(game, chat) || includes(chat, game))
        throw std::runtime_error("У игры и чата пересекаются процессы. Во избежание эха отключите отдельный чат.");
}

// Transient alignment window only. One second of PCM per source, never the
// replay history. A missing timestamp yields silence, not previously used data.
struct Window {
    struct Cell { Tick at = -1; Pair value{}; };
    std::vector<Cell> ring = std::vector<Cell>(hz);
    void put(Tick t, Pair p) { if (t >= 0) ring[t % hz] = {t,p}; }
    Pair get(Tick t) const {
        if (t < 0) return {};
        const auto& cell = ring[t % hz];
        return cell.at == t ? cell.value : Pair{};
    }
};

struct Resampler {
    SwrContext* swr = nullptr;
    int input_rate = 0;
    bool packed24 = false;
    int channels = 0;
    std::vector<int32_t> unpacked;
    std::vector<Pair> converted;
    ~Resampler() { swr_free(&swr); }

    void init(const WAVEFORMATEX& f, UINT32 capacity) {
        input_rate = static_cast<int>(f.nSamplesPerSec);
        channels = f.nChannels;
        if (input_rate < 8000 || input_rate > 768000 || channels < 1 || channels > 32 ||
            f.nBlockAlign != channels * (f.wBitsPerSample / 8) || capacity > f.nSamplesPerSec * 2)
            throw std::runtime_error("Неподдерживаемые параметры устройства звука");
        WORD tag = f.wFormatTag;
        DWORD mask = 0;
        if (tag == WAVE_FORMAT_EXTENSIBLE && f.cbSize >= 22) {
            const auto& ext = reinterpret_cast<const WAVEFORMATEXTENSIBLE&>(f);
            mask = ext.dwChannelMask;
            if (ext.SubFormat == KSDATAFORMAT_SUBTYPE_PCM) tag = WAVE_FORMAT_PCM;
            if (ext.SubFormat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT) tag = WAVE_FORMAT_IEEE_FLOAT;
        }
        AVSampleFormat fmt = AV_SAMPLE_FMT_NONE;
        if (tag == WAVE_FORMAT_IEEE_FLOAT && f.wBitsPerSample == 32) fmt = AV_SAMPLE_FMT_FLT;
        if (tag == WAVE_FORMAT_PCM) {
            if (f.wBitsPerSample == 16) fmt = AV_SAMPLE_FMT_S16;
            if (f.wBitsPerSample == 32) fmt = AV_SAMPLE_FMT_S32;
            if (f.wBitsPerSample == 24) {
                fmt = AV_SAMPLE_FMT_S32;
                packed24 = true;
                unpacked.resize(static_cast<size_t>(capacity) * channels);
            }
        }
        if (fmt == AV_SAMPLE_FMT_NONE) throw std::runtime_error("Неизвестный формат звука WASAPI");
        AVChannelLayout in{}, stereo = AV_CHANNEL_LAYOUT_STEREO;
        if (mask) ff(av_channel_layout_from_mask(&in, mask), "Каналы устройства");
        if (in.nb_channels != channels) {
            av_channel_layout_uninit(&in);
            av_channel_layout_default(&in, channels);
        }
        int result = swr_alloc_set_opts2(&swr, &stereo, AV_SAMPLE_FMT_FLT, hz,
                                         &in, fmt, input_rate, 0, nullptr);
        av_channel_layout_uninit(&in);
        ff(result, "Преобразование аудиоформата");
        if (channels == 1) {
            const double dual_mono[] = {1., 1.};
            ff(swr_set_matrix(swr, dual_mono, 1), "Моно в стерео");
        }
        ff(swr_init(swr), "Запуск преобразования аудио");
        converted.resize(static_cast<size_t>(av_rescale(capacity, hz, input_rate)) + 512);
    }
    int convert(const BYTE* raw, UINT32 frames) {
        if (packed24) {
            const size_t count = static_cast<size_t>(frames) * channels;
            for (size_t i = 0; i < count; ++i) {
                const BYTE* p = raw + 3 * i;
                unpacked[i] = static_cast<int32_t>((uint32_t(p[0]) << 8) |
                                  (uint32_t(p[1]) << 16) | (uint32_t(p[2]) << 24));
            }
            raw = reinterpret_cast<const BYTE*>(unpacked.data());
        }
        uint8_t* out = reinterpret_cast<uint8_t*>(converted.data());
        int n = swr_convert(swr, &out, static_cast<int>(converted.size()), &raw, static_cast<int>(frames));
        ff(n, "Ошибка пересчёта частоты звука");
        return n;
    }
};

struct Source {
    Handle ready{CreateEventW(nullptr, FALSE, FALSE, nullptr)};
    ComPtr<IAudioClient> client;
    ComPtr<IAudioCaptureClient> capture;
    Window samples;
    Resampler converter;
    std::vector<BYTE> scratch;
    UINT32 capacity = 0;
    WORD stride = 0;
    Tick next = -1, adjust_at = 0;
    float gain = 1.f;
    float peak = 0.f;
    bool running = false;
    int number = 0;
    ~Source() { if (running) client->Stop(); }

    void init(const Sink& sink, int index, DWORD pid, const wchar_t* mic, int volume) {
        number = index;
        if (!ready) throw std::runtime_error("Не удалось создать событие WASAPI");
        gain = std::clamp(volume, 0, 150) / 100.f;
        DWORD flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        WAVEFORMATEX process_pcm{WAVE_FORMAT_PCM, 2, hz, hz * 4, 4, 16, 0};
        std::unique_ptr<WAVEFORMATEX, CoFree> device_format;
        if (pid) {
            client = process_client(pid, sink);
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
        } else {
            auto devices = enumerator();
            ComPtr<IMMDevice> device;
            if (mic && *mic) {
                check(devices->GetDevice(mic, &device), "Выбранный микрофон недоступен");
                ComPtr<IMMEndpoint> endpoint;
                check(device.As(&endpoint), "Не удалось проверить вход микрофона");
                EDataFlow flow{};
                check(endpoint->GetDataFlow(&flow), "Не удалось определить тип устройства");
                if (flow != eCapture) throw std::runtime_error("Микрофон должен быть устройством ввода");
            } else {
                if (index != 0) throw std::runtime_error("Не задан источник звука");
                check(devices->GetDefaultAudioEndpoint(eRender, eConsole, &device), "Нет устройства вывода Windows");
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            check(device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr,
                                   reinterpret_cast<void**>(client.GetAddressOf())), "Не удалось включить устройство звука");
            WAVEFORMATEX* raw = nullptr;
            check(client->GetMixFormat(&raw), "Не удалось определить формат звука");
            device_format.reset(raw);
        }
        auto* fmt = pid ? &process_pcm : device_format.get();
        check(client->Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, fmt, nullptr), "Запуск WASAPI");
        check(client->GetBufferSize(&capacity), "Не удалось получить размер аудиобуфера");
        check(client->GetService(IID_PPV_ARGS(&capture)), "Получение аудиопотока");
        check(client->SetEventHandle(ready.get()), "Настройка события WASAPI");
        converter.init(*fmt, capacity);
        stride = fmt->nBlockAlign;
        scratch.resize(static_cast<size_t>(capacity) * stride);
    }

    void start() {
        check(client->Start(), "Устройство звука не запустилось. Проверьте доступ и настройки Windows.");
        running = true;
    }
    void drain(const Sink& sink) {
        for (int i = 0; i < 32; ++i) {
            UINT32 count = 0;
            DWORD flags = 0;
            BYTE* bytes = nullptr;
            UINT64 qpc100ns = 0;
            HRESULT hr = capture->GetBuffer(&bytes, &count, &flags, nullptr, &qpc100ns);
            if (hr == AUDCLNT_S_BUFFER_EMPTY) break;
            check(hr, number == 1 ? "Микрофон отключён или недоступен. Проверьте вход." :
                                   "Ошибка захвата звука. Проверьте источник и перезапустите повтор.");
            if (count == 0) break;
            if (count > capacity || (!bytes && !(flags & AUDCLNT_BUFFERFLAGS_SILENT))) {
                capture->ReleaseBuffer(count);
                throw std::runtime_error("WASAPI вернул неверный размер аудиобуфера");
            }
            const size_t size = static_cast<size_t>(count) * stride;
            if (flags & AUDCLNT_BUFFERFLAGS_SILENT) std::memset(scratch.data(), 0, size);
            else std::memcpy(scratch.data(), bytes, size);
            check(capture->ReleaseBuffer(count), "Ошибка освобождения аудиобуфера");

            const Tick now = clock_samples();
            // WASAPI already returns QPC in units of 100 ns. Do not divide
            // this by the performance counter frequency a second time.
            const Tick stamp = av_rescale(static_cast<int64_t>(qpc100ns), hz, 10000000);
            const bool valid = !(flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR) &&
                               stamp > now - hz && stamp < now + hz / 20;
            const Tick delayed = swr_get_delay(converter.swr, hz);
            const Tick anchor = valid ? stamp - delayed : now - av_rescale(count, hz, converter.input_rate);
            if (next < 0) { next = anchor; adjust_at = now + hz; }
            const Tick delta = valid ? anchor - next : 0;
            const bool gap = (flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY) != 0;
            if (std::abs(delta) > hz / 25 || (gap && std::abs(delta) > hz / 500)) {
                // A real hole must remain a hole. Re-anchor after losing input
                // and discard filter state from the other side of the gap.
                swr_close(converter.swr);
                ff(swr_init(converter.swr), "Восстановление аудио");
                next = stamp;
                adjust_at = now + hz;
                sink.event(sink.ctx, 0, number, "Обнаружен разрыв в звуке. Временная шкала восстановлена.");
            } else if (valid && now >= adjust_at) {
                // Smooth small independent device-clock errors over a second.
                if (std::abs(delta) >= hz / 500)
                    ff(swr_set_compensation(converter.swr, static_cast<int>(std::clamp<Tick>(delta, -48, 48)), hz),
                       "Коррекция дрейфа аудио");
                adjust_at = now + hz;
            }
            int converted = converter.convert(scratch.data(), count);
            for (int j = 0; j < converted; ++j) {
                Pair p = converter.converted[j];
                for (auto& sample : p) {
                    if (!std::isfinite(sample)) sample = 0;
                    peak = std::max(peak, std::abs(sample));
                }
                samples.put(next++, p);
            }
        }
    }
};

struct Aac {
    int id = 0;
    AVCodecContext* encoder = nullptr;
    AVFrame* frame = nullptr;
    AVPacket* packet = nullptr;
    ~Aac() {
        av_packet_free(&packet);
        av_frame_free(&frame);
        avcodec_free_context(&encoder);
    }
    void init(const Sink& sink, int stream, int kbps) {
        id = stream;
        auto codec = avcodec_find_encoder_by_name("aac");
        if (!codec) throw std::runtime_error("В FFmpeg нет кодировщика AAC");
        encoder = avcodec_alloc_context3(codec);
        frame = av_frame_alloc();
        packet = av_packet_alloc();
        if (!encoder || !frame || !packet) throw std::bad_alloc();
        encoder->profile = AV_PROFILE_AAC_LOW;
        encoder->sample_rate = hz;
        encoder->sample_fmt = AV_SAMPLE_FMT_FLTP;
        av_channel_layout_default(&encoder->ch_layout, 2);
        encoder->bit_rate = std::clamp(kbps, 32, 512) * 1000;
        encoder->time_base = AVRational{1,hz};
        encoder->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
        ff(avcodec_open2(encoder, codec, nullptr), "Запуск кодировщика AAC");
        if (encoder->frame_size != block || encoder->extradata_size <= 0)
            throw std::runtime_error("Неверная конфигурация AAC-LC");
        frame->format = encoder->sample_fmt;
        frame->sample_rate = hz;
        frame->nb_samples = block;
        ff(av_channel_layout_copy(&frame->ch_layout, &encoder->ch_layout), "Каналы AAC");
        ff(av_frame_get_buffer(frame, 0), "Выделение аудиобуфера");
        sink.config(sink.ctx, id, encoder->extradata, encoder->extradata_size, hz, 2);
    }
    void submit(const Sink& sink, AVFrame* input) {
        ff(avcodec_send_frame(encoder, input), "Кодирование AAC");
        for (;;) {
            int result = avcodec_receive_packet(encoder, packet);
            if (result == AVERROR(EAGAIN) || result == AVERROR_EOF) break;
            ff(result, "Получение пакета AAC");
            // libavcodec has already adjusted PTS for AAC priming. Convert
            // endpoints separately to avoid accumulated rounding errors.
            Tick start = av_rescale(packet->pts, 1000000, hz);
            Tick end = av_rescale(packet->pts + packet->duration, 1000000, hz);
            sink.packet(sink.ctx, id, start, end - start, 1, packet->data, packet->size);
            av_packet_unref(packet);
        }
    }
    void write(const Sink& sink, Tick at, const Pair* samples, int n) {
        ff(av_frame_make_writable(frame), "Подготовка кадров AAC");
        frame->pts = at;
        frame->nb_samples = n;
        for (int ch = 0; ch < 2; ++ch) {
            float* dst = reinterpret_cast<float*>(frame->data[ch]);
            for (int i = 0; i < n; ++i) dst[i] = samples[i][ch];
        }
        submit(sink, frame);
    }
};

struct Mixer {
    std::array<Source*,3> src{};
    std::array<Aac,4> tracks;
    float limiter = 1.f;
    Pair sum(Tick at) const {
        Pair result{};
        for (auto* s : src) {
            if (!s || s->gain == 0.f) continue;
            Pair p = s->samples.get(at);
            for (int c = 0; c < 2; ++c) result[c] += p[c] * s->gain;
        }
        return result;
    }
    float ceiling(Tick at, int n) const {
        float peak = 1.f;
        for (int i = 0; i < n; ++i) {
            Pair p = sum(at + i);
            peak = std::max({peak, std::abs(p[0]), std::abs(p[1])});
        }
        return 0.88f / peak;
    }
    void write(const Sink& sink, Tick at, int n) {
        std::array<Pair,block> buf{};
        // Stereo-linked lookahead. Reduce gain ahead of loud speech, then
        // release smoothly. Keep spare headroom for subsequent lossy encoding.
        const float safe = ceiling(at, n);
        const float from = std::min(limiter, safe);
        const float to = std::min({safe, ceiling(at + n, block), from + 0.075f});
        for (int i = 0; i < n; ++i) {
            buf[i] = sum(at + i);
            float scale = from + (to - from) * ((i + 1.f) / n);
            for (auto& sample : buf[i]) sample *= scale;
        }
        limiter = to;
        tracks[0].write(sink, at, buf.data(), n);
        // Isolated inputs are pre-fader: muting or limiting the stereo mix
        // must not prevent a later re-mix using the separate tracks.
        for (size_t k = 0; k < src.size(); ++k) {
            auto& out = tracks[k+1];
            if (!out.encoder) continue;
            for (int i = 0; i < n; ++i) buf[i] = src[k]->samples.get(at + i);
            out.write(sink, at, buf.data(), n);
        }
    }
};

int record(Sink sink, DWORD pid, const wchar_t* mic, DWORD chat, bool separate,
           int mix_kbps, int mic_kbps, int chat_kbps, int game_vol, int mic_vol, int chat_vol) {
    Apartment com;
    check(com.hr, "Для звука нужен отдельный поток MTA");
    check_chat(pid, chat);
    if (sink.stopped(sink.ctx)) return 0;
    Mixer mixer;
    std::array<std::unique_ptr<Source>,3> inputs;
    std::array<HANDLE,3> events{};
    DWORD count = 0;
    auto add = [&](int index, DWORD target, const wchar_t* id, int volume, const char* name) {
        auto& source = inputs[index];
        source = std::make_unique<Source>();
        try { source->init(sink, index, target, id, volume); }
        catch (const std::runtime_error& ex) {
            throw std::runtime_error(std::string(name) + ". " + ex.what());
        }
        mixer.src[index] = source.get();
        events[count++] = source->ready.get();
    };
    add(0, pid, nullptr, game_vol, pid ? "Звук игры" : "Звук Windows");
    if (mic && *mic) add(1, 0, mic, mic_vol, "Микрофон");
    if (chat) add(2, chat, nullptr, chat_vol, "Голосовой чат");
    mixer.tracks[0].init(sink, 1, mix_kbps);
    if (separate) {
        mixer.tracks[1].init(sink, 2, mix_kbps);
        if (inputs[1]) mixer.tracks[2].init(sink, 3, mic_kbps);
        if (inputs[2]) mixer.tracks[3].init(sink, 4, chat_kbps);
    }
    if (sink.stopped(sink.ctx)) return 0;
    Tick cursor = clock_samples();
    Tick meter = cursor;
    for (auto& input : inputs) if (input) input->start();
    for (;;) {
        bool stopping = sink.stopped(sink.ctx) != 0;
        for (auto& input : inputs) if (input) input->drain(sink);
        Tick now = clock_samples();
        if (now >= meter) {
            for (auto& input : inputs) {
                if (!input) continue;
                int pct = static_cast<int>(std::lround(100.f * std::min(input->peak, 1.f)));
                sink.event(sink.ctx, 3 + input->number, pct, "");
                input->peak = 0;
            }
            meter = now + hz / 10;
        }
        Tick until = stopping ? now : now - holdback;
        // A sleep/resume or a stalled process must never produce minutes of
        // invented silence or block shutdown trying to catch up.
        if (until > cursor + hz / 2) {
            cursor = until - holdback;
            sink.event(sink.ctx, 0, 0, "Долгая пауза в захвате звука. Пропущен недоступный участок.");
        }
        while (until - cursor >= block) {
            mixer.write(sink, cursor, block);
            cursor += block;
        }
        if (stopping) {
            if (until > cursor) mixer.write(sink, cursor, static_cast<int>(until - cursor));
            for (auto& out : mixer.tracks) if (out.encoder) out.submit(sink, nullptr);
            return 0;
        }
        if (WaitForMultipleObjects(count, events.data(), FALSE, 15) == WAIT_FAILED)
            throw std::runtime_error("Сбой ожидания пакетов WASAPI");
    }
}
} // namespace

extern "C" int vr_audio(Sink sink, uint32_t pid, const wchar_t* mic, uint32_t chat, int separate,
                        int mix_kbps, int mic_kbps, int chat_kbps, int game_vol, int mic_vol, int chat_vol) {
    if (!sink.stopped || !sink.config || !sink.packet || !sink.event) return -1;
    try {
        return record(sink, pid, mic, chat, separate != 0, mix_kbps, mic_kbps, chat_kbps,
                      game_vol, mic_vol, chat_vol);
    } catch (const Cancelled&) {
        return 0;
    } catch (const std::exception& e) {
        if (sink.stopped(sink.ctx)) return 0;
        sink.event(sink.ctx, -1, 0, e.what());
    } catch (...) {
        sink.event(sink.ctx, -1, 0, "Неизвестная ошибка аудиозахвата");
    }
    return -1;
}

extern "C" void vr_mics(void* ctx, void (*item)(void*, const wchar_t*, const wchar_t*)) {
    if (!item) return;
    try {
        Apartment com;
        if (com.hr != RPC_E_CHANGED_MODE) check(com.hr, "COM");
        auto devices = enumerator();
        ComPtr<IMMDeviceCollection> collection;
        if (FAILED(devices->EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE, &collection))) return;
        UINT size = 0;
        if (FAILED(collection->GetCount(&size))) return;
        for (UINT i = 0; i < size; ++i) {
            ComPtr<IMMDevice> device;
            ComPtr<IPropertyStore> props;
            LPWSTR id = nullptr;
            if (FAILED(collection->Item(i, &device)) || FAILED(device->GetId(&id))) continue;
            std::unique_ptr<wchar_t, CoFree> free_id(id);
            Prop name;
            if (SUCCEEDED(device->OpenPropertyStore(STGM_READ, &props)) &&
                SUCCEEDED(props->GetValue(PKEY_Device_FriendlyName, &name)) &&
                name.vt == VT_LPWSTR && name.pwszVal)
                item(ctx, id, name.pwszVal);
            else item(ctx, id, id);
        }
    } catch (...) { /* A missing or inaccessible endpoint is never selected by default. */ }
}
