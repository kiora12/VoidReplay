#include <windows.h>
#include <shellapi.h>
#include <dwmapi.h>
#include <string>
#include <array>
#include <algorithm>
#include <cstdint>
#include <cwchar>
#include <utility>
extern "C" void vr_desktop_end();
extern "C" int64_t vr_now(){
    LARGE_INTEGER c,f;
    QueryPerformanceCounter(&c); QueryPerformanceFrequency(&f);
    return c.QuadPart/f.QuadPart*1000000 + (c.QuadPart%f.QuadPart)*1000000/f.QuadPart;
}
using Source=void(*)(void*,uintptr_t,DWORD,int,const wchar_t*,const wchar_t*);
namespace {
struct List { Source item;void* ctx; };
BOOL CALLBACK add_window(HWND w,LPARAM data){
    DWORD pid=0,cloaked=0;
    GetWindowThreadProcessId(w,&pid);
    if(!pid||pid==GetCurrentProcessId()||!IsWindowVisible(w)||(GetWindowLongPtrW(w,GWL_EXSTYLE)&WS_EX_TOOLWINDOW))return TRUE;
    DwmGetWindowAttribute(w,DWMWA_CLOAKED,&cloaked,sizeof(cloaked));
    if(cloaked)return TRUE;
    WCHAR name[512]{},path[2048]{};
    if(!GetWindowTextW(w,name,512))return TRUE;
    HANDLE proc=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,FALSE,pid);
    if(proc){
        DWORD n=2048;
        if(!QueryFullProcessImageNameW(proc,0,path,&n))path[0]=0;
        CloseHandle(proc);
    }
    List& l=*reinterpret_cast<List*>(data);
    l.item(l.ctx,(uintptr_t)w,pid,0,name,path);
    return TRUE;
}
BOOL CALLBACK add_monitor(HMONITOR m,HDC,LPRECT,LPARAM data){
    MONITORINFOEXW info{};info.cbSize=sizeof(info);
    if(GetMonitorInfoW(m,&info)){
        auto r=info.rcMonitor;
        WCHAR name[128]{};
        swprintf_s(name,L"Монитор %ls · %ld×%ld",info.szDevice,r.right-r.left,r.bottom-r.top);
        List& l=*reinterpret_cast<List*>(data);
        l.item(l.ctx,(uintptr_t)m,0,1,name,L"");
    }
    return TRUE;
}
// All state below belongs to the desktop thread. Only panel and mainPanel
// are borrowed from tao. The hidden host and the toast are owned here.
HWND host{}, panel{}, mainPanel{}, toast{}, previous{};
DWORD previousPid{};
HANDLE instance{};
HICON trayIcon{};  // exclusively the icon returned by CreateIcon
ATOM registeredClass{};
std::array<wchar_t,512> notice{};
HMONITOR nextNoticeMonitor{};
ULONGLONG noticeUntil{};
constexpr UINT_PTR noticeTimer=1;
constexpr UINT noticeLifetime=3000;
std::array<std::pair<int,int64_t>,64> actions{};
size_t firstAction{}, actionCount{};
// Values 0..4 are also the Rust key indices. Slot 5 is reserved.
enum Shortcut { keyClip, keyRecord, keyPause, keyMark, keyToggle, keyCount };
constexpr int keyBase=20;
std::array<uint32_t,keyCount> wanted{},registered{};
uint32_t blocked{};
HWND selected{};
bool activeGlobal{},editing{};
NOTIFYICONDATAW ni{};
int state=-1;
UINT taskbar=0;
bool diagnostic=false;
void (*wake_ui)() = nullptr;
constexpr auto hostTitle=L"VoidReplay.Instance.0.1.7";
constexpr auto className=L"VoidReplayHostV1";
void push(int index) {
    if(index==6 && actionCount && actions[(firstAction+actionCount-1)%actions.size()].first==6)return;
    if(actionCount>=actions.size())return;
    actions[(firstAction+actionCount)%actions.size()]={index,vr_now()};
    ++actionCount;
    if(wake_ui)wake_ui();
}

bool target_active(){
    const HWND fg=GetForegroundWindow();
    return fg && (selected==fg || activeGlobal || (fg==panel && panel!=mainPanel));
}
bool enabled(int i,bool game){
    if(editing)return false;
    if(i==keyToggle)return true;
    if(!game)return false;
    if(i==keyRecord)return true;
    if(i==keyClip)return state>0 && (state&1);
    return (i==keyPause||i==keyMark) && state>0 && (state&2);
}
bool register_key(int i,uint32_t value){
    return RegisterHotKey(host,keyBase+i,(value>>16)|MOD_NOREPEAT,value&65535)!=0;
}
void unregister_keys(){
    for(int i=0;i<keyCount;i++){
        if(registered[i])UnregisterHotKey(host,keyBase+i);
        registered[i]=0;
    }
}
void bind(){
    if(!host||diagnostic)return;
    const bool game=target_active();
    for(int i=0;i<keyCount;i++){
        const auto v=enabled(i,game)?wanted[i]:0;
        if(registered[i]==v)continue;
        if(registered[i])UnregisterHotKey(host,keyBase+i);
        registered[i]=0;
        if(v && !register_key(i,v)){
            if(!(blocked&(1u<<i)))push(10+i);
            blocked|=1u<<i;
        }else {registered[i]=v;blocked&=~(1u<<i);}
    }
}
void paint_notice(HWND w,HDC dc){
    RECT bounds{};
    if(!GetClientRect(w,&bounds))return;
    const UINT dpi=GetDpiForWindow(w);
    auto scale=[dpi](int n){return MulDiv(n,dpi?dpi:96,96);};
    auto oldBrush=SelectObject(dc,GetStockObject(DC_BRUSH));
    auto oldPen=SelectObject(dc,GetStockObject(NULL_PEN));
    auto brush=[dc](COLORREF c){SetDCBrushColor(dc,c);};
    auto tile=[&](int left,int top,int right,int bottom,int curve){
        RoundRect(dc,scale(left),scale(top),scale(right),scale(bottom),scale(curve),scale(curve));
    };
    auto glyph=[&](auto& points){
        for(auto& p:points){p.x=scale(p.x);p.y=scale(p.y);}
        Polygon(dc,points,static_cast<int>(sizeof(points)/sizeof(POINT)));
    };
    brush(RGB(105,101,135));
    FillRect(dc,&bounds,(HBRUSH)GetStockObject(DC_BRUSH));
    const int side=scale(1);
    brush(RGB(23,22,34));
    RoundRect(dc,side,side,bounds.right-side,bounds.bottom-side,scale(32),scale(32));

    const auto starts=[](const wchar_t* str){return wcsncmp(notice.data(),str,wcslen(str))==0;};
    const bool saved=starts(L"Клип сохранён")||starts(L"Запись сохранена")||starts(L"Видео сохранено");
    const bool saving=starts(L"Сохраняю клип")||starts(L"Сохраняю копию");
    const bool bell=starts(L"Уведомления включены");
    const bool record=starts(L"Запись включена");
    const bool stopped=starts(L"Запись выключена");
    const bool paused=starts(L"Запись на паузе");
    const bool failed=starts(L"Ошибка")||starts(L"Не удалось")||starts(L"Запись прервана");
    const COLORREF color=saved?RGB(110,224,182):record?RGB(255,116,142):
                         failed?RGB(255,172,128):RGB(192,174,255);
    brush(saved?RGB(30,58,54):record?RGB(68,35,51):failed?RGB(68,45,38):RGB(49,43,76));
    tile(16,17,62,63,30);
    brush(color);
    if(record)Ellipse(dc,scale(29),scale(30),scale(49),scale(50));
    else if(stopped)tile(31,32,47,48,7);
    else if(paused){tile(31,30,37,50,5);tile(41,30,47,50,5);}
    else if(failed){tile(37,28,41,43,4);tile(37,46,41,51,4);}
    else if(saving){
        POINT arrow[]={{37,28},{41,28},{41,39},{46,34},{49,37},{39,47},{29,37},{32,34},{37,39}};
        glyph(arrow);
        tile(28,49,50,52,3);
    }else if(bell){
        tile(37,28,41,33,4);
        tile(31,30,47,46,15);
        POINT rim[]={{31,38},{47,38},{47,42},{50,46},{50,47},{28,47},{28,46},{31,42}};
        glyph(rim);
        tile(36,49,42,52,3);
    }else if(saved){
        POINT tick[]={{27,40},{30,37},{37,44},{48,32},{51,35},{37,50}};
        glyph(tick);
    }else{
        POINT logo[]={{27,31},{33,31},{39,43},{45,31},{51,31},{41,50},{37,50}};
        glyph(logo);
    }
    SelectObject(dc,oldPen);
    SelectObject(dc,oldBrush);

    SetBkMode(dc,TRANSPARENT);
    auto font=[&](int size){
        return CreateFontW(-scale(size),0,0,0,FW_SEMIBOLD,FALSE,FALSE,0,DEFAULT_CHARSET,
                           0,0,CLEARTYPE_QUALITY,0,L"Segoe UI");
    };
    auto label=[&](const wchar_t* text,int top,int bottom,COLORREF tint,UINT flags){
        RECT area{scale(78),scale(top),bounds.right-scale(16),scale(bottom)};
        SetTextColor(dc,tint);
        DrawTextW(dc,text,-1,&area,flags|DT_NOPREFIX|DT_END_ELLIPSIS);
    };
    HFONT body=font(17);
    auto prior=body?SelectObject(dc,body):nullptr;
    const auto text=notice.data();
    SIZE metrics{};
    const bool single=GetTextExtentPoint32W(dc,text,static_cast<int>(wcslen(text)),&metrics) &&
                      metrics.cx<=bounds.right-scale(94) && !wcspbrk(text,L"\r\n");
    label(text,single?34:27,single?62:73,RGB(246,245,255),
          single?DT_SINGLELINE|DT_VCENTER:DT_WORDBREAK|DT_EDITCONTROL);
    if(prior)SelectObject(dc,prior);
    if(body)DeleteObject(body);
    HFONT title=font(12);
    prior=title?SelectObject(dc,title):nullptr;
    label(L"VOID // REPLAY",single?16:8,single?33:25,color,DT_SINGLELINE|DT_VCENTER);
    if(prior)SelectObject(dc,prior);
    if(title)DeleteObject(title);
}
void hide_notice(){
    noticeUntil=0;
    if(!toast)return;
    KillTimer(toast,noticeTimer);
    ShowWindow(toast,SW_HIDE);
}
void maintain_notice(){
    if(!toast||!noticeUntil)return;
    // An old WM_TIMER can still be queued after the notice was replaced.
    if(GetTickCount64()>=noticeUntil||!IsWindowVisible(toast)){
        hide_notice();
        return;
    }
    // A fullscreen game or the overlay can re-enter the topmost band after
    // the notice appears. Raise it only while visible and actually covered.
    RECT bounds{};
    if(!GetWindowRect(toast,&bounds))return;
    auto other=GetWindow(toast,GW_HWNDPREV);
    for(int n=0;other&&n<128;++n,other=GetWindow(other,GW_HWNDPREV)){
        RECT rect{},common{};
        if(!IsWindowVisible(other)||IsIconic(other)||!GetWindowRect(other,&rect)||
           !IntersectRect(&common,&bounds,&rect))continue;
        SetWindowPos(toast,HWND_TOPMOST,0,0,0,0,
                     SWP_NOACTIVATE|SWP_NOOWNERZORDER|SWP_NOMOVE|SWP_NOSIZE);
        break;
    }
}
LRESULT CALLBACK proc(HWND w,UINT msg,WPARAM wp,LPARAM lp){
    if(w==host&&msg==taskbar&&taskbar&&ni.hWnd)Shell_NotifyIconW(NIM_ADD,&ni);
    if(msg==WM_TIMER){
        if(w==host && wp==2){
            if(!diagnostic)bind();
            if(wake_ui)wake_ui();
        }
        if(w==toast&&wp==noticeTimer)maintain_notice();
        return 0;
    }
    if(w==host&&!diagnostic&&msg==WM_HOTKEY&&wp>=keyBase&&wp<keyBase+keyCount){
        const int i=static_cast<int>(wp-keyBase);
        if(registered[i]&&enabled(i,target_active())&&actionCount<32)push(i);
        return 0;
    }
    if(w==host&&msg==WM_APP+11){push(wp==1?16:6);return 0;}
    if(w==host&&msg==WM_APP+10){
        if(lp==WM_LBUTTONUP)push(6);
        if(!diagnostic&&lp==WM_RBUTTONUP){
            HMENU menu=CreatePopupMenu();
            if(!menu)return 0;
            AppendMenuW(menu,MF_STRING,7,L"Открыть VOID//REPLAY");
            AppendMenuW(menu,MF_STRING,keyToggle+1,L"Оверлей");
            AppendMenuW(menu,MF_STRING,10,L"Перезапустить панель");
            AppendMenuW(menu,MF_SEPARATOR,0,nullptr);
            AppendMenuW(menu,MF_STRING,keyClip+1,L"Сохранить клип");
            AppendMenuW(menu,MF_STRING,keyRecord+1,state&2?L"Завершить запись":L"Начать запись");
            AppendMenuW(menu,MF_STRING,9,state&1?L"Выключить повтор":L"Включить повтор");
            AppendMenuW(menu,MF_SEPARATOR,0,nullptr);
            AppendMenuW(menu,MF_STRING,8,L"Выйти");
            POINT p{}; GetCursorPos(&p); SetForegroundWindow(w);
            int i=TrackPopupMenu(menu,TPM_RETURNCMD|TPM_RIGHTBUTTON,p.x,p.y,0,w,nullptr);
            PostMessageW(w,WM_NULL,0,0);
            DestroyMenu(menu);
            if(i)push(i-1);
        }
        return 0;
    }
    if(w==toast){
        if(msg==WM_NCHITTEST)return HTTRANSPARENT;
        if(msg==WM_MOUSEACTIVATE)return MA_NOACTIVATE;
        if(msg==WM_ERASEBKGND)return 1;
        if(msg==WM_PAINT){
            PAINTSTRUCT ps{};
            if(HDC dc=BeginPaint(w,&ps)){
                paint_notice(w,dc);
                EndPaint(w,&ps);
            }
            return 0;
        }
    }
    return DefWindowProcW(w,msg,wp,lp);
}

bool create_toast(){
    toast=CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_TOPMOST|WS_EX_NOACTIVATE|
         WS_EX_TRANSPARENT|WS_EX_LAYERED,className,L"VOID · Уведомление",WS_POPUP,
         0,0,1,1,nullptr,nullptr,GetModuleHandleW(nullptr),nullptr);
    if(!toast)return false;
    if(!SetLayeredWindowAttributes(toast,0,249,LWA_ALPHA)||
       !SetWindowDisplayAffinity(toast,WDA_EXCLUDEFROMCAPTURE)){
        DestroyWindow(std::exchange(toast,nullptr));
        return false;
    }
    return true;
}

HMONITOR active_monitor(){
    auto active=GetForegroundWindow();
    if(!active||active==host||active==toast)active=panel;
    return MonitorFromWindow(active,MONITOR_DEFAULTTONEAREST);
}
bool show_notice(const wchar_t* txt,HMONITOR monitor){
    if(!toast&&!create_toast())return false;
    if(!monitor&&selected)monitor=MonitorFromWindow(selected,MONITOR_DEFAULTTONULL);
    MONITORINFO m{sizeof(m)};
    if((!monitor||!GetMonitorInfoW(monitor,&m))&&!GetMonitorInfoW(active_monitor(),&m))
        return false;
    // Move the hidden 1px window first, so Windows supplies the destination
    // display's DPI even when the previous display had a different scale.
    if(MonitorFromWindow(toast,MONITOR_DEFAULTTONULL)!=
       MonitorFromRect(&m.rcMonitor,MONITOR_DEFAULTTONULL)){
        hide_notice();
        if(!SetWindowPos(toast,nullptr,m.rcWork.left,m.rcWork.top,1,1,
                         SWP_NOACTIVATE|SWP_NOZORDER))return false;
    }
    const UINT dpi=GetDpiForWindow(toast);
    auto scale=[dpi](int n){return MulDiv(n,dpi?dpi:96,96);};
    const int pad=scale(20);
    const int width=std::min<int>(scale(376),m.rcWork.right-m.rcWork.left-2*pad);
    const int height=scale(80);
    if(width<=scale(100)||height>m.rcWork.bottom-m.rcWork.top-pad)return false;
    wcsncpy_s(notice.data(),notice.size(),txt,_TRUNCATE);
    // SetWindowRgn assumes ownership only when it succeeds.
    auto region=CreateRoundRectRgn(0,0,width+1,height+1,scale(34),scale(34));
    if(!region||!SetWindowRgn(toast,region,FALSE)){
        if(region)DeleteObject(region);
        SetWindowRgn(toast,nullptr,FALSE);
    }
    noticeUntil=GetTickCount64()+noticeLifetime;
    if(!SetTimer(toast,noticeTimer,250,nullptr))return false;
    if(!SetWindowPos(toast,HWND_TOPMOST,m.rcWork.right-pad-width,m.rcWork.top+pad,
                     width,height,SWP_NOACTIVATE|SWP_NOOWNERZORDER|SWP_SHOWWINDOW))return false;
    return RedrawWindow(toast,nullptr,nullptr,RDW_INVALIDATE|RDW_UPDATENOW)
        && IsWindowVisible(toast) && GetForegroundWindow()!=toast;
}
}
extern "C" void vr_sources(void* ctx,Source item){
    if(!item||!ctx)return;
    List l{item,ctx};
    EnumWindows(add_window,(LPARAM)&l);
    EnumDisplayMonitors(nullptr,nullptr,add_monitor,(LPARAM)&l);
}
extern "C" int vr_desktop(uintptr_t hwnd,int test,void (*wake)()){
    if(host||!hwnd||GetWindowThreadProcessId((HWND)hwnd,nullptr)!=GetCurrentThreadId())return 0;
    panel=mainPanel=(HWND)hwnd;
    diagnostic=test!=0;
    wake_ui=wake;
    if(!diagnostic)SetWindowDisplayAffinity(panel,WDA_EXCLUDEFROMCAPTURE);
    if(!diagnostic)taskbar=RegisterWindowMessageW(L"TaskbarCreated");
    WNDCLASSW cls{};cls.hInstance=GetModuleHandleW(nullptr);cls.lpfnWndProc=proc;cls.lpszClassName=className;
    registeredClass=RegisterClassW(&cls);
    if(!registeredClass){
        WNDCLASSW current{};
        if(!GetClassInfoW(cls.hInstance,className,&current)||current.lpfnWndProc!=proc){
            vr_desktop_end();
            return 0;
        }
    }
    host=CreateWindowExW(WS_EX_TOOLWINDOW,cls.lpszClassName,diagnostic?L"VOID test":hostTitle,WS_POPUP,0,0,1,1,nullptr,nullptr,cls.hInstance,nullptr);
    if(!host||!SetTimer(host,2,100,nullptr)){
        vr_desktop_end();
        return 0;
    }
    if(diagnostic)return 1;
    ni.cbSize=sizeof(ni);ni.hWnd=host;ni.uID=1; ni.uFlags=NIF_ICON|NIF_TIP|NIF_MESSAGE; ni.uCallbackMessage=WM_APP+10;
    ni.hIcon=LoadIconW(nullptr,IDI_APPLICATION);
    wcscpy_s(ni.szTip,L"VOID//REPLAY");
    Shell_NotifyIconW(NIM_ADD,&ni);
    return 1;
}
extern "C" void vr_test_open(){
    if(diagnostic&&host)PostMessageW(host,WM_APP+10,1,WM_LBUTTONUP);
}
// A one-shot hint: long-running recording and replay sessions can still
// target a different monitor from the source now selected in settings.
extern "C" void vr_notice_target(uintptr_t target,int display){
    if(target){
        nextNoticeMonitor=display?reinterpret_cast<HMONITOR>(target):
            MonitorFromWindow(reinterpret_cast<HWND>(target),MONITOR_DEFAULTTONULL);
    }else if(panel&&IsWindowVisible(panel)&&!IsIconic(panel)){
        nextNoticeMonitor=MonitorFromWindow(panel,MONITOR_DEFAULTTONEAREST);
    }else{
        nextNoticeMonitor=active_monitor();
    }
}
extern "C" int vr_notice(const wchar_t* txt){
    const auto monitor=std::exchange(nextNoticeMonitor,nullptr);
    if(!host)return 0;
    if(!txt||!*txt){
        hide_notice();
        return !toast||!IsWindowVisible(toast);
    }
    if(show_notice(txt,monitor))return 1;
    hide_notice();
    return 0;
}
extern "C" int vr_test_notice(){
    if(!diagnostic||!host||(!toast&&!create_toast()))return -1;
    struct HideAfterTest { ~HideAfterTest(){hide_notice();} } cleanup;
    constexpr const wchar_t* samples[]={L"Сохраняю клип…",L"Клип сохранён · 30,0 с",
                                       L"Уведомления включены",L"Запись включена"};
    vr_notice_target(0,0);
    const auto expected=nextNoticeMonitor;
    if(!vr_notice(samples[0]))return -2;
    if(MonitorFromWindow(toast,MONITOR_DEFAULTTONULL)!=expected)return -9;
    GdiFlush();
    const auto before=GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS);
    for(int n=0;n<16;n++){
        if(!vr_notice(samples[n%4]))return -2;
        if(!IsWindowVisible(toast)||GetForegroundWindow()==toast)return -5;
        constexpr LONG_PTR style=WS_EX_TOPMOST|WS_EX_LAYERED|WS_EX_NOACTIVATE|
                                 WS_EX_TRANSPARENT|WS_EX_TOOLWINDOW;
        if((GetWindowLongPtrW(toast,GWL_EXSTYLE)&style)!=style)return -6;
        DWORD affinity=0;
        if(!GetWindowDisplayAffinity(toast,&affinity)||affinity!=WDA_EXCLUDEFROMCAPTURE)return -7;
        if(!vr_notice(n%2?nullptr:L"")||IsWindowVisible(toast)||noticeUntil)return -8;
    }
    GdiFlush();
    const auto after=GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS);
    if(!before||!after)return -3;
    // Account for small unrelated fluctuations from the UI on other threads.
    return after>before+2?-4:1;
}
extern "C" void vr_set_root(uintptr_t hwnd){
    auto next=reinterpret_cast<HWND>(hwnd);
    if(!host||!next||GetWindowThreadProcessId(next,nullptr)!=GetCurrentThreadId())return;
    if(next!=mainPanel){
        if(next!=panel&&!diagnostic){
            previous=GetForegroundWindow();
            if(previous==mainPanel||previous==host||previous==toast||!previous)
                previous=selected;
            previousPid=0;
            if(previous)GetWindowThreadProcessId(previous,&previousPid);
        }
        const auto ex=GetWindowLongPtrW(next,GWL_EXSTYLE);
        const auto overlay=(ex|WS_EX_TOOLWINDOW)&~static_cast<LONG_PTR>(WS_EX_APPWINDOW);
        if(ex!=overlay){
            SetWindowLongPtrW(next,GWL_EXSTYLE,overlay);
            SetWindowPos(next,nullptr,0,0,0,0,SWP_FRAMECHANGED|SWP_NOMOVE|SWP_NOSIZE|
                         SWP_NOZORDER|SWP_NOACTIVATE);
        }
    }else{
        previous=nullptr;
        previousPid=0;
    }
    auto capture=GetCapture();
    if(capture&&panel&&panel!=next&&(capture==panel||IsChild(panel,capture)))ReleaseCapture();
    panel=next;
    bind();
}
// Only change the top-level overlay. The main panel and native notices retain
// their permanent exclusion regardless of the user preference.
extern "C" DWORD vr_overlay_affinity(uintptr_t hwnd, int share){
    const auto window=reinterpret_cast<HWND>(hwnd);
    if(!host || !window || window==host || window==mainPanel || window==toast ||
       GetWindowThreadProcessId(window,nullptr)!=GetCurrentThreadId() ||
       GetAncestor(window,GA_ROOT)!=window) return ERROR_INVALID_WINDOW_HANDLE;
    const DWORD desired=share?WDA_NONE:WDA_EXCLUDEFROMCAPTURE;
    if(share && IsWindowVisible(window) && FAILED(DwmFlush())) return ERROR_GEN_FAILURE;
    if(!SetWindowDisplayAffinity(window,desired)){
        const DWORD error=GetLastError();
        return error?error:ERROR_GEN_FAILURE;
    }
    // Some compositors cannot report affinity for non-layered windows.
    DWORD applied=0;
    if(GetWindowDisplayAffinity(window,&applied) && applied!=desired) return ERROR_INVALID_DATA;
    if(!share && IsWindowVisible(window) && FAILED(DwmFlush())) return ERROR_GEN_FAILURE;
    return ERROR_SUCCESS;
}
extern "C" void vr_restore_focus(){
    const auto target=std::exchange(previous,nullptr);
    const auto id=std::exchange(previousPid,0);
    // Never steal focus after the user has switched to another application.
    if(diagnostic||!target||!id||id==GetCurrentProcessId()||!panel||
       panel==mainPanel||GetForegroundWindow()!=panel)return;
    DWORD pid=0;
    if(GetWindowThreadProcessId(target,&pid)&&pid==id&&IsWindowVisible(target)&&
       !IsIconic(target)&&IsWindowEnabled(target))SetForegroundWindow(target);
}
extern "C" void vr_activate(){
    if(!panel||!host)return;
    auto capture=GetCapture();
    if(capture&&(capture==host||capture==panel||IsChild(panel,capture)))ReleaseCapture();
    if(!diagnostic&&GetForegroundWindow()!=panel)SetForegroundWindow(panel);
    maintain_notice();
    bind();
}
extern "C" intptr_t vr_monitor(uintptr_t target,int display){
    if(target&&display)return static_cast<intptr_t>(target);
    auto active=target?(HWND)target:GetForegroundWindow();
    return (intptr_t)MonitorFromWindow(active?active:panel,MONITOR_DEFAULTTONEAREST);
}
extern "C" void vr_tray(int mode){
    if(diagnostic||!host||!ni.hWnd)return;
    if(state==mode)return;
    state=mode;
    bind();
    DWORD px[32*32]{};
    BYTE mask[128]{};
    for(int y=0;y<32;y++)for(int x=0;x<32;x++){
        int dx=x-16,dy=y-16;
        if(dx*dx+dy*dy<225)px[y*32+x]=mode&2?0xffef4366u:(mode&1?0xff10a88au:0xff7857deu);
        if(y>=9&&y<24&&abs(abs(dx)-(24-y)/2)<=2)px[y*32+x]=0xffffffffu;
    }
    auto fresh=CreateIcon(GetModuleHandleW(nullptr),32,32,1,32,mask,(BYTE*)px);
    if(fresh){
        ni.hIcon=fresh;
        auto old=std::exchange(trayIcon,fresh);
        if(old)DestroyIcon(old);
    }
    wcscpy_s(ni.szTip,mode&4?L"VOID · Пауза записи":mode==3?L"VOID · Повтор и запись":mode&2?L"VOID · Запись":mode==1?L"VOID · Мгновенный повтор":L"VOID · Захват выключен");
    if(!Shell_NotifyIconW(NIM_MODIFY,&ni))Shell_NotifyIconW(NIM_ADD,&ni);
}
extern "C" uint32_t vr_bind(const uint32_t* keys,uintptr_t game,int global,int edit,int test){
    if(diagnostic||!host||!keys)return 0;
    unregister_keys();
    if(test){
        // A settings validation must not commit keys before the settings save.
        uint32_t fail=0;
        for(int i=0;i<keyCount;i++){
            if(!register_key(i,keys[i]))fail|=1u<<i;
            else registered[i]=keys[i];
        }
        unregister_keys();
        bind();
        return fail;
    }
    std::copy_n(keys,keyCount,wanted.begin());
    blocked=0;selected=(HWND)game;activeGlobal=global!=0;editing=edit!=0;bind();
    return blocked;
}
extern "C" int vr_poll(int64_t* t){
    if(!actionCount||!t)return -1;
    auto [i,ts]=actions[firstAction];
    firstAction=(firstAction+1)%actions.size();
    --actionCount;
    *t=ts;return i;
}
extern "C" void vr_desktop_end(){
    wake_ui=nullptr;
    taskbar=0;
    if(host){
        KillTimer(host,2);
        unregister_keys();
    }
    if(ni.hWnd)Shell_NotifyIconW(NIM_DELETE,&ni);
    ni={};
    // LoadIconW(nullptr,IDI_APPLICATION) is a borrowed system icon.
    if(trayIcon)DestroyIcon(std::exchange(trayIcon,nullptr));
    if(toast){
        hide_notice();
        DestroyWindow(std::exchange(toast,nullptr));
    }
    if(host)DestroyWindow(std::exchange(host,nullptr));
    if(registeredClass){
        UnregisterClassW(className,GetModuleHandleW(nullptr));
        registeredClass=0;
    }
    panel=mainPanel=selected=previous=nullptr;
    previousPid=blocked=0;
    wanted.fill(0);
    registered.fill(0);
    state=-1;
    firstAction=actionCount=0;
    notice.fill(0);
    nextNoticeMonitor=nullptr;
    noticeUntil=0;
    activeGlobal=editing=diagnostic=false;
    if(instance)CloseHandle(std::exchange(instance,nullptr));
}
extern "C" int vr_single(int showOverlay){
    if(instance)return 1;
    HANDLE h=CreateMutexW(nullptr,FALSE,L"Local\\VoidReplay.Single.0.1");
    if(!h){
        MessageBoxW(nullptr,L"Не удалось проверить запуск другого экземпляра VOID.",L"VOID//REPLAY",MB_OK|MB_ICONERROR);
        return 0;
    }
    if(GetLastError()==ERROR_ALREADY_EXISTS){
        HWND x=FindWindowW(L"VoidReplayHostV1",hostTitle);
        if(x){
            DWORD pid=0;GetWindowThreadProcessId(x,&pid);
            if(pid)AllowSetForegroundWindow(pid);
            PostMessageW(x,WM_APP+11,showOverlay?1:0,0);
        }else MessageBoxW(nullptr,L"VOID уже запущен. Для обновления сохраните нужные моменты, выберите «Выйти» в трее и снова запустите VOID.",L"VOID//REPLAY",MB_OK|MB_ICONINFORMATION);
        CloseHandle(h);return 0;
    }
    instance=h;
    return 1;
}
extern "C" int vr_front(){return panel&&GetForegroundWindow()==panel;}
extern "C" int vr_alive(DWORD pid){
    HANDLE p=OpenProcess(SYNCHRONIZE,FALSE,pid);
    if(!p)return GetLastError()==ERROR_ACCESS_DENIED;
    const bool live=WaitForSingleObject(p,0)==WAIT_TIMEOUT;
    CloseHandle(p);return live;
}
extern "C" uint64_t vr_free(const wchar_t* path) {
    ULARGE_INTEGER bytes{};
    return GetDiskFreeSpaceExW(path,&bytes,nullptr,nullptr)?bytes.QuadPart:UINT64_MAX;
}
