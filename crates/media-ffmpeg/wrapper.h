/* Pure C wrapper header for bindgen against FFmpeg 8.1.4 (zero C++). */
#include <errno.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/error.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/mathematics.h>
#include <libavutil/mem.h>
#include <libavutil/opt.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

static const int VR_AVERROR_EAGAIN = AVERROR(EAGAIN);
static const int VR_AVERROR_EINVAL = AVERROR(EINVAL);
static const int VR_AVERROR_EOF = AVERROR_EOF;
