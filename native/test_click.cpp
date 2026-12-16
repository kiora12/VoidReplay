// Test-only, on the owning UI thread. JS reports getBoundingClientRect()
// coordinates in CSS pixels at 100% WebView zoom. Pass BrowserProcessId
// from this WebView2 instance. Queueing a message is not a test result:
// require a corresponding DOM action and an IPC reply with a fresh nonce.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <cstdint>
#include <cwchar>

namespace {
bool named(HWND h, const wchar_t* expected) {
    wchar_t cls[96]{};
    return GetClassNameW(h, cls, 96) && std::wcscmp(cls, expected) == 0;
}
bool ownChild(HWND root, HWND child, DWORD process) {
    DWORD pid = 0;
    return child && GetWindowThreadProcessId(child, &pid) && pid == process &&
        IsChild(root, child) && GetAncestor(child, GA_ROOT) == root &&
        IsWindowVisible(child) && IsWindowEnabled(child);
}
bool inside(HWND h, POINT pt) {
    RECT r{};
    return GetClientRect(h, &r) && PtInRect(&r, pt);
}
} // namespace

extern "C" int vr_test_click(uintptr_t root, int css_x, int css_y, uint32_t browser_pid) {
    HWND parent = reinterpret_cast<HWND>(root);
    DWORD owner = 0;
    if (!parent || !browser_pid || css_x < 0 || css_y < 0 ||
        GetWindowThreadProcessId(parent, &owner) != GetCurrentThreadId() ||
        owner != GetCurrentProcessId() || GetAncestor(parent, GA_ROOT) != parent ||
        !IsWindowVisible(parent) || !IsWindowEnabled(parent) || IsIconic(parent)) return -1;

    // Wry 0.57.1 uses this exact direct-child class. Never search the desktop.
    HWND web = FindWindowExW(parent, nullptr, L"WRY_WEBVIEW", nullptr);
    if (!ownChild(parent, web, owner) ||
        FindWindowExW(parent, web, L"WRY_WEBVIEW", nullptr)) return -2;
    const UINT dpi = GetDpiForWindow(web);
    if (!dpi) return -3;
    POINT pt{MulDiv(css_x, dpi, 96), MulDiv(css_y, dpi, 96)};
    if (!inside(web, pt)) return -3;

    HWND target = web;
    for (int level = 0; level < 6; ++level) {
        HWND child = ChildWindowFromPointEx(target, pt, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED);
        if (!child || child == target || GetAncestor(child, GA_PARENT) != target) return -4;
        if (!ownChild(parent, child, browser_pid) && !ownChild(parent, child, owner)) return -5;
        SetLastError(ERROR_SUCCESS);
        if (!MapWindowPoints(target, child, &pt, 1) && GetLastError()) return -6;
        if (!inside(child, pt)) return -6;
        target = child;
        if (level && named(target, L"Chrome_RenderWidgetHostHWND")) break;
        if (!named(target, L"Chrome_WidgetWin_0") && !named(target, L"Chrome_WidgetWin_1")) return -7;
    }

    // Chromium class names are internal. Fail closed if its hierarchy changed.
    if (!named(target, L"Chrome_RenderWidgetHostHWND") || !ownChild(parent, target, browser_pid) ||
        !IsChild(web, target) || pt.x > 32767 || pt.y > 32767) return -8;
    const LPARAM pos = MAKELPARAM(pt.x, pt.y);
    if (!PostMessageW(target, WM_MOUSEMOVE, 0, pos) ||
        !PostMessageW(target, WM_LBUTTONDOWN, MK_LBUTTON, pos) ||
        !PostMessageW(target, WM_LBUTTONUP, 0, pos)) return -9;
    return 1;
}
