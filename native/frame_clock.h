#pragma once
#include <cstdint>

// Keep deadlines in (microseconds * fps). Repeatedly adding a rounded
// 16,667 us period would drift by 1.2 ms every minute at 60 fps.
class FrameClock {
    static constexpr int64_t period = 1'000'000;
    const int64_t fps;
    int64_t next = 0;
    int64_t previous = -1;
public:
    explicit FrameClock(int rate) : fps(rate) {}
    bool started() const { return previous >= 0; }
    bool ready(int64_t pts) const {
        if (pts < 0 || pts <= previous) return false;
        if (!started()) return true;
        // Tolerate small WGC timestamp jitter, without accepting bursts
        // immediately after a delayed frame. Never rewrite a source PTS.
        return pts * fps + period / 8 >= next && (pts - previous) * fps >= period / 2;
    }
    void submit(int64_t pts) {
        const auto now = pts * fps;
        if (!started() || now - next >= period) next = now;
        next += period;
        previous = pts;
    }
};
