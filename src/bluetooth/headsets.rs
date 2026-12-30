//! 灵动岛的耳机读数。枚举和 BLE 都留在 MTA，UI 只在原有的秒钟节拍取快照。
//! 广播字段参考 BrimDeck 的 AppleAdvert / AppleBatteries，独立解析公开广播。
use super::{audio, Device};
use std::sync::{
    mpsc::{sync_channel, RecvTimeoutError, SyncSender},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use windows::core::GUID;
use windows::Devices::Bluetooth::Advertisement::*;
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

const FRESH: Duration = Duration::from_secs(30);
const APPLE: u16 = 0x004c;
const MIN_DBM: i16 = -60;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Cell {
    pub level: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize)]
pub struct Battery {
    pub left: Option<Cell>,
    pub right: Option<Cell>,
    pub case: Option<Cell>,
    pub single: Option<Cell>,
}

impl Battery {
    pub fn level(&self) -> Option<u8> {
        [self.left, self.right, self.single].into_iter().flatten().map(|c| c.level).min()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Headset {
    pub id: Option<GUID>,
    pub name: String,
    pub battery: Battery,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Family {
    Pods,
    Beats,
    Renamed,
}

fn family(d: &Device) -> Option<Family> {
    let name = d.name.to_ascii_lowercase();
    if name.contains("airpods") {
        Some(Family::Pods)
    } else if name.contains("beats") {
        Some(Family::Beats)
    } else if d.apple && audio_category(d) {
        Some(Family::Renamed)
    } else {
        None
    }
}

fn audio_category(d: &Device) -> bool {
    let kind = d.category.to_ascii_lowercase();
    kind.contains("headphone") || kind.contains("headset") || kind.contains("earbud")
}

// Windows 将厂商编号从数据中拆出，索引从 07 19 开始。未知型号不猜测归属。
fn decode(bytes: &[u8], expected: Family) -> Option<Battery> {
    let &[7, 0x19, _, model, 0x20, flags, buds, status, ..] = bytes else { return None };
    let (brand, single) = match model {
        2 | 15 | 19 | 25 | 27 | 14 | 20 | 36 | 39 => (Family::Pods, false),
        10 | 31 => (Family::Pods, true),
        11 | 17 | 22 | 18 => (Family::Beats, false),
        3 | 5 | 6 | 9 | 12 | 16 | 23 => (Family::Beats, true),
        _ => return None,
    };
    if expected != Family::Renamed && expected != brand {
        return None;
    }
    let cell = |n: u8, bit| (n <= 10).then_some(Cell { level: n * 10, charging: status & bit != 0 });
    let a = cell(buds & 15, 0x10);
    if single {
        return Some(Battery { single: Some(a?), ..Default::default() });
    }
    let b = cell(buds >> 4, 0x20);
    let (left, right) = if flags & 0x20 != 0 { (a, b) } else { (b, a) };
    let case = cell(status & 15, 0x40);
    (left.is_some() || right.is_some() || case.is_some()).then_some(Battery { left, right, case, single: None })
}

type Latest = Arc<Mutex<Option<(Instant, Battery)>>>;
struct Scan {
    watcher: BluetoothLEAdvertisementWatcher,
    token: i64,
    latest: Latest,
}

impl Scan {
    fn start(expected: Family) -> windows::core::Result<Self> {
        let watcher = BluetoothLEAdvertisementWatcher::new()?;
        watcher.SetScanningMode(BluetoothLEScanningMode::Passive)?;
        let writer = DataWriter::new()?;
        writer.WriteBytes(&[0x4c, 0, 7, 0x19])?;
        let pattern = BluetoothLEAdvertisementBytePattern::Create(0xff, 0, &writer.DetachBuffer()?)?;
        watcher.AdvertisementFilter()?.BytePatterns()?.Append(&pattern)?;
        let latest = Latest::default();
        let slot = latest.clone();
        let token = watcher.Received(&TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_, event| {
            let Some(event) = event.as_ref() else { return Ok(()) };
            if event.RawSignalStrengthInDBm()? < MIN_DBM {
                return Ok(());
            }
            for packet in event.Advertisement()?.GetManufacturerDataByCompanyId(APPLE)? {
                let data = packet.Data()?;
                if data.Length()? < 8 {
                    continue;
                }
                let mut bytes = [0; 8];
                DataReader::FromBuffer(&data)?.ReadBytes(&mut bytes)?;
                if let Some(reading) = decode(&bytes, expected) {
                    *slot.lock().unwrap() = Some((Instant::now(), reading));
                }
            }
            Ok(())
        }))?;
        let scan = Self { watcher, token, latest };
        scan.watcher.Start()?;
        Ok(scan)
    }
}
impl Drop for Scan {
    fn drop(&mut self) {
        let _ = self.watcher.RemoveReceived(self.token);
        let _ = self.watcher.Stop();
    }
}

#[derive(Default)]
struct Snapshot {
    headset: Option<Headset>,
    latest: Option<Latest>,
    initialized: bool,
}

pub struct Monitor {
    refresh: SyncSender<()>,
    state: Arc<Mutex<Snapshot>>,
}

impl Monitor {
    pub fn start() -> Option<Self> {
        let (refresh, rx) = sync_channel(1);
        let state = Arc::new(Mutex::new(Snapshot::default()));
        let shared = state.clone();
        std::thread::Builder::new()
            .name("headset-battery".into())
            .spawn(move || {
                if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                    return;
                }
                let mut scanning = None;
                let mut scan: Option<Scan> = None;
                loop {
                    let mut devices = crate::gear::devices(true);
                    let audio = audio::available(&mut devices);
                    devices.retain_mut(|d| {
                        if !d.connected || d.category == "Audio.Speaker" {
                            return false;
                        }
                        if d.id.is_some_and(|id| audio.contains(&id)) {
                            d.category = "Audio.Headphone".into();
                        }
                        audio_category(d) || family(d).is_some() || crate::gear::icon(&d.name) == 0xE7F6
                    });
                    devices.sort_by_key(|d| family(d).is_none());
                    let target = devices.first();
                    // 广播地址会轮换。多副苹果耳机同时连接时不把读数归到任意一副。
                    let next = target
                        .and_then(|d| Some((d.id, d.name.clone(), family(d)?)))
                        .filter(|_| devices.iter().skip(1).all(|d| family(d).is_none()));
                    if next != scanning
                        || scan.as_ref().is_some_and(|s| {
                            s.watcher.Status().ok() != Some(BluetoothLEAdvertisementWatcherStatus::Started)
                        })
                    {
                        scan = None;
                        scanning = next;
                    }
                    if scan.is_none() {
                        if let Some((_, _, kind)) = &scanning {
                            scan = Scan::start(*kind).ok();
                        }
                    }
                    let headset = target.map(|d| Headset {
                        id: d.id,
                        name: d.name.clone(),
                        battery: Battery {
                            single: d.pct.map(|level| Cell { level, charging: false }),
                            ..Default::default()
                        },
                    });
                    *shared.lock().unwrap() =
                        Snapshot { headset, latest: scan.as_ref().map(|s| s.latest.clone()), initialized: true };
                    // 音频端点和设备变更主动唤醒。定期复核，覆盖蓝牙栈丢事件和扫描异常停止。
                    let seconds = if scanning.is_some() { 12 } else { 60 };
                    if let Err(RecvTimeoutError::Disconnected) = rx.recv_timeout(Duration::from_secs(seconds)) {
                        break;
                    }
                }
                drop(scan);
                unsafe {
                    CoUninitialize();
                }
            })
            .ok()?;
        Some(Self { refresh, state })
    }
    pub fn refresh(&self) {
        let _ = self.refresh.try_send(());
    }

    // None 代表首次枚举尚未结束，Some(None) 代表已确认没有已连接的耳机。
    pub fn snapshot(&self) -> Option<Option<Headset>> {
        let s = self.state.lock().unwrap();
        if !s.initialized {
            return None;
        }
        let mut item = s.headset.clone();
        if let (Some(h), Some(last)) = (&mut item, &s.latest) {
            if let Some((_, mut battery)) = last.lock().unwrap().filter(|(at, _)| at.elapsed() <= FRESH) {
                if battery.level().is_none() {
                    battery.single = h.battery.single;
                }
                h.battery = battery;
            }
        }
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pro_split_charging_orientation_and_absent_case() {
        let mut frame = [7, 25, 1, 0x24, 32, 32, 0xa4, 0x57];
        let b = decode(&frame, Family::Pods).unwrap();
        assert_eq!(b.left, Some(Cell { level: 40, charging: true }));
        assert_eq!(b.right, Some(Cell { level: 100, charging: false }));
        assert_eq!(b.case, Some(Cell { level: 70, charging: true }));
        frame[5] = 0;
        frame[7] = 0x1f;
        let swapped = decode(&frame, Family::Renamed).unwrap();
        assert_eq!((swapped.left, swapped.right, swapped.case), (b.right, b.left, None));
        frame[6] = 0x0f;
        assert_eq!(decode(&frame, Family::Pods).unwrap().level(), Some(0));
    }
    #[test]
    fn reject_other_adverts_and_distinguish_max_and_beats() {
        let mut frame = [7, 25, 1, 0x1f, 32, 32, 0xf7, 0x1f];
        assert!(decode(&frame[..7], Family::Pods).is_none());
        assert!(decode(&frame, Family::Beats).is_none());
        assert_eq!(decode(&frame, Family::Pods).unwrap().single, Some(Cell { level: 70, charging: true }));
        frame[3] = 0x12;
        assert!(decode(&frame, Family::Beats).unwrap().right.is_none());
        frame[6] = 0xff;
        assert!(decode(&frame, Family::Beats).is_none());
        frame[0] = 1;
        assert!(decode(&frame, Family::Pods).is_none());
    }
    #[test]
    fn renamed_audio_only_and_stale_fallback() {
        let mut d =
            Device { name: "Renamed".into(), apple: true, category: "Input.Keyboard".into(), ..Default::default() };
        assert_eq!(family(&d), None);
        d.category = "Audio.Headphone".into();
        assert_eq!(family(&d), Some(Family::Renamed));
        let battery = |level| Battery { single: Some(Cell { level, charging: false }), ..Default::default() };
        let (refresh, _) = sync_channel(1);
        let latest = Arc::new(Mutex::new(Some((Instant::now(), battery(30)))));
        let monitor = Monitor {
            refresh,
            state: Arc::new(Mutex::new(Snapshot {
                initialized: true,
                latest: Some(latest.clone()),
                headset: Some(Headset { id: None, name: d.name, battery: battery(77) }),
            })),
        };
        assert_eq!(monitor.snapshot().flatten().unwrap().battery.level(), Some(30));
        *latest.lock().unwrap() = Some((Instant::now() - FRESH - Duration::from_secs(1), battery(30)));
        assert_eq!(monitor.snapshot().flatten().unwrap().battery.level(), Some(77));
    }
}
