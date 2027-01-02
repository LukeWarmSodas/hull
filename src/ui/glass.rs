//! Frosted glass. Windows' compositor shows it: a window of its own under each see-through panel has it in the panel's shapes, and
//! Hull draws nothing for it. There are two kinds:
//!
//! - **Live**: what is behind the panel, blurred as it changes. Windows does that only while its "Transparency effects" are on and
//!   it is not saving energy; without those it gives one flat colour.
//! - **Wallpaper**: the desktop's picture, blurred once and kept small (`sys::wallpaper::blurred`). It lies still on the screen and
//!   a panel shows the part that is where it is. Nothing is worked out again while it shows, so it costs next to nothing, and it
//!   is there when Live cannot be.
//!
//! Until there is one, panels are plainly see-through (`draw::Canvas::ground`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Graphics::Effects::{IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl};
use windows::System::DispatcherQueueController;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionBrush, CompositionEffectSourceParameter, CompositionGraphicsDevice, CompositionRoundedRectangleGeometry, CompositionStretch, Compositor, ContainerVisual, ICompositionSurface, SpriteVisual,
};
use windows::Win32::Foundation::{E_INVALIDARG, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::CLSID_D2D1Saturation;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11DeviceContext, ID3D11Texture2D};
use windows::Win32::System::WinRT::Composition::{ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::Graphics::Direct2D::{GRAPHICS_EFFECT_PROPERTY_MAPPING, IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl};
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, HSTRING, Interface, PCWSTR, Result, h, implement};
use windows_numerics::{Vector2, Vector3};

use super::gdi;
use crate::sys::image::Image;
use crate::sys::wallpaper::Desktop;

/// What glass is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Live,
    Wallpaper,
}

/// The glass there should be: none unless it is asked for, and the wallpaper's where Windows blurs nothing. Pure.
fn kind(asked: bool, from_wallpaper: bool, blurs: bool) -> Option<Kind> {
    match (asked, from_wallpaper || !blurs) {
        (false, _) => None,
        (_, true) => Some(Kind::Wallpaper),
        _ => Some(Kind::Live),
    }
}

/// A see-through part of a window: a rounded rectangle, in pixels from the window's corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ground {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub r: f32,
}

/// Whether panels are blurred behind now. Drawing asks on every panel.
static ON: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// How much stronger the colours behind glass are made: a blur mixes them towards grey.
const VIVID: f32 = 1.45;

/// Direct2D's saturation effect, as the compositor wants it described: which effect, its one number, and what goes in.
/// (Learned from the `compose` crate of Smooth, see docs/THIRD-PARTY.md.)
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Vivid;

impl IGraphicsEffect_Impl for Vivid_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(HSTRING::new())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for Vivid_Impl {}

impl IGraphicsEffectD2D1Interop_Impl for Vivid_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(CLSID_D2D1Saturation)
    }
    fn GetNamedPropertyMapping(&self, _: &PCWSTR, _: *mut u32, _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> {
        Err(E_INVALIDARG.into())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(1)
    }
    fn GetProperty(&self, i: u32) -> Result<IPropertyValue> {
        if i == 0 { PropertyValue::CreateSingle(VIVID)?.cast() } else { Err(E_INVALIDARG.into()) }
    }
    fn GetSource(&self, _: u32) -> Result<IGraphicsEffectSource> {
        CompositionEffectSourceParameter::Create(h!("behind"))?.cast()
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
}

/// `behind`, its colours stronger.
fn vivid(c: &Compositor, behind: &CompositionBrush) -> Result<CompositionBrush> {
    let effect: IGraphicsEffect = Vivid.into();
    let brush = c.CreateEffectFactory(&effect)?.CreateBrush()?;
    brush.SetSourceParameter(h!("behind"), behind)?;
    brush.cast()
}

struct Shape {
    visual: SpriteVisual,
    geometry: CompositionRoundedRectangleGeometry,
    /// Glass from the wallpaper: the desktops of all screens, each where it is. What is outside the shape is cut off.
    world: Option<ContainerVisual>,
}

/// The window under one panel.
struct Pane {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    shapes: Vec<Shape>,
    drawn: Vec<Ground>,
    alpha: f32,
    /// Where on the screens the worlds were put for. None: not yet.
    at: Cell<Option<POINT>>,
}

impl Pane {
    /// Keeps the wallpaper in its shapes still while the pane moves over it.
    fn steady(&self) -> Result<()> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.hwnd, &mut r)? };
        let at = POINT { x: r.left, y: r.top };
        if self.at.get() == Some(at) {
            return Ok(());
        }
        for (s, g) in self.shapes.iter().zip(&self.drawn) {
            if let Some(w) = &s.world {
                let g = inner(g);
                w.SetOffset(Vector3 { x: -(at.x as f32 + g.x), y: -(at.y as f32 + g.y), z: 0.0 })?;
            }
        }
        self.at.set(Some(at));
        Ok(())
    }
}

/// A ground's glass: under the panel's border, not past it. Pure.
fn inner(g: &Ground) -> Ground {
    Ground { x: g.x + 0.5, y: g.y + 0.5, w: (g.w - 1.0).max(0.0), h: (g.h - 1.0).max(0.0), r: g.r }
}

struct Glass {
    compositor: Compositor,
    /// The one that shows, or is to show as soon as its pictures are there.
    kind: Option<Kind>,
    /// Live glass.
    brush: CompositionBrush,
    /// Each screen's desktop, out of focus. They stay while Live shows: the next time Windows saves energy they are there.
    desktops: Vec<(Desktop, CompositionBrush)>,
    /// The compositor needs it on its thread for as long as it lives.
    _queue: DispatcherQueueController,
    panes: HashMap<isize, Pane>,
}

thread_local! {
    static GLASS: RefCell<Option<Glass>> = const { RefCell::new(None) };
}

impl Glass {
    fn make() -> Result<Glass> {
        let how = DispatcherQueueOptions { dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_NONE };
        let queue = unsafe { CreateDispatcherQueueController(how)? };
        let compositor = Compositor::new()?;
        let behind: CompositionBrush = compositor.CreateHostBackdropBrush()?.cast()?;
        // The plain blur will do where Windows does not take the effect.
        let brush = vivid(&compositor, &behind).inspect_err(|e| crate::log!("glass: its colours stay as they are: {e}")).unwrap_or(behind);
        Ok(Glass { compositor, kind: None, brush, desktops: Vec::new(), _queue: queue, panes: HashMap::new() })
    }

    /// Whether there is something to show.
    fn ready(&self) -> bool {
        match self.kind {
            None => false,
            Some(Kind::Live) => true,
            Some(Kind::Wallpaper) => !self.desktops.is_empty(),
        }
    }

    /// Takes the pictures, and puts them where the old ones are.
    fn hang(&mut self, made: Vec<(Desktop, Image)>) -> Result<()> {
        // The device is only for handing them over: the compositor keeps its own. Hull draws without the graphics card, and so
        // does this.
        let mut device = None;
        let mut ctx = None;
        unsafe { D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))? };
        let (Some(device), Some(ctx)) = (device, ctx) else { return Err(E_INVALIDARG.into()) };
        let by = unsafe { self.compositor.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&device)? };
        self.desktops = made.into_iter().map(|(d, i)| Ok((d, picture(&self.compositor, &by, &ctx, &i)?))).collect::<Result<_>>()?;
        for p in self.panes.values() {
            for w in p.shapes.iter().filter_map(|s| s.world.as_ref()) {
                self.furnish(w)?;
            }
        }
        Ok(())
    }

    /// Every screen's desktop, where that screen is.
    fn furnish(&self, world: &ContainerVisual) -> Result<()> {
        let all = world.Children()?;
        all.RemoveAll()?;
        for (d, brush) in &self.desktops {
            let (s, r) = (self.compositor.CreateSpriteVisual()?, d.screen);
            s.SetBrush(brush)?;
            s.SetOffset(Vector3 { x: r.left as f32, y: r.top as f32, z: 0.0 })?;
            s.SetSize(Vector2 { x: (r.right - r.left) as f32, y: (r.bottom - r.top) as f32 })?;
            all.InsertAtTop(&s)?;
        }
        Ok(())
    }

    fn take_down(&mut self) {
        for (over, p) in self.panes.drain() {
            unsafe {
                let _ = RemoveWindowSubclass(HWND(over as *mut _), Some(followed), 1);
                let _ = DestroyWindow(p.hwnd);
            }
        }
    }

    fn pane(&self, over: HWND) -> Result<Pane> {
        let class = gdi::register_class("HullGlass", Some(proc_));
        let top = unsafe { GetWindowLongW(over, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0;
        // Clicks go through it: the parts of it beside the panel are over other programs.
        let hwnd = gdi::popup(class, WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WINDOW_EX_STYLE(top));
        let made = (|| {
            if self.kind == Some(Kind::Live) {
                let yes = BOOL(1);
                unsafe { DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &yes as *const _ as *const _, 4)? };
            }
            let target = unsafe { self.compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)? };
            let root = self.compositor.CreateContainerVisual()?;
            target.SetRoot(&root)?;
            Ok(Pane { hwnd, _target: target, root, shapes: Vec::new(), drawn: Vec::new(), alpha: 1.0, at: Cell::new(None) })
        })();
        unsafe {
            match &made {
                // The panel's own moves, and its coming to the front, are followed.
                Ok(_) => _ = SetWindowSubclass(over, Some(followed), 1, 0),
                Err(_) => _ = DestroyWindow(hwnd),
            }
        }
        made
    }

    fn shape(&self) -> Result<Shape> {
        let visual = self.compositor.CreateSpriteVisual()?;
        let world = if self.kind == Some(Kind::Wallpaper) {
            let w = self.compositor.CreateContainerVisual()?;
            self.furnish(&w)?;
            visual.Children()?.InsertAtTop(&w)?;
            Some(w)
        } else {
            visual.SetBrush(&self.brush)?;
            None
        };
        let geometry = self.compositor.CreateRoundedRectangleGeometry()?;
        visual.SetClip(&self.compositor.CreateGeometricClipWithGeometry(&geometry)?)?;
        Ok(Shape { visual, geometry, world })
    }

    fn follow(&mut self, over: HWND, grounds: &[Ground], alpha: f32) -> Result<()> {
        let key = over.0 as isize;
        if !self.panes.contains_key(&key) {
            if grounds.is_empty() {
                return Ok(());
            }
            let p = self.pane(over)?;
            self.panes.insert(key, p);
        }
        let Some(mut p) = self.panes.remove(&key) else { return Ok(()) };
        let done = self.fit(&mut p, grounds, alpha);
        place(p.hwnd, over);
        let done = done.and(p.steady());
        self.panes.insert(key, p);
        done
    }

    fn fit(&self, p: &mut Pane, grounds: &[Ground], alpha: f32) -> Result<()> {
        if (p.alpha - alpha).abs() > 0.001 {
            p.root.SetOpacity(alpha)?;
            p.alpha = alpha;
        }
        if p.drawn == grounds {
            return Ok(());
        }
        while p.shapes.len() < grounds.len() {
            let s = self.shape()?;
            p.root.Children()?.InsertAtTop(&s.visual)?;
            p.shapes.push(s);
        }
        while p.shapes.len() > grounds.len() {
            if let Some(s) = p.shapes.pop() {
                p.root.Children()?.Remove(&s.visual)?;
            }
        }
        for (s, g) in p.shapes.iter().zip(grounds) {
            let g = inner(g);
            let size = Vector2 { x: g.w, y: g.h };
            s.visual.SetOffset(Vector3 { x: g.x, y: g.y, z: 0.0 })?;
            s.visual.SetSize(size)?;
            s.geometry.SetSize(size)?;
            let r = g.r.min(g.w.min(g.h) / 2.0).max(0.0);
            s.geometry.SetCornerRadius(Vector2 { x: r, y: r })?;
        }
        p.drawn = grounds.to_vec();
        p.at.set(None);
        Ok(())
    }
}

/// A small picture, as a brush that fills what it is given.
fn picture(c: &Compositor, by: &CompositionGraphicsDevice, ctx: &ID3D11DeviceContext, i: &Image) -> Result<CompositionBrush> {
    let size = windows::Foundation::Size { Width: i.w as f32, Height: i.h as f32 };
    let surface = by.CreateDrawingSurface(size, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
    let inside: ICompositionDrawingSurfaceInterop = surface.cast()?;
    unsafe {
        let mut at = POINT::default();
        let texture: ID3D11Texture2D = inside.BeginDraw(None, &mut at)?;
        let (x, y) = (at.x as u32, at.y as u32);
        let there = D3D11_BOX { left: x, top: y, front: 0, right: x + i.w, bottom: y + i.h, back: 1 };
        ctx.UpdateSubresource(&texture, 0, Some(&there), i.px.as_ptr() as *const _, i.w * 4, 0);
        inside.EndDraw()?;
    }
    let brush = c.CreateSurfaceBrush()?;
    brush.SetSurface(&surface.cast::<ICompositionSurface>()?)?;
    brush.SetStretch(CompositionStretch::Fill)?;
    brush.cast()
}

/// Puts a pane where its panel is, right under it; away while the panel is.
fn place(pane: HWND, over: HWND) {
    unsafe {
        if !IsWindowVisible(over).as_bool() || IsIconic(over).as_bool() {
            if IsWindowVisible(pane).as_bool() {
                let _ = ShowWindow(pane, SW_HIDE);
            }
            return;
        }
        let mut r = RECT::default();
        if GetWindowRect(over, &mut r).is_ok() {
            let _ = SetWindowPos(pane, Some(over), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
        }
    }
}

/// A panel's picture was handed to Windows: the glass under it takes its shapes and its place.
pub fn follow(over: HWND, grounds: &[Ground], alpha: f32) {
    if !on() {
        return;
    }
    let _ = GLASS.try_with(|g| {
        // Moving a window can call back here.
        let Ok(mut g) = g.try_borrow_mut() else { return };
        let Some(glass) = g.as_mut() else { return };
        if let Err(e) = glass.follow(over, grounds, alpha) {
            crate::log!("glass: {e}");
        }
    });
}

/// The settings, or Windows' own, may ask for something else now. Returns whether panels have to be drawn again.
pub fn refresh(asked: bool, from_wallpaper: bool) -> bool {
    let blurs = crate::sys::status::transparency() || TRYING.load(Ordering::Relaxed);
    let want = kind(asked && !super::shots::active() && !super::film::on(), from_wallpaper, blurs);
    GLASS
        .try_with(|g| {
            let Ok(mut g) = g.try_borrow_mut() else { return false };
            // Made once: it costs little, and the thread can have only one of its queues.
            if want.is_some() && g.is_none() {
                *g = Glass::make().inspect_err(|e| crate::log!("glass: {e}")).ok();
            }
            let Some(g) = g.as_mut() else { return false };
            let other = std::mem::replace(&mut g.kind, want) != want;
            if want.is_none() {
                g.desktops.clear();
            }
            let on = g.ready();
            if other || !on {
                g.take_down();
            }
            ON.swap(on, Ordering::Relaxed) != on || on && other
        })
        .unwrap_or(false)
}

/// Whether the wallpaper's pictures are asked for, and the desktops they were last made of.
pub fn made_of() -> Option<Vec<Desktop>> {
    GLASS.try_with(|g| g.try_borrow().ok()?.as_ref().filter(|g| g.kind == Some(Kind::Wallpaper)).map(|g| g.desktops.iter().map(|d| d.0.clone()).collect())).ok().flatten()
}

/// The wallpaper's pictures are ready. What shows takes them at once; `refresh` says whether that is the first there is.
pub fn hang(made: Vec<(Desktop, Image)>) {
    let _ = GLASS.try_with(|g| {
        let Ok(mut g) = g.try_borrow_mut() else { return };
        if let Some(Err(e)) = g.as_mut().map(|g| g.hang(made)) {
            crate::log!("glass from the wallpaper: {e}");
        }
    });
}

/// `selftest glass`: made also where Windows would blur nothing (it is black there then).
pub static TRYING: AtomicBool = AtomicBool::new(false);

/// Which glass shows now (`selftest glass`).
pub fn shown() -> Option<Kind> {
    GLASS.with(|g| g.borrow().as_ref()?.kind).filter(|_| on())
}

/// How the glass under a panel stands: shown, at the panel's place, and right under it (`selftest glass`).
pub fn state(over: HWND) -> Option<(bool, bool, bool)> {
    let pane = GLASS.with(|g| g.borrow().as_ref()?.panes.get(&(over.0 as isize)).map(|p| p.hwnd))?;
    let (mut a, mut b) = (RECT::default(), RECT::default());
    unsafe {
        let _ = GetWindowRect(over, &mut a);
        let _ = GetWindowRect(pane, &mut b);
        Some((IsWindowVisible(pane).as_bool(), a == b, GetWindow(over, GW_HWNDNEXT).ok() == Some(pane)))
    }
}

/// Hears of a panel's moves that are not drawings: hidden, minimized, brought to the front.
unsafe extern "system" fn followed(over: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    let done = unsafe { DefSubclassProc(over, msg, w, l) };
    let key = over.0 as isize;
    match msg {
        WM_WINDOWPOSCHANGED | WM_SIZE => {
            let pane = GLASS.try_with(|g| g.try_borrow().ok().and_then(|g| g.as_ref()?.panes.get(&key).map(|p| p.hwnd))).ok().flatten();
            if let Some(pane) = pane {
                place(pane, over);
                let _ = GLASS.try_with(|g| g.try_borrow().ok().and_then(|g| g.as_ref()?.panes.get(&key).map(Pane::steady)));
            }
        }
        WM_NCDESTROY => unsafe {
            let _ = RemoveWindowSubclass(over, Some(followed), 1);
            let pane = GLASS.try_with(|g| g.try_borrow_mut().ok().and_then(|mut g| g.as_mut()?.panes.remove(&key))).ok().flatten();
            if let Some(p) = pane {
                let _ = DestroyWindow(p.hwnd);
            }
        },
        _ => {}
    }
    done
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE | WM_POINTERACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // It goes with its panel only.
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wallpaper_stands_in_where_windows_blurs_nothing() {
        assert_eq!(kind(true, false, true), Some(Kind::Live));
        assert_eq!(kind(true, false, false), Some(Kind::Wallpaper), "saving energy, or no transparency");
        assert_eq!(kind(true, true, true), Some(Kind::Wallpaper), "chosen");
        for (w, b) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(kind(false, w, b), None);
        }
    }

    /// In windows of its own, outside all screens: the wallpaper lies still on the screens while a panel and its glass move.
    #[test]
    fn the_wallpaper_stays_where_it_is() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let Ok(mut glass) = Glass::make() else { return };
        glass.kind = Some(Kind::Wallpaper);
        let screens = [RECT { left: -32000, top: -32000, right: -31000, bottom: -31500 }, RECT { left: -31000, top: -32000, right: -30000, bottom: -31500 }];
        let hung = |d: &Desktop| (d.clone(), crate::sys::wallpaper::blurred(d));
        let desktops = crate::sys::wallpaper::desktops(&screens);
        assert_eq!(desktops.len(), 2);
        glass.hang(desktops.iter().map(hung).collect()).unwrap();
        assert!(glass.ready());
        let over = gdi::popup(gdi::register_class("HullGlassTest", Some(proc_)), WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
        let world = |g: &Glass| {
            let p = &g.panes[&(over.0 as isize)];
            let w = p.shapes[0].world.as_ref().unwrap();
            // Its place in the pane, and the pane's on the screen.
            let (o, s, mut r) = (w.Offset().unwrap(), p.shapes[0].visual.Offset().unwrap(), RECT::default());
            unsafe { GetWindowRect(p.hwnd, &mut r).unwrap() };
            (w.Children().unwrap().Count().unwrap(), o.x + s.x + r.left as f32, o.y + s.y + r.top as f32, r.left)
        };
        let ground = Ground { x: 10.0, y: 20.0, w: 200.0, h: 100.0, r: 8.0 };
        for (x, g) in [(-31900, ground), (-31100, ground), (-30700, Ground { x: 30.0, ..ground })] {
            unsafe { SetWindowPos(over, None, x, -31900, 300, 200, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW).unwrap() };
            glass.follow(over, &[g], 1.0).unwrap();
            assert_eq!(world(&glass), (2, 0.0, 0.0, x));
        }
        // One screen less, and the other kind.
        glass.hang(desktops[..1].iter().map(hung).collect()).unwrap();
        assert_eq!(world(&glass).0, 1);
        glass.take_down();
        glass.kind = Some(Kind::Live);
        glass.follow(over, &[ground], 1.0).unwrap();
        assert!(glass.panes[&(over.0 as isize)].shapes[0].world.is_none());
        glass.take_down();
        unsafe {
            let _ = DestroyWindow(over);
        }
    }
}
