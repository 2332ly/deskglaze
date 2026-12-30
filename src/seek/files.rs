//! 聚焦搜索只读本机索引。每次停顿发一个请求，慢查询结束后只处理最新输入。
use super::Found;
use std::sync::mpsc;
use windows::core::{w, BSTR, GUID, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const LIMIT: u32 = 32;
type Request = (u32, u8, String);
type Response = (u32, Option<Vec<Found>>);

#[derive(Debug)]
pub(super) struct Worker {
    pub send: mpsc::Sender<Request>,
    pub results: mpsc::Receiver<Response>,
}

impl Worker {
    pub fn new(ui: isize) -> Option<Self> {
        let (send, requests) = mpsc::channel::<Request>();
        let (done, results) = mpsc::channel();
        std::thread::Builder::new()
            .name("file-search".into())
            .spawn(move || {
                let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                while let Ok(first) = requests.recv() {
                    let (n, engine, q) = requests.try_iter().last().unwrap_or(first);
                    let hits = match engine {
                        1 => everything(&q).or_else(|| if com { windows_search(&q) } else { None }),
                        2 => everything(&q),
                        3 if com => windows_search(&q),
                        _ => None,
                    };
                    if done.send((n, hits.map(|v| rank(&q, v)))).is_err() {
                        break;
                    }
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(ui as _)),
                            crate::WM_NOTE,
                            WPARAM(crate::NOTE_FILE_SEARCH),
                            LPARAM(0),
                        );
                    }
                }
                if com {
                    unsafe {
                        CoUninitialize();
                    }
                }
            })
            .ok()?;
        Some(Self { send, results })
    }
}

fn rank(query: &str, paths: Vec<String>) -> Vec<Found> {
    let q = query.to_lowercase();
    let mut seen = std::collections::HashSet::new();
    let mut hits = Vec::new();
    for path in paths {
        // 不接受 URL、设备路径、网络路径或命令行。回车只打开所展示的单个本地路径。
        let b = path.as_bytes();
        if b.len() < 4
            || !b[0].is_ascii_alphabetic()
            || &b[1..3] != br":\"
            || path[2..].contains([':', '"', '*', '?', '|', '<', '>'])
            || path.chars().any(char::is_control)
            || !seen.insert(path.to_lowercase())
        {
            continue;
        }
        let Some((_, name)) = path.rsplit_once('\\') else {
            continue;
        };
        let key = name.to_lowercase();
        if name.is_empty() || !key.contains(&q) {
            continue;
        }
        let order = if key == q {
            0
        } else if key.starts_with(&q) {
            1
        } else {
            2
        };
        hits.push((
            order,
            Found {
                text: name.into(),
                sub: path.clone(),
                open: path,
                icon: 0xE8A5,
                ..Default::default()
            },
        ));
    }
    hits.sort_by_key(|(order, f)| (*order, f.text.len()));
    hits.into_iter().take(super::MOST).map(|(_, f)| f).collect()
}

// Everything IPC QUERY2W，返回值只请求完整路径。引号内按文件名匹配。
const REPLY: u32 = 0x44474653;
fn everything_request(q: &str) -> Vec<u8> {
    let mut data: Vec<u8> = [0, REPLY, 0, 0, LIMIT, 4, 1]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    data.extend(format!("\"{q}\"").encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    data
}

fn everything(q: &str) -> Option<Vec<String>> {
    let bytes = crate::jshost::query_bytes(
        "EVERYTHING_TASKBAR_NOTIFICATION",
        18,
        everything_request(q),
        REPLY as u64,
    )?;
    parse_list(&bytes)
}

fn parse_list(bytes: &[u8]) -> Option<Vec<String>> {
    let word = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
    let count = word(4)?;
    if count > LIMIT || word(12)? != 4 || bytes.len() < 20 + 8 * count as usize {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..count as usize {
        let off = word(24 + i * 8)? as usize;
        if off < 20 + 8 * count as usize || off > bytes.len() {
            return None;
        }
        let n = word(off)? as usize;
        if n > 32767 {
            return None;
        }
        let raw = bytes.get(off + 4..off + 4 + 2 * n + 2)?;
        if !raw.ends_with(&[0, 0]) {
            return None;
        }
        let chars: Vec<_> = raw[..2 * n]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        out.push(String::from_utf16(&chars).ok()?);
    }
    Some(out)
}

// 直接用系统 ADO 查询索引，不启动脚本进程。IDispatch 要求逆序传参。
fn call(obj: &IDispatch, name: PCWSTR, flags: DISPATCH_FLAGS, args: &mut [VARIANT]) -> Option<VARIANT> {
    let mut id = 0;
    let mut value = VARIANT::default();
    let params = DISPPARAMS {
        rgvarg: args.as_mut_ptr(),
        cArgs: args.len() as u32,
        ..Default::default()
    };
    unsafe {
        obj.GetIDsOfNames(&GUID::zeroed(), &name, 1, 0, &mut id).ok()?;
        obj.Invoke(id, &GUID::zeroed(), 0, flags, &params, Some(&mut value), None, None)
            .ok()?;
    }
    Some(value)
}

fn sql(q: &str) -> String {
    let literal = q
        .replace('\'', "''")
        .replace('[', "[[]")
        .replace('%', "[%]")
        .replace('_', "[_]");
    format!("SELECT TOP {LIMIT} System.ItemPathDisplay FROM SystemIndex WHERE System.ItemUrl LIKE 'file:%' AND System.FileName LIKE '%{literal}%' ORDER BY System.DateModified DESC")
}

fn windows_search(q: &str) -> Option<Vec<String>> {
    let rs: IDispatch = unsafe {
        let cls = CLSIDFromProgID(w!("ADODB.Recordset")).ok()?;
        CoCreateInstance(&cls, None, CLSCTX_INPROC_SERVER).ok()?
    };
    let source = "Provider=Search.CollatorDSO;Extended Properties='Application=Windows';";
    call(
        &rs,
        w!("Open"),
        DISPATCH_METHOD,
        &mut [
            1i32.into(),
            1i32.into(),
            0i32.into(),
            source.into(),
            sql(q).as_str().into(),
        ],
    )?;
    let get = |obj, name| call(obj, name, DISPATCH_PROPERTYGET, &mut []);
    let fields = IDispatch::try_from(&get(&rs, w!("Fields"))?).ok()?;
    let field = IDispatch::try_from(&call(&fields, w!("Item"), DISPATCH_PROPERTYGET, &mut [0i32.into()])?).ok()?;
    let mut paths = Vec::new();
    for _ in 0..LIMIT {
        if bool::try_from(&get(&rs, w!("EOF"))?).ok()? {
            break;
        }
        if let Ok(s) = BSTR::try_from(&get(&field, w!("Value"))?) {
            paths.push(s.to_string());
        }
        call(&rs, w!("MoveNext"), DISPATCH_METHOD, &mut [])?;
    }
    call(&rs, w!("Close"), DISPATCH_METHOD, &mut []);
    Some(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_results_are_literal_deduplicated_and_ranked() {
        let v = rank(
            "文档",
            [
                r"C:\个人文档",
                r"C:\文档.pdf",
                r"C:\文档",
                r"c:\文档",
                r"\\server\文档",
                "https://文档",
                "C:\\文档\0.exe",
            ]
            .map(String::from)
            .to_vec(),
        );
        assert_eq!(
            v.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(),
            ["文档", "文档.pdf", "个人文档"]
        );
        assert!(sql("it's_100%").contains("it''s[_]100[%]"));
    }

    #[test]
    fn everything_request_uses_quoted_unicode_names() {
        let data = everything_request("项目 01");
        assert_eq!(data[4..8], REPLY.to_le_bytes());
        assert_eq!(data[16..20], LIMIT.to_le_bytes());
        assert_eq!(data[20..24], 4u32.to_le_bytes());
        let query: Vec<_> = data[28..]
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(String::from_utf16(&query).unwrap(), "\"项目 01\"\0");
    }
    #[test]
    fn everything_reply_checks_offsets_and_string_bounds() {
        let mut b: Vec<_> = [1u32, 1, 0, 4, 1, 0, 28, 5]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        b.extend("C:\\音乐\0".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse_list(&b).unwrap(), [r"C:\音乐"]);
        for i in 0..b.len() {
            assert!(parse_list(&b[..i]).is_none());
        }
        b[24..28].fill(255);
        assert!(parse_list(&b).is_none());
    }

    #[test]
    #[ignore = "requires the Windows Search indexing service"]
    fn local_index_smoke() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        }
        let result = windows_search("DeskGlaze");
        unsafe {
            CoUninitialize();
        }
        assert!(result.is_some());
    }
}
