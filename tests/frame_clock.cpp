#include "../native/frame_clock.h"
#include <cassert>
#include <cstdio>
#include <initializer_list>

// Use absolute QPC-like timestamps, including fractional frame rates.
static int sample(int hz, int target, int seconds, bool jitter = false) {
    FrameClock clock(target);
    int total = 0;
    for (int64_t n = 0; n < hz * seconds; ++n) {
        const auto pts = 100'000'000'000LL + (n * 1'000'000 + hz / 2) / hz +
                         (jitter ? (n & 1 ? 700 : -700) : 0);
        if (clock.ready(pts)) {
            clock.submit(pts);
            assert(!clock.ready(pts));
            assert(!clock.ready(pts - 1));
            ++total;
        }
    }
    return total;
}

int main() {
    for (const int rate : {30, 60}) {
        for (const int hz : {60, 120, 144, 240}) {
            const auto sent = sample(hz, rate, 1800);
            assert(sent == rate * 1800);
            std::printf("%d Hz -> %d fps, %d accepted in 1800 s\n", hz, rate, sent);
        }
        assert(sample(rate, rate, 1800, true) == rate * 1800);
    }
    FrameClock fractional(60);
    for (int64_t n=0; n<108000; ++n) {
        const auto t = n * 1001 * 1000 / 60;
        assert(fractional.ready(t));
        fractional.submit(t);
    }
    assert(!fractional.ready(-1));
    const auto delayed=2'000'000'000LL;
    assert(fractional.ready(delayed));
    fractional.submit(delayed);
    assert(!fractional.ready(delayed + 500));
    assert(fractional.ready(delayed + 16666));
    std::puts("Timestamp jitter, 59.94 Hz, non-monotonic input and pause OK");
}
