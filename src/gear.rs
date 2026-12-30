//! 蓝牙鼠标、键盘、耳机的电量。读的是系统「设置」里显示的同一份数据；
//! 用自带 2.4G 接收器的设备各家协议不同，系统不知道电量，这里也没有。
use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::DEVPROPKEY;

#[derive(Clone, Debug, PartialEq)]
pub struct Gear { pub name: String, pub pct: u8 }

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_Device_ID_List_SizeW(len: *mut u32, filter: PCWSTR, flags: u32) -> u32;
    fn CM_Get_Device_ID_ListW(filter: PCWSTR, buf: *mut u16, len: u32, flags: u32) -> u32;
    fn CM_Locate_DevNodeW(dev: *mut u32, id: PCWSTR, flags: u32) -> u32;
    fn CM_Get_DevNode_PropertyW(dev: u32, key: *const DEVPROPKEY, kind: *mut u32, buf: *mut u8, len: *mut u32, flags: u32) -> u32;
}
const fn key(fmtid: u128, pid: u32) -> DEVPROPKEY { DEVPROPKEY { fmtid: windows::core::GUID::from_u128(fmtid), pid } }
const BATTERY: DEVPROPKEY = key(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5, 2);
const LINKED: DEVPROPKEY = key(0x83DA6326_97A6_4088_9453_A1923F573B29, 15);
const NAME: DEVPROPKEY = key(0xB725F130_47EF_101A_A5F1_02608C9EEBAC, 10);
const CONTAINER: DEVPROPKEY = key(0x8C7ED206_3F8A_4827_B3AB_AE9E1FAEFC6C, 2);
const CATEGORY: DEVPROPKEY = key(0x78C34FC8_104A_4ACA_9EA4_524D52996E57, 90);

fn ids(kind: &str) -> Vec<String> {
    let k = windows::core::HSTRING::from(kind);
    // 1 = 按枚举器筛选，0x100 = 只要现在在的
    let (mut n, f) = (0, 0x101);
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut n, PCWSTR(k.as_ptr()), f) != 0 || n == 0 { return vec![]; }
        let mut b = vec![0u16; n as usize];
        if CM_Get_Device_ID_ListW(PCWSTR(k.as_ptr()), b.as_mut_ptr(), n, f) != 0 { return vec![]; }
        b.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}
fn prop(dev: u32, k: &DEVPROPKEY) -> Option<Vec<u8>> {
    let (mut b, mut n, mut t) = (vec![0u8; 512], 512, 0);
    (unsafe { CM_Get_DevNode_PropertyW(dev, k, &mut t, b.as_mut_ptr(), &mut n, 0) } == 0 && n > 0).then(|| { b.truncate(n as usize); b })
}
/// 设备编号里的蓝牙地址：同一个设备的各项服务靠它归到一起
fn addr(id: &str) -> Option<String> {
    let up = id.to_uppercase();
    up.split(|c: char| !c.is_ascii_alphanumeric()).rfind(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_hexdigit()) && !matches!(*s, "000000000000" | "00805F9B34FB")).map(String::from)
}
/// 容器标识与音频端点的 PKEY_Device_ContainerId 相同，设备名不参与匹配。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub id: Option<GUID>,
    pub name: String,
    pub category: String,
    /// 经典蓝牙服务节点里的 Apple 公司编号。仅用于辨认改名的耳机。
    pub apple: bool,
    pub connected: bool,
    pub pct: Option<u8>,
}

fn string(dev: u32, k: &DEVPROPKEY) -> Option<String> {
    let b = prop(dev, k)?;
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    (!u.is_empty()).then(|| String::from_utf16_lossy(&u))
}

fn container(dev: u32) -> Option<GUID> {
    let b: [u8; 16] = prop(dev, &CONTAINER)?.try_into().ok()?;
    let id = GUID::from_values(u32::from_le_bytes(b[..4].try_into().ok()?), u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]), b[8..].try_into().ok()?);
    // 根容器可能包含多个不相关设备。
    (id != GUID::default() && id != GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff)).then_some(id)
}

fn merge(rows: Vec<(String, Device)>) -> Vec<Device> {
    fn combine(d: &mut Device, r: Device) {
        if d.name.is_empty() { d.name = r.name; }
        if d.category.is_empty() { d.category = r.category; }
        d.id = d.id.or(r.id);
        d.pct = d.pct.or(r.pct);
        d.connected |= r.connected;
        d.apple |= r.apple;
    }
    // 先归并一个地址下的服务，再合并同一容器的经典蓝牙和低功耗地址。
    // 两类节点的枚举顺序不固定，不能在服务归并前丢失其中一个地址。
    let mut v: Vec<(String, Device)> = vec![];
    for (addr, r) in rows {
        if let Some((_, d)) = v.iter_mut().find(|(a, _)| *a == addr) { combine(d, r); }
        else { v.push((addr, r)); }
    }
    let mut devices: Vec<Device> = vec![];
    for (_, r) in v {
        if r.name.is_empty() { continue; }
        if let Some(d) = devices.iter_mut().find(|d| r.id.is_some() && d.id == r.id) { combine(d, r); }
        else { devices.push(r); }
    }
    for d in &mut devices {
        // 系统会保留上次连接的电量，断开后不显示旧值。
        d.pct = d.pct.filter(|p| d.connected && *p <= 100);
    }
    devices.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.cmp(&b.name)));
    devices
}

/// 只读已安装的蓝牙节点。控制中心只要电量时不额外查询类别和容器。
pub fn devices(details: bool) -> Vec<Device> {
    let mut rows = vec![];
    for id in ["BTHENUM", "BTHLE", "BTHLEDEVICE"].iter().flat_map(|k| ids(k)) {
        let Some(a) = addr(&id) else { continue };
        let (mut d, w) = (0, windows::core::HSTRING::from(&id));
        if unsafe { CM_Locate_DevNodeW(&mut d, PCWSTR(w.as_ptr()), 0) } != 0 { continue; }
        let mut r = Device { pct: prop(d, &BATTERY).map(|b| b[0]), connected: prop(d, &LINKED).is_some_and(|b| b[0] != 0), ..Default::default() };
        r.apple = details && id.to_ascii_uppercase().contains("VID&0001004C");
        if id.split('\\').nth(1).is_some_and(|s| s.to_ascii_uppercase().starts_with("DEV_")) {
            r.name = string(d, &NAME).unwrap_or_default();
            if details {
                r.id = container(d);
                r.category = string(d, &CATEGORY).unwrap_or_default();
            }
        }
        rows.push((a, r));
    }
    merge(rows)
}

pub fn list() -> Vec<Gear> {
    devices(false).into_iter().filter_map(|d| Some(Gear { name: d.name, pct: d.pct? })).collect()
}
/// 按名字猜图标；猜不出就用蓝牙标志
pub fn icon(name: &str) -> u32 {
    let n = name.to_lowercase();
    let has = |v: &[&str]| v.iter().any(|x| n.contains(x));
    if has(&["mouse", "鼠标", "mx master", "mx anywhere"]) { 0xE962 } else if has(&["keyboard", "键盘", "keys"]) { 0xE92E }
    else if has(&["buds", "pods", "head", "ear", "耳机", "wh-", "wf-", "beats"]) { 0xE7F6 } else if has(&["controller", "手柄", "gamepad"]) { 0xE7FC } else { 0xE702 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merges_services() {
        assert_eq!(addr(r"BTHENUM\DEV_A1B2C3D4E5F6\7&1A2B3C&0&BLUETOOTHDEVICE_A1B2C3D4E5F6").as_deref(), Some("A1B2C3D4E5F6"));
        assert_eq!(addr(r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_VID&0001004C\7&1A&0&A1B2C3D4E5F6_C00000000").as_deref(), Some("A1B2C3D4E5F6"));
        assert_eq!(addr(r"BTHENUM\{0000110B-0000-1000-8000-00805F9B34FB}_LOCALMFG&0000\7&1A&0&000000000000_00000000"), None);
        let r = |a: &str, n: &str, pct, connected| (a.to_string(), Device { name: n.into(), pct, connected, ..Default::default() });
        let v = merge(vec![r("A", "", Some(80), false), r("A", "耳机", None, true), r("B", "耳机", Some(50), false), r("C", "不报电量", None, true), r("D", "Mouse", Some(15), true)]);
        assert_eq!(v.len(), 4);
        assert_eq!(v.iter().filter_map(|d| d.pct).collect::<Vec<_>>(), [15, 80]);
        assert_eq!(v.last().map(|d| (d.name.as_str(), d.connected, d.pct)), Some(("耳机", false, None)));
    }
    #[test]
    fn merges_dual_mode_devices_without_duplicate_rows_or_stale_power() {
        let id = Some(GUID::from_u128(1));
        let main = Device { id, name: "Earbuds".into(), connected: true, ..Default::default() };
        let le = Device { id, name: "Earbuds LE".into(), ..Default::default() };
        let power = Device { pct: Some(74), ..Default::default() };
        let rows = merge(vec![("LE".into(), power), ("Classic".into(), main), ("LE".into(), le)]);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, rows[0].pct), (id, Some(74)));
    }
    #[test]
    fn lists_without_failing() { for g in list() { assert!(g.pct <= 100 && !g.name.is_empty()); } }
}
