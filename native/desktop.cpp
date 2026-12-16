#include <windows.h>
#include <shellapi.h>
#include <dwmapi.h>
#include <string>
#include <array>
#include <deque>
#include <algorithm>
#include <cstdint>
#include <cwchar>
#include <utility>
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
        auto name=std::wstring(L"Монитор ")+info.szDevice+L" · "+std::to_wstring(r.right-r.left)+L"×"+std::to_wstring(r.bottom-r.top);
        List& l=*reinterpret_cast<List*>(data);
        l.item(l.ctx,(uintptr_t)m,0,1,name.c_str(),L"");
    }
    return TRUE;
}
HWND host{},panel{},toast{};
std::wstring notice;
std::deque<std::pair<int,int64_t>> actions;
std::array<uint32_t,6> wanted{},registered{};
uint32_t blocked{};
HWND selected{};
bool activeGlobal{},editing{};
NOTIFYICONDATAW ni{};
int state=-1;
UINT taskbar=0;
bool diagnostic=false;
void (*wake_ui)() = nullptr;
constexpr auto hostTitle=L"VoidReplay.Instance.0.1.1";
void push(int index) {
    if(index==6 && !actions.empty() && actions.back().first==6)return;
    if(actions.size()<64)actions.emplace_back(index,vr_now());
    if(wake_ui)wake_ui();
}

void bind(){
    const HWND fg=GetForegroundWindow();
    const bool game=fg!=nullptr && (selected==fg||activeGlobal);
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
LRESULT CALLBACK proc(HWND w,UINT msg,WPARAM wp,LPARAM lp){
    if(w==host&&msg==taskbar&&taskbar)Shell_NotifyIconW(NIM_ADD,&ni);
    if(msg==WM_TIMER){
        if(w==host){
            if(!diagnostic)bind();
            if(wake_ui)wake_ui();
        }
        if(w==toast){ShowWindow(w,SW_HIDE);KillTimer(w,1);}
        return 0;
    }
    if(w==host&&!diagnostic&&msg==WM_HOTKEY&&wp>=20&&wp<26){
        if(!editing&&(wp==25||activeGlobal||GetForegroundWindow()==selected)&&actions.size()<32)
            push(int(wp-20));
        return 0;
    }
    if(w==host&&msg==WM_APP+11){push(6);return 0;}
    if(w==host&&msg==WM_APP+10){
        if(lp==WM_LBUTTONUP)push(6);
        if(!diagnostic&&lp==WM_RBUTTONUP){
            HMENU menu=CreatePopupMenu();
            AppendMenuW(menu,MF_STRING,7,L"Открыть VOID//REPLAY");
            AppendMenuW(menu,MF_STRING,6,L"Оверлей");
            AppendMenuW(menu,MF_STRING,10,L"Перезапустить панель");
            AppendMenuW(menu,MF_SEPARATOR,0,nullptr);
            AppendMenuW(menu,MF_STRING,1,L"Сохранить момент");
            AppendMenuW(menu,MF_STRING,3,state&2?L"Завершить запись":L"Начать запись");
            AppendMenuW(menu,MF_STRING,9,state&1?L"Выключить повтор":L"Включить повтор");
            AppendMenuW(menu,MF_SEPARATOR,0,nullptr);
            AppendMenuW(menu,MF_STRING,8,L"Выйти");
            POINT p; GetCursorPos(&p); SetForegroundWindow(w);
            int i=TrackPopupMenu(menu,TPM_RETURNCMD|TPM_RIGHTBUTTON,p.x,p.y,0,w,nullptr);
            PostMessageW(w,WM_NULL,0,0);
            DestroyMenu(menu);
            if(i)push(i-1);
        }
        return 0;
    }
    if(w==toast&&msg==WM_PAINT){
        PAINTSTRUCT ps;HDC dc=BeginPaint(w,&ps);
        RECT r;GetClientRect(w,&r);
        SetDCBrushColor(dc,RGB(28,26,41));FillRect(dc,&r,(HBRUSH)GetStockObject(DC_BRUSH));
        RECT accent{0,0,5,r.bottom};
        SetDCBrushColor(dc,RGB(160,131,255));FillRect(dc,&accent,(HBRUSH)GetStockObject(DC_BRUSH));
        HFONT f=CreateFontW(-17,0,0,0,FW_SEMIBOLD,FALSE,FALSE,0,DEFAULT_CHARSET,0,0,CLEARTYPE_QUALITY,0,L"Segoe UI");
        auto old=SelectObject(dc,f); SetTextColor(dc,RGB(242,240,255));SetBkMode(dc,TRANSPARENT);
        r.left+=18; r.right-=12;
        DrawTextW(dc,notice.c_str(),-1,&r,DT_SINGLELINE|DT_END_ELLIPSIS|DT_NOPREFIX|DT_VCENTER);
        SelectObject(dc,old);DeleteObject(f);EndPaint(w,&ps);return 0;
    }
    return DefWindowProcW(w,msg,wp,lp);
}
}
extern "C" void vr_sources(void* ctx,Source item){
    List l{item,ctx};
    EnumWindows(add_window,(LPARAM)&l);
    EnumDisplayMonitors(nullptr,nullptr,add_monitor,(LPARAM)&l);
}
extern "C" int vr_desktop(uintptr_t hwnd,int test,void (*wake)()){
    panel=(HWND)hwnd;
    diagnostic=test!=0;
    wake_ui=wake;
    SetWindowDisplayAffinity(panel,WDA_EXCLUDEFROMCAPTURE);
    if(!diagnostic)taskbar=RegisterWindowMessageW(L"TaskbarCreated");
    WNDCLASSW cls{};cls.hInstance=GetModuleHandleW(nullptr);cls.lpfnWndProc=proc;cls.lpszClassName=L"VoidReplayHostV1";
    RegisterClassW(&cls);
    host=CreateWindowExW(WS_EX_TOOLWINDOW,cls.lpszClassName,diagnostic?L"VOID test":hostTitle,WS_POPUP,0,0,1,1,nullptr,nullptr,cls.hInstance,nullptr);
    if(!host||!SetTimer(host,2,100,nullptr))return 0;
    if(diagnostic)return 1;
    toast=CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_TOPMOST|WS_EX_NOACTIVATE|WS_EX_TRANSPARENT|WS_EX_LAYERED,cls.lpszClassName,L"",WS_POPUP,0,0,1,1,nullptr,nullptr,cls.hInstance,nullptr);
    SetLayeredWindowAttributes(toast,0,248,LWA_ALPHA);
    SetWindowDisplayAffinity(toast,WDA_EXCLUDEFROMCAPTURE);
    ni.cbSize=sizeof(ni);ni.hWnd=host;ni.uID=1; ni.uFlags=NIF_ICON|NIF_TIP|NIF_MESSAGE; ni.uCallbackMessage=WM_APP+10;
    ni.hIcon=LoadIconW(nullptr,IDI_APPLICATION);
    wcscpy_s(ni.szTip,L"VOID//REPLAY");
    Shell_NotifyIconW(NIM_ADD,&ni);
    return 1;
}
extern "C" void vr_test_open(){
    if(diagnostic)PostMessageW(host,WM_APP+10,1,WM_LBUTTONUP);
}
extern "C" void vr_activate(){
    auto capture=GetCapture();
    if(capture&&(capture==host||capture==panel||IsChild(panel,capture)))ReleaseCapture();
    if(!diagnostic&&GetForegroundWindow()!=panel)SetForegroundWindow(panel);
}
extern "C" intptr_t vr_monitor(uintptr_t target,int display){
    if(target&&display)return static_cast<intptr_t>(target);
    auto active=target?(HWND)target:GetForegroundWindow();
    return (intptr_t)MonitorFromWindow(active?active:panel,MONITOR_DEFAULTTONEAREST);
}
extern "C" void vr_tray(int mode){
    if(diagnostic)return;
    if(state==mode)return;state=mode;
    auto old=ni.hIcon;
    DWORD px[32*32]{};
    BYTE mask[128]{};
    for(int y=0;y<32;y++)for(int x=0;x<32;x++){
        int dx=x-16,dy=y-16;
        if(dx*dx+dy*dy<225)px[y*32+x]=mode&2?0xffef4366u:(mode&1?0xff10a88au:0xff7857deu);
        if(y>=9&&y<24&&abs(abs(dx)-(24-y)/2)<=2)px[y*32+x]=0xffffffffu;
    }
    ni.hIcon=CreateIcon(GetModuleHandleW(nullptr),32,32,1,32,mask,(BYTE*)px);
    wcscpy_s(ni.szTip,mode&4?L"VOID · Пауза записи":mode==3?L"VOID · Повтор и запись":mode&2?L"VOID · Запись":mode==1?L"VOID · Мгновенный повтор":L"VOID · Захват выключен");
    Shell_NotifyIconW(NIM_MODIFY,&ni);
    if(old&&old!=LoadIconW(nullptr,IDI_APPLICATION))DestroyIcon(old);
}
extern "C" void vr_notice(const wchar_t* txt){
    if(diagnostic)return;
    notice=txt;
    MONITORINFO m{sizeof(m)};
    GetMonitorInfoW(MonitorFromWindow(selected?selected:panel,MONITOR_DEFAULTTOPRIMARY),&m);
    SetWindowPos(toast,HWND_TOPMOST,m.rcWork.right-438,m.rcWork.top+22,416,58,SWP_NOACTIVATE|SWP_SHOWWINDOW);
    SetWindowRgn(toast,CreateRoundRectRgn(0,0,417,59,18,18),TRUE);
    InvalidateRect(toast,nullptr,TRUE); SetTimer(toast,1,2700,nullptr);
}
extern "C" uint32_t vr_bind(const uint32_t* keys,uintptr_t game,int global,int edit,int test){
    if(diagnostic)return 0;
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
    if(actions.empty())return -1;
    auto [i,ts]=actions.front();actions.pop_front(); *t=ts;return i;
}
extern "C" void vr_desktop_end(){
    wake_ui=nullptr;
    KillTimer(host,2);
    if(diagnostic){DestroyWindow(host);return;}
    for(int i=0;i<6;i++)UnregisterHotKey(host,20+i);
    Shell_NotifyIconW(NIM_DELETE,&ni);
    DestroyIcon(ni.hIcon);DestroyWindow(host);DestroyWindow(toast);
}
extern "C" int vr_single(){
    HANDLE h=CreateMutexW(nullptr,FALSE,L"Local\\VoidReplay.Single.0.1");
    if(h&&GetLastError()==ERROR_ALREADY_EXISTS){
        HWND x=FindWindowW(L"VoidReplayHostV1",hostTitle);
        if(x){
            DWORD pid=0;GetWindowThreadProcessId(x,&pid);
            if(pid)AllowSetForegroundWindow(pid);
            PostMessageW(x,WM_APP+11,0,0);
        }else MessageBoxW(nullptr,L"VOID уже запущен. Для обновления сохраните нужные моменты, выберите «Выйти» в трее и снова запустите VOID.",L"VOID//REPLAY",MB_OK|MB_ICONINFORMATION);
        CloseHandle(h);return 0;
    }
    return 1;
}
extern "C" int vr_front(){return GetForegroundWindow()==panel;}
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
