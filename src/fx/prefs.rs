//! 设置窗口直接用自己的交换链，不经过外部窗口的取景线程、遮罩或窗口控制。
use super::*;

/// UI 设备由 Direct2D 共用。只在自己的 D3D 状态里绑定网格、纹理和目标，
/// 任何一步失败也必须在交还 UI 之前还原。
struct Restore<'a>(&'a ID3D11DeviceContext1, Option<ID3DDeviceContextState>);

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        unsafe { self.0.SwapDeviceContextState(self.1.as_ref(), None); }
    }
}

fn bind<'a>(ctx: &'a ID3D11DeviceContext1, state: &ID3DDeviceContextState) -> Restore<'a> {
    let mut old = None;
    unsafe { ctx.SwapDeviceContextState(state, Some(&mut old)); }
    Restore(ctx, old)
}

pub struct PrefsFlight {
    flight: Flight,
    ctx: ID3D11DeviceContext1,
    state: ID3DDeviceContextState,
    gpu: Gpu,
}

impl PrefsFlight {
    pub fn new(surf: &crate::gfx::Surface, spot: Spot, opening: bool) -> Result<Box<Self>> {
        let none = windows::core::Error::empty;
        let tex = surf.prefs_frame().ok_or_else(none)?;
        let b = Box4 { l: surf.x as f32, t: surf.y as f32, r: (surf.x + surf.w) as f32, b: (surf.y + surf.h) as f32 };
        let area = clip_area(flight_area(b, spot), screen()).ok_or_else(none)?;
        let dev = unsafe { tex.GetDevice()? };
        let ctx: ID3D11DeviceContext1 = unsafe { dev.GetImmediateContext()? }.cast()?;
        let mut state = None;
        unsafe {
            dev.cast::<ID3D11Device1>()?.CreateDeviceContextState(
                D3D11_1_CREATE_DEVICE_CONTEXT_STATE_SINGLETHREADED.0 as u32, &[dev.GetFeatureLevel()],
                D3D11_SDK_VERSION, &ID3D11Device::IID, None, Some(&mut state),
            )?;
        }
        let state = state.ok_or_else(none)?;
        let gpu = {
            let _restore = bind(&ctx, &state);
            Gpu::canvas(dev.clone(), ctx.cast()?, dev.cast()?, area, area, false)?
        };
        let mut cap = Cap::blank(surf.hwnd);
        cap.copy(&gpu, &tex, surf.w, surf.h)?;
        cap.size = (surf.w, surf.h);
        let flight = Flight::new(surf.hwnd, cap, b, spot, 0., opening);
        Ok(Box::new(Self { flight, ctx, state, gpu }))
    }

    pub fn reverse(&mut self) {
        let f = &mut self.flight;
        f.reverse(!f.back, f.pose());
    }

    pub fn step(&mut self) -> Result<bool> {
        self.flight.advance(Instant::now(), 1.);
        if self.flight.k >= 1. { return Ok(false); }
        self.paint()?;
        Ok(true)
    }

    pub fn start(mut self: Box<Self>, from: Option<&Self>) -> Result<Box<Self>> {
        if let Some(prev) = from { self.flight.reverse(true, prev.flight.pose()); }
        self.paint()?;
        self.gpu.show_top(None).map_err(PlaceErr::into_error)?;
        Ok(self)
    }

    fn paint(&mut self) -> Result<()> {
        let g = &self.gpu;
        let face = g.face.borrow();
        {
            let _restore = bind(&self.ctx, &self.state);
            unsafe {
                self.ctx.OMSetRenderTargets(Some(&[Some(face.rtv.clone())]), None);
                self.ctx.ClearRenderTargetView(&face.rtv, &[0.; 4]);
            }
            self.flight.lay(g)?;
            // UI 本身跟着刷新时钟走，绝不在这里再等一个刷新周期。
            unsafe { face.chain.Present(0, DXGI_PRESENT(0)).ok()?; }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::{Gfx, R, RENDER_GPU, Surface, rgba};

    #[test]
    #[ignore = "需要硬件显卡和窗口站，只创建隐藏窗口"]
    fn prefs_flight_keeps_its_frame_and_restores_the_ui_context() {
        unsafe {
            unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { DefWindowProcW(h, m, w, l) }
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(plain), lpszClassName: crate::GLASS_CLASS,
                hInstance: crate::GetModuleHandleW(None).unwrap().into(), ..Default::default()
            });
        }
        let g = Gfx::new(RENDER_GPU).unwrap();
        let mut s = Surface::swift(&g, w!("STATIC"), true, 1.).unwrap();
        s.as_settings("Settings").unwrap();
        assert!(s.direct());
        s.place(20, 20, 160, 120);
        assert!(s.draw_hidden(&g, 255, |g| g.fill(R::new(0., 0., 160., 120.), 0., rgba(0xff0000, 1.))));
        let spot = Spot { x: 200., y: 220., w: 32., side: 0, off: 0. };
        let mut f = PrefsFlight::new(&s, spot, false).unwrap();
        f.paint().unwrap();
        // 继续画 UI、更换交换链尺寸，原纹理不能被动画占用。
        s.place(20, 20, 180, 160);
        assert!(s.draw_hidden(&g, 255, |g| g.fill(R::new(0., 0., 180., 160.), 0., rgba(0x00ff00, 1.))));
        f.flight.k = 0.2;
        f.paint().unwrap();
        let before = f.flight.pose().0;
        f.reverse();
        assert!((f.flight.pose().0 - before).abs() < 0.0001);
        f.paint().unwrap();
        unsafe {
            let src = f.gpu.face.borrow().chain.GetBuffer::<ID3D11Texture2D>(1).unwrap();
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            let dst = staging(&f.gpu.dev, d, d.Width, d.Height).unwrap();
            f.ctx.CopyResource(&dst, &src);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            f.ctx.Map(&dst, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let pixel = (m.pData as *const u8).add(45 * m.RowPitch as usize + 60 * 4).cast::<[u8; 4]>().read();
            f.ctx.Unmap(&dst, 0);
            assert_eq!(pixel, [0, 0, 255, 255]);
        }
    }
}
