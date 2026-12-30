//! Opt-in, local clipboard bitmap offers. No file is written before explicit interaction.
use crate::{
    app::App,
    gfx::{rgba, Al, Gfx, Surface, R},
    island::{Do, Flash},
    popup::Act,
    tasks, SURF_CLASS,
};
use std::{
    io::Write,
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::*,
    Graphics::Imaging::*,
    System::{
        Com::{StructuredStorage::*, *},
        DataExchange::*,
        Memory::*,
        Ole::CF_DIB,
    },
    UI::{Shell::*, WindowsAndMessaging::GetCursorPos},
};

pub const TIMER: usize = 110;
const LIMIT: usize = 64 * 1024 * 1024;
pub fn picture(f: &Flash) -> bool {
    matches!(f, Flash::Msg(_, _, _, _, Some(Act::Isle(Do::Shot))))
}

struct Bitmap {
    w: u32,
    h: u32,
    px: Vec<u8>,
}
impl Bitmap {
    // Uncompressed, little-endian CF_DIB. Rows are padded to a DWORD.
    fn decode(bytes: &[u8]) -> Option<Self> {
        let get = |i: usize| Some(i32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
        let (hdr, w, h) = (get(0)?, get(4)?, get(8)?);
        if ![40, 108, 124].contains(&hdr)
            || !(1..=16384).contains(&w)
            || !(1..=16384).contains(&h.unsigned_abs())
            || get(32)? != 0
            || bytes.get(12..14)? != [1, 0]
        {
            return None;
        }
        let bpp = match bytes.get(14..16)? {
            [24, 0] => 3,
            [32, 0] => 4,
            _ => return None,
        };
        let offset = match get(16)? {
            0 => hdr as usize,
            // BI_BITFIELDS stores the three channel masks after BITMAPINFOHEADER
            // or inside a larger V4/V5 header. Only accept standard BGRA order.
            3 if bpp == 4 && [get(40)?, get(44)?, get(48)?] == [0xff0000, 0xff00, 0xff] => {
                (hdr as usize).max(52)
            }
            _ => return None,
        };
        let (width, height) = (w as usize, h.unsigned_abs() as usize);
        let stride = (width * bpp + 3) & !3;
        let n = width * height * 4;
        if n > LIMIT {
            return None;
        }
        let data = bytes.get(offset..)?.get(..stride * height)?;
        let mut px = Vec::with_capacity(n);
        for y in 0..height {
            let start = stride * if h < 0 { y } else { height - 1 - y };
            for p in data[start..start + width * bpp].chunks_exact(bpp) {
                px.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        Some(Self {
            w: w as u32,
            h: h.unsigned_abs(),
            px,
        })
    }
    fn thumb(&self) -> Self {
        let k = self.w.max(self.h).div_ceil(256);
        let (w, h) = (self.w.div_ceil(k), self.h.div_ceil(k));
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * self.w + x) * k * 4) as usize;
                px.extend_from_slice(&self.px[i..i + 4]);
            }
        }
        Self { w, h, px }
    }
    fn draw(&self, g: &Gfx, r: R) {
        let k = (r.w / self.w as f32).min(r.h / self.h as f32);
        let (w, h) = (self.w as f32 * k, self.h as f32 * k);
        if let Some(img) = g.bitmap_wh(self.w, self.h, &self.px) {
            g.image_round(
                &img,
                R::new(r.x + (r.w - w) / 2., r.y + (r.h - h) / 2., w, h),
                4.,
            );
        }
    }
    unsafe fn png(&self) -> windows::core::Result<Vec<u8>> {
        let f: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        frame.Initialize(None)?;
        frame.SetSize(self.w, self.h)?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        if fmt != GUID_WICPixelFormat32bppBGRA {
            return Err(E_FAIL.into());
        }
        frame.WritePixels(self.h, self.w * 4, &self.px)?;
        frame.Commit()?;
        enc.Commit()?;
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        if stat.cbSize > (LIMIT + 1024 * 1024) as u64 {
            return Err(E_FAIL.into());
        }
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0; stat.cbSize as usize];
        let mut n = 0;
        stream
            .Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut n))
            .ok()?;
        if n as usize != bytes.len() {
            return Err(E_FAIL.into());
        }
        Ok(bytes)
    }
}
struct Picture {
    thumb: Bitmap,
    png: Vec<u8>,
    label: String,
}
fn read(seq: u32) -> Option<Picture> {
    let bytes = unsafe {
        for attempt in 0..6 {
            if OpenClipboard(None).is_ok() {
                break;
            }
            if attempt == 5 {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let data = (|| {
            if GetClipboardSequenceNumber() != seq || tasks::clip_barred() {
                return None;
            }
            let h = HGLOBAL(GetClipboardData(CF_DIB.0 as u32).ok()?.0);
            let n = GlobalSize(h);
            if !(40..=LIMIT + 124).contains(&n) {
                return None;
            }
            let p = GlobalLock(h).cast::<u8>();
            if p.is_null() {
                return None;
            }
            let data = std::slice::from_raw_parts(p, n).to_vec();
            let _ = GlobalUnlock(h);
            Some(data)
        })();
        let _ = CloseClipboard();
        data?
    };
    let bitmap = Bitmap::decode(&bytes)?;
    drop(bytes);
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let png = bitmap.png();
        CoUninitialize();
        Some(Picture {
            thumb: bitmap.thumb(),
            png: png.ok()?,
            label: format!("{} × {}", bitmap.w, bitmap.h),
        })
    }
}
fn save(bytes: &[u8]) -> Option<String> {
    let dir = unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string();
        CoTaskMemFree(Some(p.0 as _));
        std::path::PathBuf::from(path.ok()?).join("DeskGlaze")
    };
    std::fs::create_dir_all(&dir).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let path = dir.join(format!("DeskGlaze-{stamp}.png"));
    let mut file = std::fs::File::create_new(&path).ok()?;
    if file.write_all(bytes).is_err() {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(path.to_string_lossy().into())
}
#[derive(Default)]
pub struct Offer {
    pending: Option<(u32, Receiver<Option<Picture>>)>,
    current: Option<Picture>,
    flight: Option<(Surface, POINT, Instant)>,
    until: Option<Instant>,
}
impl Offer {
    pub fn paint(&self, g: &Gfx, r: R) {
        if let Some(pic) = &self.current {
            pic.thumb
                .draw(g, R::new(r.x + 14., r.y + 5., 62., r.h - 10.));
            g.text(
                t!("island.shot"),
                R::new(r.x + 84., r.y + 3., r.w - 94., r.h * 0.52),
                12.,
                true,
                Al::L,
                rgba(0xFFFFFF, 1.),
            );
            g.text(
                &pic.label,
                R::new(r.x + 84., r.y + r.h * 0.50, r.w - 94., r.h * 0.43),
                11.,
                false,
                Al::L,
                rgba(0xFFFFFF, 0.72),
            );
        }
    }
}
impl App {
    pub fn offer_begin(&mut self) {
        if !self.cfg.isle_shots
            || self.island.is_none()
            || self.full
            || self.cfg.dnd
            || self.offer.pending.is_some()
        {
            return;
        }
        if unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32) }.is_err() {
            return;
        }
        let seq = unsafe { GetClipboardSequenceNumber() };
        let (tx, rx) = std::sync::mpsc::channel();
        if std::thread::Builder::new()
            .name("island image".into())
            .spawn(move || {
                let _ = tx.send(read(seq));
            })
            .is_ok()
        {
            self.offer.pending = Some((seq, rx));
            self.timer(TIMER, 25);
        }
    }
    pub fn offer_tick(&mut self) {
        if self.full || self.cfg.dnd || self.island.is_none() || !self.cfg.isle_shots {
            self.offer = Default::default();
            if self.island.as_ref().is_some_and(|i| i.offering()) {
                self.untimer(crate::app::T_FLASH);
                self.isle_flash_end();
            }
            self.untimer(TIMER);
            return;
        }
        if let Some((seq, rx)) = self.offer.pending.take() {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.offer.pending = Some((seq, rx));
                }
                _ if seq != unsafe { GetClipboardSequenceNumber() } => self.offer_begin(),
                Ok(Some(pic)) => {
                    let i = self.island.as_ref().unwrap();
                    if i.busy_for_offer() {
                        self.timer(TIMER, 100);
                        return;
                    }
                    self.offer.flight = None;
                    if self.fx_ok() {
                        let mut pt = POINT::default();
                        if let Ok(mut s) = Surface::bare(SURF_CLASS, false, self.scale) {
                            if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                                s.pass();
                                s.place(
                                    pt.x,
                                    pt.y,
                                    (100. * self.scale) as i32,
                                    (70. * self.scale) as i32,
                                );
                                s.draw(&self.g, |g| pic.thumb.draw(g, R::new(1., 1., 98., 68.)));
                                s.show(true);
                                self.offer.flight = Some((s, pt, Instant::now()));
                            }
                        }
                    }
                    self.offer.current = Some(pic);
                    self.offer.until = Some(Instant::now() + Duration::from_secs(5));
                    self.island_flash(Flash::Msg(
                        0xE722,
                        0x579EFF,
                        t!("island.shot").into(),
                        String::new(),
                        Some(Act::Isle(Do::Shot)),
                    ));
                }
                _ => {}
            }
        }
        if let Some((s, from, at)) = &mut self.offer.flight {
            let t = (at.elapsed().as_secs_f32() * self.cfg.rate() / 0.32).min(1.);
            let k = crate::motion::ease(t);
            let x = (self.screen.left + self.screen.right - s.w) / 2;
            let y = self.island.as_ref().map_or(self.screen.top, |i| i.surf.y);
            s.shift(
                from.x + ((x - from.x) as f32 * k) as i32,
                from.y + ((y - from.y) as f32 * k) as i32,
            );
            if t < 1. {
                self.timer(TIMER, 15);
                return;
            }
            self.offer.flight = None;
        }
        if let Some(until) = self.offer.until {
            if Instant::now() < until {
                self.timer(TIMER, 100);
                return;
            }
            self.offer.current = None;
            self.offer.until = None;
            if self.island.as_ref().is_some_and(|i| i.offering()) {
                self.untimer(crate::app::T_FLASH);
                self.isle_flash_end();
            }
        }
        if self.offer.pending.is_none() {
            self.untimer(TIMER)
        }
    }
    pub fn offer_save(&mut self, drag: bool) {
        let Some(pic) = self.offer.current.take() else {
            return;
        };
        self.offer.flight = None;
        self.offer.until = None;
        if self.offer.pending.is_none() {
            self.untimer(TIMER);
        }
        self.untimer(crate::app::T_FLASH);
        self.isle_flash_end();
        let Some(path) = save(&pic.png) else {
            return self.say(0xE783, 0xFF7040, t!("island.shot.fail"), "");
        };
        if drag {
            let hwnd = self.island.as_ref().map_or(0, |i| i.surf.hwnd.0 as isize);
            crate::drop::MINE.store(hwnd, std::sync::atomic::Ordering::Relaxed);
            tasks::drag_paths(std::slice::from_ref(&path), true);
            crate::drop::MINE.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        self.isle_drop(vec![path]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn top_down_bgra_bitfields() {
        let mut data = vec![0; 56];
        for (i, v) in [
            (0, 40_i32),
            (4, 1),
            (8, -1),
            (12, 1 | (32 << 16)),
            (16, 3),
            (40, 0xff0000),
            (44, 0xff00),
            (48, 0xff),
        ] {
            data[i..i + 4].copy_from_slice(&v.to_le_bytes());
        }
        data[52..].copy_from_slice(&[11, 33, 44, 0]);
        assert_eq!(Bitmap::decode(&data).unwrap().px, [11, 33, 44, 255]);
        data[48] = 0;
        assert!(Bitmap::decode(&data).is_none());
    }

    #[test]
    fn bitmap_bounds_orientation_and_png() {
        let mut data = vec![0; 48];
        data[0] = 40;
        data[4] = 1;
        data[8] = 2;
        data[12] = 1;
        data[14] = 24;
        data[40] = 255;
        data[46] = 255;
        let b = Bitmap::decode(&data).unwrap();
        assert_eq!(b.px, [0, 0, 255, 255, 255, 0, 0, 255]);
        assert!(Bitmap::decode(&data[..47]).is_none());
        data[16] = 1;
        assert!(Bitmap::decode(&data).is_none());
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let png = b.png();
            CoUninitialize();
            assert!(png.unwrap().starts_with(b"\x89PNG"));
        }
    }
}
