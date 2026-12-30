//! Blocking WinHTTP is kept off the JS loop. No polling when idle. Drop cancels reads.
use super::platform::{Route, Traffic, Update};
use crate::net::{crack, Handle, SharedHandle};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    mpsc, Arc,
};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::Networking::WinHttp::*,
};
const LIMIT: usize = 64 * 1024;
pub(super) struct Credit(Arc<AtomicUsize>);
impl Drop for Credit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
#[derive(Default)]
struct Socket {
    handle: SharedHandle,
    closing: AtomicBool,
    ready: AtomicBool,
}
impl Socket {
    fn close(&self) {
        self.closing.store(true, SeqCst);
        self.handle.close()
    }
    fn install(&self, h: *mut core::ffi::c_void) -> Result<(), String> {
        if h.is_null() {
            return Err("connection failed".into());
        }
        self.handle.close();
        self.handle.0.store(h as usize, SeqCst);
        if self.closing.load(SeqCst) {
            self.handle.close();
            return Err("closed".into());
        }
        Ok(())
    }
}
pub(super) struct Connection {
    socket: Arc<Socket>,
    tx: mpsc::SyncSender<Option<String>>,
}
impl Connection {
    pub fn stop(&self) {
        // Serialize the normal close frame with outgoing messages. The JS thread never waits on a peer.
        if self.socket.ready.swap(false, SeqCst) && self.tx.try_send(None).is_ok() {
            return;
        }
        self.socket.close();
    }
    pub fn send(&self, s: String) -> Result<(), String> {
        if s.len() > LIMIT || !self.socket.ready.load(SeqCst) {
            return Err("socket not ready or message too large".into());
        }
        self.tx.try_send(Some(s)).map_err(|_| "send queue full".into())
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.stop()
    }
}
pub(super) fn open(id: u32, url: &str, ws: bool, route: Route, traffic: Traffic) -> Result<Connection, String> {
    let url = if ws {
        format!("http{}", url.strip_prefix("ws").ok_or("ws or wss URL required")?)
    } else {
        url.to_owned()
    };
    if url.len() > 4096 || !super::url_ok(&url) {
        return Err("only secure or localhost streams".into());
    }
    let socket = Arc::new(Socket::default());
    let (tx, rx) = mpsc::sync_channel(8);
    let s = socket.clone();
    std::thread::Builder::new()
        .name("plugin stream".into())
        .spawn(move || {
            let pending = Arc::new(AtomicUsize::new(0));
            let deliver = |kind, data: String| -> Result<(), String> {
                if pending.fetch_add(1, SeqCst) >= 8 {
                    return Err("stream consumer too slow".into());
                }
                route
                    .post(Update::Stream(id, kind, data, Some(Credit(pending.clone()))))
                    .then_some(())
                    .ok_or("closed".into())
            };
            let result = receive(&url, ws, &s, rx, traffic, deliver);
            let reason = if s.closing.load(SeqCst) {
                String::new()
            } else {
                result.err().unwrap_or_default()
            };
            s.close();
            route.post(Update::Stream(id, "close", reason, None));
        })
        .map_err(|e| e.to_string())?;
    Ok(Connection { socket, tx })
}
fn receive(
    url: &str,
    ws: bool,
    s: &Arc<Socket>,
    rx: mpsc::Receiver<Option<String>>,
    traffic: Traffic,
    emit: impl Fn(&'static str, String) -> Result<(), String>,
) -> Result<(), String> {
    let p = crack(url)?;
    let access = if p.host == "127.0.0.1" || p.host.eq_ignore_ascii_case("localhost") {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    };
    let err = |e: windows::core::Error| e.to_string();
    unsafe {
        let session = Handle(WinHttpOpen(w!("DeskGlaze"), access, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err("session unavailable".into());
        }
        let conn = Handle(WinHttpConnect(session.0, &HSTRING::from(&p.host), p.port, 0));
        if conn.0.is_null() {
            return Err("connect failed".into());
        }
        let flags = if p.secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        s.install(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            &HSTRING::from(&p.target),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ))?;
        let h = &s.handle;
        WinHttpSetOption(
            Some(h.get()),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&WINHTTP_DISABLE_REDIRECTS.to_ne_bytes()),
        )
        .map_err(err)?;
        WinHttpSetTimeouts(h.get(), 5000, 5000, 10000, 90000).map_err(err)?;
        if ws {
            WinHttpSetOption(Some(h.get()), WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, None).map_err(err)?;
        }
        let head: Vec<u16> = "Accept: text/event-stream\r\n".encode_utf16().collect();
        WinHttpSendRequest(h.get(), (!ws).then_some(head.as_slice()), None, 0, 0, 0).map_err(err)?;
        WinHttpReceiveResponse(h.get(), std::ptr::null_mut()).map_err(err)?;
        let (mut code, mut len) = (0u32, 4);
        WinHttpQueryHeaders(
            h.get(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut u32 as _),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(err)?;
        if code != if ws { 101 } else { 200 } {
            return Err(format!("HTTP {code}"));
        }
        if ws {
            let socket = WinHttpWebSocketCompleteUpgrade(h.get(), None);
            s.install(socket)?;
            let sender = s.clone();
            let sent = traffic.clone();
            std::thread::Builder::new()
                .name("plugin websocket send".into())
                .spawn(move || {
                    for data in rx {
                        if sender.closing.load(SeqCst) {
                            break;
                        }
                        let Some(data) = data else {
                            let _ = WinHttpWebSocketShutdown(sender.handle.get(), 1000, None, 0);
                            sender.close();
                            break;
                        };
                        if WinHttpWebSocketSend(
                            sender.handle.get(),
                            WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                            Some(data.as_bytes()),
                        ) != 0
                        {
                            sender.close();
                            break;
                        }
                        sent.add(data.len());
                    }
                })
                .map_err(|e| e.to_string())?;
            s.ready.store(true, SeqCst);
        }
        emit("open", String::new())?;
        let mut buf = [0u8; 8192];
        let mut frame = vec![];
        let mut lines = Sse::default();
        while !s.closing.load(SeqCst) {
            let mut n = 0;
            if ws {
                let mut ty = WINHTTP_WEB_SOCKET_BUFFER_TYPE::default();
                let status = WinHttpWebSocketReceive(h.get(), buf.as_mut_ptr() as _, buf.len() as u32, &mut n, &mut ty);
                if status != 0 {
                    return Err(format!("websocket {status}"));
                }
                if ty == WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE {
                    if s.ready.swap(false, SeqCst) {
                        let _ = WinHttpWebSocketClose(h.get(), 1000, None, 0);
                    }
                    break;
                }
                traffic.add(n as usize);
                if frame.len() + n as usize > LIMIT {
                    return Err("message size".into());
                }
                frame.extend_from_slice(&buf[..n as usize]);
                if ty == WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE {
                    emit(
                        "message",
                        String::from_utf8(std::mem::take(&mut frame)).map_err(|_| "invalid UTF-8")?,
                    )?;
                } else if ty == WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE {
                    emit("binary", super::b64_encode(&frame))?;
                    frame.clear();
                }
            } else {
                WinHttpReadData(h.get(), buf.as_mut_ptr() as _, buf.len() as u32, &mut n).map_err(err)?;
                if n == 0 {
                    break;
                }
                traffic.add(n as usize);
                lines.push(&buf[..n as usize], |data| emit("message", data))?;
            }
        }
    }
    Ok(())
}
#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    data: String,
    cr: bool,
}
impl Sse {
    fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(String) -> Result<(), String>) -> Result<(), String> {
        for &b in bytes {
            if std::mem::replace(&mut self.cr, b == 13) && b == 10 {
                continue;
            }
            if !matches!(b, 10 | 13) {
                if self.line.len() + self.data.len() >= LIMIT {
                    return Err("event too large".into());
                }
                self.line.push(b);
                continue;
            }
            if self.line.is_empty() && !self.data.is_empty() {
                self.data.pop();
                emit(std::mem::take(&mut self.data))?;
            } else if let Some(v) = self.line.strip_prefix(b"data:") {
                self.data
                    .push_str(&String::from_utf8_lossy(v.strip_prefix(b" ").unwrap_or(v)));
                self.data.push('\n');
            }
            self.line.clear();
        }
        Ok(())
    }
}
#[test]
fn fragmented_events() {
    let mut s = Sse::default();
    let mut out = vec![];
    for c in "data: 你\r\ndata: 好\n\n: ping\r\n\r\n".as_bytes().chunks(2) {
        s.push(c, |v| {
            out.push(v);
            Ok(())
        })
        .unwrap();
    }
    assert_eq!(out, ["你\n好"]);
}
