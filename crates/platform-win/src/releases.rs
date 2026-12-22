//! Synchronous HTTPS transport used only by the opt-in update worker.
//! No Git credentials, browser cookies, automatic credentials or custom TLS policy.
use std::io;

#[cfg(any(windows, test))]
fn target(url: &str, follow: bool) -> io::Result<(&str, &str)> {
    let invalid = || io::Error::other("Недопустимое перенаправление обновления VOID");
    let address = url.strip_prefix("https://").ok_or_else(invalid)?;
    let split = address.find('/').ok_or_else(invalid)?;
    let (host, path) = address.split_at(split);
    let allowed = match host {
        "github.com" => path.starts_with("/kiora12/VoidReplay/releases/"),
        "release-assets.githubusercontent.com" | "objects.githubusercontent.com" => follow,
        _ => false,
    };
    if !allowed
        || url.len() > 8192
        || !url.bytes().all(|b| b.is_ascii_graphic())
        || path.contains(['\\', '#'])
        || path.split('/').any(|s| matches!(s, "." | ".."))
    {
        return Err(invalid());
    }
    Ok((host, path))
}

#[cfg(windows)]
pub use imp::open;
#[cfg(not(windows))]
pub fn open(_: &str) -> io::Result<io::Empty> {
    Err(io::Error::other("Обновления доступны в Windows"))
}

#[cfg(windows)]
mod imp {
    use super::{io, target};
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_AUTHENTICATION,
        WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_ESCAPE_DISABLE,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: Each handle owns exactly one successful synchronous WinHTTP open.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
    fn handle(p: *mut c_void) -> io::Result<Handle> {
        if p.is_null() { Err(io::Error::last_os_error()) } else { Ok(Handle(p)) }
    }
    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    // Fields drop in this order, from request to parent session.
    struct Body {
        request: Handle,
        _connection: Handle,
        _session: Handle,
    }

    impl io::Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let capacity = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            let mut n = 0;
            // SAFETY: capacity never exceeds the live buffer. The call is synchronous
            // and the mutable count and buffer do not alias the request.
            check(unsafe {
                WinHttpReadData(self.request.0, buf.as_mut_ptr().cast(), capacity, &raw mut n)
            })?;
            usize::try_from(n).map_err(io::Error::other)
        }
    }

    fn status(request: &Handle) -> io::Result<u32> {
        let mut code = 0_u32;
        let mut len = 4;
        // SAFETY: FLAG_NUMBER requests a DWORD in a correctly aligned four-byte buffer.
        check(unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&raw mut code).cast(),
                &raw mut len,
                null_mut(),
            )
        })?;
        Ok(code)
    }

    fn redirect(request: &Handle) -> io::Result<String> {
        let mut buf = vec![0_u16; 8193];
        let mut len = u32::try_from(buf.len() * 2).map_err(io::Error::other)?;
        // SAFETY: len is the capacity in bytes of this initialized UTF-16 buffer.
        // On success WinHTTP returns the number of bytes excluding the terminator.
        check(unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                null(),
                buf.as_mut_ptr().cast(),
                &raw mut len,
                null_mut(),
            )
        })?;
        let end = usize::try_from(len / 2).map_err(io::Error::other)?;
        let s = buf.get(..end).ok_or_else(|| io::Error::other("Слишком длинная ссылка"))?;
        String::from_utf16(s).map_err(io::Error::other)
    }

    fn get(session: &Handle, host: &str, path: &str) -> io::Result<(Handle, Handle)> {
        let name = wide(host);
        let object = wide(path);
        // SAFETY: session is live and name is a checked, NUL-terminated DNS name.
        let conn = handle(unsafe { WinHttpConnect(session.0, name.as_ptr(), 443, 0) })?;
        // SAFETY: validated ASCII target lives through this synchronous GET.
        // Preserve percent-escaped queries in the short-lived release CDN redirect.
        let req = handle(unsafe {
            WinHttpOpenRequest(
                conn.0,
                null(),
                object.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE,
            )
        })?;
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        // SAFETY: this option reads a DWORD only during the call.
        check(unsafe {
            WinHttpSetOption(req.0, WINHTTP_OPTION_DISABLE_FEATURE, (&raw const disabled).cast(), 4)
        })?;
        // SAFETY: valid GET with no body, extra headers, or asynchronous context.
        check(unsafe { WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) })?;
        // SAFETY: send completed successfully and the reserved argument is null.
        check(unsafe { WinHttpReceiveResponse(req.0, null_mut()) })?;
        Ok((req, conn))
    }

    pub fn open(url: &str) -> io::Result<impl io::Read> {
        let agent = wide("VoidReplay-Updater/1");
        // SAFETY: synchronous session, static configuration and terminated agent name.
        let session = handle(unsafe {
            WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0)
        })?;
        // SAFETY: a live session and finite millisecond timeout values.
        check(unsafe { WinHttpSetTimeouts(session.0, 5000, 7000, 7000, 12000) })?;
        let mut current = url.to_owned();
        for hop in 0..=4 {
            let (host, path) = target(&current, hop > 0)?;
            let (req, conn) = get(&session, host, path)?;
            match status(&req)? {
                200 => return Ok(Body { request: req, _connection: conn, _session: session }),
                301 | 302 | 303 | 307 | 308 => current = redirect(&req)?,
                404 => {
                    return Err(io::Error::new(io::ErrorKind::NotFound, "Выпуск не опубликован"));
                }
                code => return Err(io::Error::other(format!("GitHub вернул HTTP {code}"))),
            }
        }
        Err(io::Error::other("Слишком много перенаправлений GitHub"))
    }
}

#[cfg(test)]
mod tests {
    use super::target;

    #[test]
    fn download_only_uses_the_fixed_repository_and_https_asset_hosts() {
        let cdn = "https://release-assets.githubusercontent.com/github-production-release-asset/1?sig=1%2F2";
        assert!(target("https://github.com/kiora12/VoidReplay/releases/latest/download/VoidReplay-update.json", false).is_ok());
        assert!(target(cdn, true).is_ok());
        assert!(target(cdn, false).is_err());
        for bad in [
            "http://github.com/kiora12/VoidReplay/releases/latest",
            "https://github.com/other/VOID/releases/",
            "https://github.com@other.test/kiora12/VoidReplay/releases/",
            "https://release-assets.githubusercontent.com.evil.test/x",
            "https://localhost/file",
            "https://github.com/kiora12/VoidReplay/releases/../escape",
            "https://objects.githubusercontent.com/a\r\nb",
        ] {
            assert!(target(bad, true).is_err());
        }
    }
}
