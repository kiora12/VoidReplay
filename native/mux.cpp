#include <cstdint>
#include <cstring>
#include <new>
extern "C" {
#include <libavformat/avformat.h>
#include <libavutil/opt.h>
}

namespace {
struct Output {
    AVFormatContext* out{};
    AVStream* tracks[5]{};
    int fps{};
    bool open{};
    bool fragmented{};
    int64_t previous[5]{-1,-1,-1,-1,-1};
    ~Output(){
        if(out) {
            if(out->pb) avio_closep(&out->pb);
            avformat_free_context(out);
        }
    }
};
}
extern "C" Output* vr_new(const char* dest,int fps,int fragmented){
    auto m = new(std::nothrow) Output;
    if(!m) return nullptr;
    m->fps=fps;
    m->fragmented=fragmented!=0;
    if(avformat_alloc_output_context2(&m->out,nullptr,"mp4",dest)<0 ||
       avio_open(&m->out->pb,dest,AVIO_FLAG_WRITE)<0){delete m;return nullptr;}
    return m;
}
extern "C" int vr_add(Output* m,int i,int w,int h,const uint8_t* extra,int size){
    if(i<0||i>4||m->tracks[i]||size<0||size>1024*1024)return -1;
    auto s=avformat_new_stream(m->out,nullptr);
    if(!s)return -1;
    m->tracks[i]=s;
    auto p=s->codecpar;
    s->time_base={1,i?w:90000};
    p->codec_type=i?AVMEDIA_TYPE_AUDIO:AVMEDIA_TYPE_VIDEO;
    p->codec_id=i?AV_CODEC_ID_AAC:AV_CODEC_ID_H264;
    if(!i){
        p->width=w;p->height=h;
        p->format=AV_PIX_FMT_YUV420P;
        p->color_range=AVCOL_RANGE_MPEG;
        p->color_space=AVCOL_SPC_BT709;
        p->color_primaries=AVCOL_PRI_BT709;
        p->color_trc=AVCOL_TRC_BT709;
        s->avg_frame_rate={m->fps,1};
    }else{
        p->sample_rate=w;
        av_channel_layout_default(&p->ch_layout,h);
        p->frame_size=1024;
        const char* names[]={"","Mix","Game","Mic","Chat"};
        av_dict_set(&s->metadata,"handler_name",names[i],0);
        s->disposition=i==1?AV_DISPOSITION_DEFAULT:0;
    }
    if(size){
        p->extradata=(uint8_t*)av_mallocz((size_t)size+AV_INPUT_BUFFER_PADDING_SIZE);
        if(!p->extradata)return -1;
        p->extradata_size=size;
        std::memcpy(p->extradata,extra,size);
    }
    return 0;
}
extern "C" int vr_header(Output* m) {
    if(!m->tracks[0])return -1;
    int e=av_opt_set(m->out->priv_data,"movflags",m->fragmented?"frag_keyframe+empty_moov+default_base_moof":"frag_keyframe+hybrid_fragmented",0);
    if(e<0)return e;
    m->out->max_interleave_delta=500000;
    e=avformat_write_header(m->out,nullptr);
    m->open=e>=0;
    return e;
}
extern "C" int vr_write(Output* m,int i,int64_t t,int64_t duration,int key,const uint8_t* data,int n){
    if(i<0||i>4||!m->tracks[i]||!m->open||n<=0||t<0)return -1;
    AVPacket* p=av_packet_alloc();
    if(!p)return -1;
    int e=av_new_packet(p,n);
    if(e>=0){
        std::memcpy(p->data,data,n);
        p->stream_index=m->tracks[i]->index;
        p->pts=p->dts=t;
        p->duration=duration;
        if(key)p->flags|=AV_PKT_FLAG_KEY;
        av_packet_rescale_ts(p,AVRational{1,1000000},m->tracks[i]->time_base);
        if(i)p->duration=1024;
        if(p->dts<=m->previous[i]) e=AVERROR(EINVAL);
        else{
            m->previous[i]=p->dts;
            e=av_interleaved_write_frame(m->out,p);
            if(e>=0)e=m->out->pb->error;
        }
    }
    av_packet_free(&p);
    return e;
}
extern "C" int vr_close(Output* m){
    int e=m->open?av_write_trailer(m->out):-1;
    avio_flush(m->out->pb);
    int f=m->out->pb->error;
    int g=avio_closep(&m->out->pb);
    delete m;
    return e<0?e:(f<0?f:g);
}
