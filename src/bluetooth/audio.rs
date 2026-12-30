//! Windows 蓝牙音频。只对目标容器下的音频筛选器发一次连接或断开请求。
use crate::{gear::Device, sys};
use windows::core::{GUID, HSTRING};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::{Audio::*, KernelStreaming::*};
use windows::Win32::System::Com::{StructuredStorage::*, *};

const CONTAINER: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c), pid: 2 };

struct Endpoint {
    id: GUID,
    filter: String,
    active: bool,
}

fn bluetooth_filter(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let Some((_, path)) = lower.split_once(r"\\?\") else { return false };
    matches!(path.split('#').next(), Some("bthenum" | "bthhfenum" | "bthleaudio" | "bthledevice"))
}

unsafe fn endpoint(ep: &IMMDevice, devices: &[Device]) -> Option<Endpoint> {
    let mut value = ep.OpenPropertyStore(STGM_READ).ok()?.GetValue(&CONTAINER).ok()?;
    let id = PropVariantToGUID(&value);
    let _ = PropVariantClear(&mut value);
    let id = id.ok()?;
    if !devices.iter().any(|d| d.id == Some(id)) { return None; }

    let topology: IDeviceTopology = ep.Activate(CLSCTX_ALL, None).ok()?;
    let ptr = topology.GetConnector(0).ok()?.GetDeviceIdConnectedTo().ok()?;
    let path = ptr.to_string();
    CoTaskMemFree(Some(ptr.0.cast()));
    let filter = path.ok()?;
    if !bluetooth_filter(&filter) { return None; }
    Some(Endpoint { id, filter, active: ep.GetState().ok()? == DEVICE_STATE_ACTIVE })
}

unsafe fn endpoints(en: &IMMDeviceEnumerator, devices: &[Device]) -> Vec<Endpoint> {
    let states = DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0);
    let Ok(all) = en.EnumAudioEndpoints(eAll, states) else { return vec![] };
    (0..all.GetCount().unwrap_or(0)).filter_map(|i| endpoint(&all.Item(i).ok()?, devices)).collect()
}

/// 蓝牙链路可能只连接了低功耗服务，以音频端点是否可用为准。
pub(super) fn available(devices: &mut [Device]) -> Vec<GUID> {
    let Some(en) = sys::enumerator() else { return vec![] };
    let eps = unsafe { endpoints(&en, devices) };
    let mut audio = Vec::new();
    for d in devices {
        let Some(id) = d.id else { continue };
        if eps.iter().any(|ep| ep.id == id) {
            d.connected = eps.iter().any(|ep| ep.id == id && ep.active);
            if !d.connected { d.pct = None; }
            audio.push(id);
        }
    }
    audio
}

fn targets(eps: &[Endpoint], id: GUID, connect: bool) -> Vec<&str> {
    let mut filters = vec![];
    // 耳机与麦克风可能共享一个免提筛选器，同一请求只发一次。
    for ep in eps.iter().filter(|ep| ep.id == id && ep.active != connect) {
        if !filters.iter().any(|s: &&str| s.eq_ignore_ascii_case(&ep.filter)) { filters.push(ep.filter.as_str()); }
    }
    filters.sort_by_key(|s| !s.to_ascii_lowercase().contains(r"\bthenum#"));
    filters
}

unsafe fn control(en: &IMMDeviceEnumerator, filter: &str) -> windows::core::Result<IKsControl> {
    en.GetDevice(&HSTRING::from(filter))?.Activate(CLSCTX_ALL, None)
}

pub(super) fn request(id: GUID, connect: bool) -> bool {
    let Some(en) = sys::enumerator() else { return false };
    // 操作时重新核对设备，不能依赖旧列表的下标、名字或默认播放设备。
    let devices = crate::gear::devices(true);
    let eps = unsafe { endpoints(&en, &devices) };
    if !eps.iter().any(|ep| ep.id == id) { return false; }
    if eps.iter().any(|ep| ep.id == id && ep.active) == connect { return true; }
    let op = if connect { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT };
    let prop = KSIDENTIFIER { Anonymous: KSIDENTIFIER_0 { Anonymous: KSIDENTIFIER_0_0 {
        Set: KSPROPSETID_BtAudio, Id: op.0 as u32, Flags: KSPROPERTY_TYPE_GET,
    } } };
    let mut accepted = false;
    for path in targets(&eps, id, connect) {
        unsafe {
            let Ok(ks) = control(&en, path) else { continue };
            let mut returned = 0;
            accepted |= ks.KsProperty(&prop, std::mem::size_of_val(&prop) as u32, std::ptr::null_mut(), 0, &mut returned).is_ok();
        }
    }
    accepted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_only_distinct_filters_of_chosen_device() {
        let (a, b) = (GUID::from_u128(1), GUID::from_u128(2));
        let make = |id, path: &str, active| Endpoint { id, filter: path.into(), active };
        let eps = [make(b, "other", false), make(a, "headset", false), make(a, "Headset", false),
            make(a, "stereo", false), make(a, "active", true)];
        assert_eq!(targets(&eps, a, true), ["headset", "stereo"]);
        assert_eq!(targets(&eps, a, false), ["active"]);
        assert!(bluetooth_filter(r"{2}.\\?\BTHENUM#abc"));
        assert!(bluetooth_filter(r"{2}.\\?\bthhfenum#xyz"));
        assert!(!bluetooth_filter(r"{2}.\\?\hdaudio#bthenum#abc"));
    }

    #[test]
    #[ignore = "在有蓝牙音频设备的 Windows 上手动运行，只检查接口，不发送命令"]
    fn probe_paired_devices_read_only() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            {
                let devices = crate::gear::devices(true);
                let en = sys::enumerator().unwrap();
                let eps = endpoints(&en, &devices);
                let mut n = 0;
                for d in &devices {
                    let paths: Vec<_> = eps.iter().filter(|ep| d.id == Some(ep.id)).collect();
                    for ep in &paths { control(&en, &ep.filter).unwrap(); }
                    n += usize::from(!paths.is_empty());
                    println!("{} linked={} battery={:?} endpoints={}", d.category, d.connected, d.pct, paths.len());
                }
                println!("radio={:?} paired={} audio={n}", sys::radios().1, devices.len());
                assert!(n > 0);
            }
            CoUninitialize();
        }
    }
}
