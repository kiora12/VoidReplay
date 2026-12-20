#pragma once
#include <cstdint>
// Blocking calls. All callbacks synchronous. Userdata lives until the call returns.
struct Sink {
  void *ctx;
  int (*stopped)(void*);
  // stream 0 video, 1..4 audio (mix, game, microphone, chat). Report config once before packets.
  void (*config)(void*, int stream, const uint8_t* extradata, int len, int rate_or_width, int channels_or_height);
  void (*packet)(void*, int stream, int64_t pts_us, int64_t duration_us, int key, const uint8_t* bytes, int len);
  // kind: -1 fatal, 0 log, 1 source closed, 2 dropped video count; 3..5 peak % game/mic/chat
  // 6: generation of a visible overlay confirmed as excluded by this session.
  void (*event)(void*, int kind, int value, const char* utf8);
};
extern "C" int vr_request_overlay_filter();
extern "C" int vr_video(Sink sink, uintptr_t hwnd, int monitor, int width, int height, int fps, int bitrate, int fast, uintptr_t excludeOverlay);
// pid 0 = system, >0 process. mic empty = off. chat 0 = off. Volumes 0..150%.
extern "C" int vr_audio(Sink sink, uint32_t pid, const wchar_t* mic, uint32_t chat, int separate,
 int mix_kbps, int mic_kbps, int chat_kbps, int game_vol, int mic_vol, int chat_vol);
extern "C" void vr_mics(void* ctx, void (*item)(void*,const wchar_t* id,const wchar_t* name));
