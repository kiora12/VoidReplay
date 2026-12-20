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
std::array<std::pair<int,int64_t>,64> actions{};
size_t firstAction{}, actionCount{};
std::array<uint32_t,6> wanted{},registered{};
uint32_t blocked{};
HWND selected{};
bool activeGlobal{},editing{};
NOTIFYICONDATAW ni{};
int state=-1;
UINT taskbar=0;
bool diagnostic=false;
void (*wake_ui)() = nullptr;
constexpr auto hostTitle=L"VoidReplay.Instance.0.1.6";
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
void bind(){
    if(!host||diagnostic)return;
    const bool game=target_active();
    for(int i=0;i<6;i++){
        const bool enabled = i == 2 || (i<2 && state>0 && (state&1)) || (i>=3 && state>0 && (state&2));
        auto v=!editing&&(i==5||(game&&enabled))?wanted[i]:0;
        if(registered[i]==v)continue;
        if(registered[i])UnregisterHotKey(host,20+i);
        registered[i]=0;
        if(v && !RegisterHotKey(host,20+i,(v>>16)|MOD_NOREPEAT,v&65535)){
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
    brush(RGB(102,94,136));
    FillRect(dc,&bounds,(HBRUSH)GetStockObject(DC_BRUSH));
    const int side=scale(1);
    brush(RGB(24,23,34));
    RoundRect(dc,side,side,bounds.right-side,bounds.bottom-side,scale(28),scale(28));

    // The badge identifies the event even when a long title is truncated.
    const auto starts=[](const wchar_t* str){return wcsncmp(notice.data(),str,wcslen(str))==0;};
    const bool saved=starts(L"Клип сохранён")||starts(L"Запись сохранена")||starts(L"Видео сохранено");
    const bool record=starts(L"Запись включена");
    const bool stopped=starts(L"Запись выключена");
    const COLORREF color=saved?RGB(104,235,190):record?RGB(255,111,135):RGB(187,167,255);
    brush(saved?RGB(31,60,55):record?RGB(66,36,51):RGB(49,43,76));
    RoundRect(dc,scale(14),scale(16),scale(56),scale(58),scale(26),scale(26));
    brush(color);
    if(record)Ellipse(dc,scale(26),scale(28),scale(44),scale(46));
    else if(stopped)RoundRect(dc,scale(27),scale(29),scale(43),scale(45),scale(7),scale(7));
    else {
        POINT tick[]={{24,37},{27,34},{33,40},{43,29},{46,32},{33,46}};
        POINT logo[]={{23,28},{29,28},{35,40},{41,28},{47,28},{37,47},{33,47}};
        auto glyph=[&](auto& points){
            for(auto& p:points){p.x=scale(p.x);p.y=scale(p.y);}
            Polygon(dc,points,static_cast<int>(sizeof(points)/sizeof(POINT)));
        };
        if(saved)glyph(tick);
        else glyph(logo);
    }
    SelectObject(dc,oldPen);
    SelectObject(dc,oldBrush);
    SetBkMode(dc,TRANSPARENT);
    auto label=[&](const wchar_t* text,int size,int top,int bottom,COLORREF tint,UINT flags){
        HFONT font=CreateFontW(-scale(size),0,0,0,FW_SEMIBOLD,FALSE,FALSE,0,DEFAULT_CHARSET,
                              0,0,CLEARTYPE_QUALITY,0,L"Segoe UI");
        auto prior=font?SelectObject(dc,font):nullptr;
        RECT area{scale(70),scale(top),bounds.right-scale(14),scale(bottom)};
        SetTextColor(dc,tint);
        DrawTextW(dc,text,-1,&area,flags|DT_NOPREFIX|DT_END_ELLIPSIS);
        if(prior)SelectObject(dc,prior);
        if(font)DeleteObject(font);
    };
    label(L"VOID // REPLAY",12,10,28,color,DT_SINGLELINE|DT_VCENTER);
    label(notice.data(),17,29,71,RGB(246,245,255),DT_WORDBREAK);
}
LRESULT CALLBACK proc(HWND w,UINT msg,WPARAM wp,LPARAM lp){
    if(w==host&&msg==taskbar&&taskbar&&ni.hWnd)Shell_NotifyIconW(NIM_ADD,&ni);
    if(msg==WM_TIMER){
        if(w==host && wp==2){
            if(!diagnostic)bind();
            if(wake_ui)wake_ui();
        }
        if(w==toast&&wp==1){KillTimer(w,1);ShowWindow(w,SW_HIDE);}
        return 0;
    }
    if(w==host&&!diagnostic&&msg==WM_HOTKEY&&wp>=20&&wp<26){
        if(!editing&&(wp==25||target_active())&&actionCount<32)
            push(int(wp-20));
        return 0;
    }
    if(w==host&&msg==WM_APP+11){push(wp==1?16:6);return 0;}
    if(w==host&&msg==WM_APP+10){
        if(lp==WM_LBUTTONUP)push(6);
        if(!diagnostic&&lp==WM_RBUTTONUP){
            HMENU menu=CreatePopupMenu();
            if(!menu)return 0;
            AppendMenuW(menu,MF_STRING,7,L"Открыть VOID//REPLAY");
            AppendMenuW(menu,MF_STRING,6,L"Оверлей");
            AppendMenuW(menu,MF_STRING,10,L"Перезапустить панель");
            AppendMenuW(menu,MF_SEPARATOR,0,nullptr);
            AppendMenuW(menu,MF_STRING,1,L"Сохранить клип");
            AppendMenuW(menu,MF_STRING,3,state&2?L"Завершить запись":L"Начать запись");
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
    if(!SetLayeredWindowAttributes(toast,0,249,LWA_ALPHA)){
        DestroyWindow(toast);
        toast=nullptr;
        return false;
    }
    if(!diagnostic)SetWindowDisplayAffinity(toast,WDA_EXCLUDEFROMCAPTURE);
    return true;
}

bool show_notice(const wchar_t* txt){
    if(!toast||!txt||!*txt)return false;
    wcsncpy_s(notice.data(),notice.size(),txt,_TRUNCATE);
    const auto active=GetForegroundWindow();
    const auto target=selected&&IsWindow(selected)?selected:(active?active:panel);
    const auto monitor=MonitorFromWindow(target,MONITOR_DEFAULTTONEAREST);
    MONITORINFO m{sizeof(m)};
    if(!GetMonitorInfoW(monitor,&m))return false;
    if(MonitorFromWindow(toast,MONITOR_DEFAULTTONULL)!=monitor){
        ShowWindow(toast,SW_HIDE);
        SetWindowPos(toast,nullptr,m.rcWork.left,m.rcWork.top,0,0,
                     SWP_NOACTIVATE|SWP_NOZORDER|SWP_NOSIZE);
    }
    const UINT dpi=GetDpiForWindow(toast);
    auto scale=[dpi](int n){return MulDiv(n,dpi?dpi:96,96);};
    const int pad=scale(20);
    const int width=std::min<int>(scale(372),m.rcWork.right-m.rcWork.left-2*pad);
    const int height=scale(74);
    if(width<=0)return false;
    // SetWindowRgn assumes ownership only when it succeeds.
    auto region=CreateRoundRectRgn(0,0,width+1,height+1,scale(30),scale(30));
    const bool rounded=region && SetWindowRgn(toast,region,FALSE);
    if(!rounded){
        if(region)DeleteObject(region);
        SetWindowRgn(toast,nullptr,FALSE);
    }
    if(!SetTimer(toast,1,3000,nullptr)){
        ShowWindow(toast,SW_HIDE);
        return false;
    }
    if(!SetWindowPos(toast,HWND_TOPMOST,m.rcWork.right-pad-width,m.rcWork.top+pad,
                     width,height,SWP_NOACTIVATE|SWP_SHOWWINDOW)){
        KillTimer(toast,1);
        ShowWindow(toast,SW_HIDE);
        return false;
    }
    RedrawWindow(toast,nullptr,nullptr,RDW_INVALIDATE|RDW_UPDATENOW);
    return rounded;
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
    if(!host||!SetTimer(host,2,100,nullptr)||(!diagnostic&&!create_toast())){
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
extern "C" int vr_test_notice(){
    if(!diagnostic||!host||(!toast&&!create_toast()))return -1;
    constexpr auto text=L"Клип сохранён · 30,0 с";
    if(!show_notice(text))return -2;
    GdiFlush();
    const auto before=GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS);
    for(int n=0;n<16;n++){
        if(!show_notice(text))return -2;
        if(!IsWindowVisible(toast)||GetForegroundWindow()==toast)return -5;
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
    bind();
}
extern "C" intptr_t vr_monitor(uintptr_t target,int display){
    if(target&&display)return static_cast<intptr_t>(target);
    auto active=target?(HWND)target:GetForegroundWindow();
    return (intptr_t)MonitorFromWindow(active?active:panel,MONITOR_DEFAULTTONEAREST);
}
extern "C" void vr_tray(int mode){
    if(diagnostic||!host||!ni.hWnd)return;
    if(state==mode)return;state=mode;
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
extern "C" void vr_notice(const wchar_t* txt){
    if(!diagnostic)show_notice(txt);
}
extern "C" uint32_t vr_bind(const uint32_t* keys,uintptr_t game,int global,int edit,int test){
    if(diagnostic||!host||!keys)return 0;
    for(int i=0;i<6;i++)if(registered[i]){UnregisterHotKey(host,20+i);registered[i]=0;}
    uint32_t fail=0;
    if(test)for(int i=0;i<6;i++) {
        if(!RegisterHotKey(host,20+i,(keys[i]>>16)|MOD_NOREPEAT,keys[i]&65535))fail|=1u<<i;
        else UnregisterHotKey(host,20+i);
    }
    if(!fail)std::copy(keys,keys+6,wanted.begin());
    blocked=0;selected=(HWND)game;activeGlobal=global!=0;editing=edit!=0;bind();
    return fail|blocked;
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
        for(int i=0;i<6;i++)if(registered[i])UnregisterHotKey(host,20+i);
    }
    if(ni.hWnd)Shell_NotifyIconW(NIM_DELETE,&ni);
    ni={};
    // LoadIconW(nullptr,IDI_APPLICATION) is a borrowed system icon.
    if(trayIcon)DestroyIcon(std::exchange(trayIcon,nullptr));
    if(toast){
        KillTimer(toast,1);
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
