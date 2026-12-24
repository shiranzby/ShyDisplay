//! High-precision antialiased WinUI 3 Fluent 2 geometry and vector icons.
//! Native Win32 controls continue to own input, keyboard navigation, and focus.
use std::cell::{Cell, RefCell};
use windows::Win32::{
    Foundation::{COLORREF, RECT},
    Graphics::{Gdi::HDC, GdiPlus as gp},
};

struct Startup(usize);
impl Startup {
    unsafe fn new() -> Option<Self> {
        let mut token = 0;
        let input = gp::GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        if gp::GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == gp::Ok && token != 0 {
            Some(Self(token))
        } else {
            None
        }
    }
}
impl Drop for Startup {
    fn drop(&mut self) {
        unsafe { gp::GdiplusShutdown(self.0) }
    }
}
thread_local! {
    static STARTUP: RefCell<Option<Startup>> = const { RefCell::new(None) };
}

/// Release the runtime on its owning UI thread before Windows thread teardown.
pub fn shutdown() {
    STARTUP.with(|slot| drop(slot.borrow_mut().take()));
}

struct Resource<'a, T> {
    ptr: *mut T,
    delete: unsafe fn(*mut T) -> gp::Status,
    cleanup_failed: &'a Cell<bool>,
}
impl<'a, T> Resource<'a, T> {
    fn new(delete: unsafe fn(*mut T) -> gp::Status, cleanup_failed: &'a Cell<bool>) -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            delete,
            cleanup_failed,
        }
    }
}
impl<T> Drop for Resource<'_, T> {
    fn drop(&mut self) {
        if !self.ptr.is_null() && unsafe { (self.delete)(self.ptr) } != gp::Ok {
            self.cleanup_failed.set(true);
        }
    }
}

fn checked(status: gp::Status) -> Option<()> {
    (status == gp::Ok).then_some(())
}

fn argb(color: COLORREF) -> u32 {
    argb_alpha(color, 0xff)
}

fn argb_alpha(color: COLORREF, alpha: u8) -> u32 {
    ((alpha as u32) << 24)
        | ((color.0 & 0xff) << 16)
        | (color.0 & 0xff00)
        | ((color.0 >> 16) & 0xff)
}

unsafe fn delete_solid(brush: *mut gp::GpSolidFill) -> gp::Status {
    gp::GdipDeleteBrush(brush.cast())
}

unsafe fn with_graphics<F>(dc: HDC, draw: F) -> bool
where
    F: FnOnce(*mut gp::GpGraphics, &Cell<bool>) -> Option<()>,
{
    if dc.0.is_null() {
        return false;
    }
    STARTUP.with(|slot| {
        let mut startup = slot.borrow_mut();
        if startup.is_none() {
            *startup = Startup::new();
        }
        if startup.is_none() {
            return false;
        }
        let cleanup_failed = Cell::new(false);
        let drawn = (|| -> Option<()> {
            // Graphics created from an HDC retain the HDC clip and viewport;
            // never clear or replace the caller's excluded edit/client regions.
            let mut graphics = Resource::new(gp::GdipDeleteGraphics, &cleanup_failed);
            checked(gp::GdipCreateFromHDC(dc, &mut graphics.ptr))?;
            if graphics.ptr.is_null() {
                return None;
            }
            checked(gp::GdipSetPageUnit(graphics.ptr, gp::UnitPixel))?;
            checked(gp::GdipSetSmoothingMode(
                graphics.ptr,
                gp::SmoothingModeHighQuality,
            ))?;
            checked(gp::GdipSetPixelOffsetMode(
                graphics.ptr,
                gp::PixelOffsetModeHighQuality,
            ))?;
            draw(graphics.ptr, &cleanup_failed)
        })();
        drawn.is_some() && !cleanup_failed.get()
    })
}

unsafe fn add_rounded_rect_path(
    path: *mut gp::GpPath,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
) -> Option<()> {
    let r = radius.max(0.0).min(width / 2.0).min(height / 2.0);
    if r <= 0.05 {
        checked(gp::GdipAddPathRectangle(path, x, y, width, height))?;
        return Some(());
    }
    let d = r * 2.0;
    for (left, top, angle) in [
        (x, y, 180.0),
        (x + width - d, y, 270.0),
        (x + width - d, y + height - d, 0.0),
        (x, y + height - d, 90.0),
    ] {
        checked(gp::GdipAddPathArc(path, left, top, d, d, angle, 90.0))?;
    }
    checked(gp::GdipClosePathFigure(path))?;
    Some(())
}

unsafe fn make_pen<'a>(
    color: COLORREF,
    width: f32,
    round_caps: bool,
    cleanup_failed: &'a Cell<bool>,
) -> Option<Resource<'a, gp::GpPen>> {
    let mut pen = Resource::new(gp::GdipDeletePen, cleanup_failed);
    checked(gp::GdipCreatePen1(
        argb(color),
        width,
        gp::UnitPixel,
        &mut pen.ptr,
    ))?;
    if pen.ptr.is_null() {
        return None;
    }
    if round_caps {
        let _ = gp::GdipSetPenStartCap(pen.ptr, gp::LineCapRound);
        let _ = gp::GdipSetPenEndCap(pen.ptr, gp::LineCapRound);
        let _ = gp::GdipSetPenLineJoin(pen.ptr, gp::LineJoinRound);
    }
    Some(pen)
}

unsafe fn make_brush<'a>(
    color: COLORREF,
    alpha: u8,
    cleanup_failed: &'a Cell<bool>,
) -> Option<Resource<'a, gp::GpSolidFill>> {
    let mut brush = Resource::new(delete_solid, cleanup_failed);
    checked(gp::GdipCreateSolidFill(
        argb_alpha(color, alpha),
        &mut brush.ptr,
    ))?;
    if brush.ptr.is_null() {
        return None;
    }
    Some(brush)
}

/// Draw within an existing HDC and its clip region. Radius is a true radius in
/// device pixels. A one-pixel outline is inset by half a pixel on every side.
/// Returns false on an invalid extent or any GDI+ failure, allowing GDI fallback.
pub unsafe fn shape(
    dc: HDC,
    area: RECT,
    radius: f32,
    fill: Option<COLORREF>,
    border: Option<COLORREF>,
    ellipse: bool,
) -> bool {
    let width = i64::from(area.right) - i64::from(area.left);
    let height = i64::from(area.bottom) - i64::from(area.top);
    if dc.0.is_null() || width <= 0 || height <= 0 || !radius.is_finite() {
        return false;
    }
    if fill.is_none() && border.is_none() {
        return true;
    }
    let inset = if border.is_some() { 0.5 } else { 0.0 };
    let (x, y) = (area.left as f32 + inset, area.top as f32 + inset);
    let (width, height) = (width as f32 - 2.0 * inset, height as f32 - 2.0 * inset);
    if width <= 0.0 || height <= 0.0 {
        return false;
    }
    with_graphics(dc, |g, cf| {
        let brush = match fill {
            Some(color) => Some(make_brush(color, 0xff, cf)?),
            None => None,
        };
        let pen = match border {
            Some(color) => Some(make_pen(color, 1.0, false, cf)?),
            None => None,
        };
        if ellipse {
            if let Some(brush) = brush.as_ref() {
                checked(gp::GdipFillEllipse(
                    g,
                    brush.ptr.cast(),
                    x,
                    y,
                    width,
                    height,
                ))?;
            }
            if let Some(pen) = pen.as_ref() {
                checked(gp::GdipDrawEllipse(g, pen.ptr, x, y, width, height))?;
            }
        } else {
            let mut path = Resource::new(gp::GdipDeletePath, cf);
            checked(gp::GdipCreatePath(gp::FillModeWinding, &mut path.ptr))?;
            if path.ptr.is_null() {
                return None;
            }
            add_rounded_rect_path(path.ptr, x, y, width, height, radius)?;
            if let Some(brush) = brush.as_ref() {
                checked(gp::GdipFillPath(g, brush.ptr.cast(), path.ptr))?;
            }
            if let Some(pen) = pen.as_ref() {
                checked(gp::GdipDrawPath(g, pen.ptr, path.ptr))?;
            }
        }
        Some(())
    })
}

/// Draw a rounded rectangle with explicit per-channel alpha (0..=255) for
/// premultiplied DWM glass / Mica / Acrylic surfaces.
pub unsafe fn shape_alpha(
    dc: HDC,
    area: RECT,
    radius: f32,
    fill: Option<(COLORREF, u8)>,
    border: Option<(COLORREF, u8)>,
) -> bool {
    let width = i64::from(area.right) - i64::from(area.left);
    let height = i64::from(area.bottom) - i64::from(area.top);
    if dc.0.is_null() || width <= 0 || height <= 0 || !radius.is_finite() {
        return false;
    }
    if fill.is_none() && border.is_none() {
        return true;
    }
    let inset = if border.is_some() { 0.5 } else { 0.0 };
    let (x, y) = (area.left as f32 + inset, area.top as f32 + inset);
    let (width, height) = (width as f32 - 2.0 * inset, height as f32 - 2.0 * inset);
    if width <= 0.0 || height <= 0.0 {
        return false;
    }
    with_graphics(dc, |g, cf| {
        let brush = match fill {
            Some((color, alpha)) => Some(make_brush(color, alpha, cf)?),
            None => None,
        };
        let pen = match border {
            Some((color, alpha)) => {
                let mut p = Resource::new(gp::GdipDeletePen, cf);
                checked(gp::GdipCreatePen1(
                    argb_alpha(color, alpha),
                    1.0,
                    gp::UnitPixel,
                    &mut p.ptr,
                ))?;
                if p.ptr.is_null() {
                    return None;
                }
                Some(p)
            }
            None => None,
        };
        let mut path = Resource::new(gp::GdipDeletePath, cf);
        checked(gp::GdipCreatePath(gp::FillModeWinding, &mut path.ptr))?;
        if path.ptr.is_null() {
            return None;
        }
        add_rounded_rect_path(path.ptr, x, y, width, height, radius)?;
        if let Some(brush) = brush.as_ref() {
            checked(gp::GdipFillPath(g, brush.ptr.cast(), path.ptr))?;
        }
        if let Some(pen) = pen.as_ref() {
            checked(gp::GdipDrawPath(g, pen.ptr, path.ptr))?;
        }
        Some(())
    })
}

/// Draw a premultiplied antialiased line (safe on DWM glass surfaces).
pub unsafe fn line_alpha(
    dc: HDC,
    start: (f32, f32),
    end: (f32, f32),
    color: COLORREF,
    alpha: u8,
    width: f32,
) -> bool {
    if dc.0.is_null() || width <= 0.0 {
        return false;
    }
    with_graphics(dc, |g, cf| {
        let mut pen = Resource::new(gp::GdipDeletePen, cf);
        checked(gp::GdipCreatePen1(
            argb_alpha(color, alpha),
            width,
            gp::UnitPixel,
            &mut pen.ptr,
        ))?;
        if pen.ptr.is_null() {
            return None;
        }
        checked(gp::GdipDrawLine(g, pen.ptr, start.0, start.1, end.0, end.1))?;
        Some(())
    })
}

/// Draw a WinUI 3 elevated rounded control surface with directional elevation
/// bevel (`ControlElevationBorderBrush`: subtle darker bottom edge in Light
/// mode, subtle brighter top light-catch edge in Dark mode).
pub unsafe fn elevated_rounded_rect(
    dc: HDC,
    area: RECT,
    radius: f32,
    fill: COLORREF,
    border: COLORREF,
    bevel: COLORREF,
    dark: bool,
) -> bool {
    let width = i64::from(area.right) - i64::from(area.left);
    let height = i64::from(area.bottom) - i64::from(area.top);
    if dc.0.is_null() || width <= 2 || height <= 2 || !radius.is_finite() {
        return false;
    }
    let (x, y) = (area.left as f32 + 0.5, area.top as f32 + 0.5);
    let (w, h) = (width as f32 - 1.0, height as f32 - 1.0);
    let r = radius.max(0.0).min(w / 2.0).min(h / 2.0);
    with_graphics(dc, |g, cf| {
        let mut path = Resource::new(gp::GdipDeletePath, cf);
        checked(gp::GdipCreatePath(gp::FillModeWinding, &mut path.ptr))?;
        if path.ptr.is_null() {
            return None;
        }
        add_rounded_rect_path(path.ptr, x, y, w, h, r)?;
        let brush = make_brush(fill, 0xff, cf)?;
        checked(gp::GdipFillPath(g, brush.ptr.cast(), path.ptr))?;
        let border_pen = make_pen(border, 1.0, false, cf)?;
        checked(gp::GdipDrawPath(g, border_pen.ptr, path.ptr))?;
        if bevel != border && w > r * 2.0 + 2.0 {
            let bevel_pen = make_pen(bevel, 1.0, false, cf)?;
            let bevel_y = if dark { y } else { y + h };
            let inset = (r * 0.72).max(1.0);
            checked(gp::GdipDrawLine(
                g,
                bevel_pen.ptr,
                x + inset,
                bevel_y,
                x + w - inset,
                bevel_y,
            ))?;
        }
        Some(())
    })
}

/// Draw a WinUI 3 `TextBox` frame: subtle rounded border plus the signature
/// bottom elevation hairline (1 px strong stroke at rest, 2 dp Accent bar on focus).
#[allow(clippy::too_many_arguments)]
pub unsafe fn textbox_frame(
    dc: HDC,
    area: RECT,
    radius: f32,
    fill: COLORREF,
    border: COLORREF,
    bottom_line: COLORREF,
    focused: bool,
    dpi: u32,
) -> bool {
    let width = i64::from(area.right) - i64::from(area.left);
    let height = i64::from(area.bottom) - i64::from(area.top);
    if dc.0.is_null() || width <= 3 || height <= 3 || !radius.is_finite() {
        return false;
    }
    let (x, y) = (area.left as f32 + 0.5, area.top as f32 + 0.5);
    let (w, h) = (width as f32 - 1.0, height as f32 - 1.0);
    let r = radius.max(0.0).min(w / 2.0).min(h / 2.0);
    with_graphics(dc, |g, cf| {
        let mut path = Resource::new(gp::GdipDeletePath, cf);
        checked(gp::GdipCreatePath(gp::FillModeWinding, &mut path.ptr))?;
        if path.ptr.is_null() {
            return None;
        }
        add_rounded_rect_path(path.ptr, x, y, w, h, r)?;
        let brush = make_brush(fill, 0xff, cf)?;
        checked(gp::GdipFillPath(g, brush.ptr.cast(), path.ptr))?;
        let border_pen = make_pen(border, 1.0, false, cf)?;
        checked(gp::GdipDrawPath(g, border_pen.ptr, path.ptr))?;

        let bar_h = if focused {
            ((2.0 * dpi as f32) / 96.0).round().clamp(2.0, 4.0)
        } else {
            ((1.0 * dpi as f32) / 96.0).round().clamp(1.0, 2.0)
        };
        let mut clip_path = Resource::new(gp::GdipDeletePath, cf);
        checked(gp::GdipCreatePath(gp::FillModeWinding, &mut clip_path.ptr))?;
        add_rounded_rect_path(
            clip_path.ptr,
            area.left as f32,
            area.top as f32,
            width as f32,
            height as f32,
            r,
        )?;
        let mut state = 0u32;
        checked(gp::GdipSaveGraphics(g, &mut state))?;
        let _ = gp::GdipSetClipPath(g, clip_path.ptr, gp::CombineModeIntersect);
        let accent_brush = make_brush(bottom_line, 0xff, cf)?;
        let _ = gp::GdipFillRectangle(
            g,
            accent_brush.ptr.cast(),
            area.left as f32,
            area.bottom as f32 - bar_h,
            width as f32,
            bar_h,
        );
        let _ = gp::GdipRestoreGraphics(g, state);
        Some(())
    })
}

/// Draw the WinUI 3 elevated content sheet (`LayerFillColorDefault`) inside the
/// Mica Base window shell, rounding ONLY the top-left corner and stroking the
/// top and left boundary hairlines cleanly.
pub unsafe fn rounded_top_left_layer(
    dc: HDC,
    area: RECT,
    radius: f32,
    fill: COLORREF,
    border: COLORREF,
) -> bool {
    rounded_top_left_layer_alpha(dc, area, radius, (fill, 0xff), (border, 0xff))
}

/// Draw the WinUI 3 elevated content sheet with explicit alpha so live DWM
/// Mica / Acrylic / Mica Alt shines through the right-hand content canvas.
pub unsafe fn rounded_top_left_layer_alpha(
    dc: HDC,
    area: RECT,
    radius: f32,
    fill: (COLORREF, u8),
    border: (COLORREF, u8),
) -> bool {
    let width = i64::from(area.right) - i64::from(area.left);
    let height = i64::from(area.bottom) - i64::from(area.top);
    if dc.0.is_null() || width <= 4 || height <= 4 || !radius.is_finite() {
        return false;
    }
    let (x, y) = (area.left as f32, area.top as f32);
    let (w, h) = (width as f32, height as f32);
    let r = radius.max(0.0).min(w / 2.0).min(h / 2.0);
    with_graphics(dc, |g, cf| {
        let mut fill_path = Resource::new(gp::GdipDeletePath, cf);
        checked(gp::GdipCreatePath(gp::FillModeWinding, &mut fill_path.ptr))?;
        if r > 0.5 {
            let d = r * 2.0;
            checked(gp::GdipAddPathArc(fill_path.ptr, x, y, d, d, 180.0, 90.0))?;
            checked(gp::GdipAddPathLine(fill_path.ptr, x + r, y, x + w, y))?;
            checked(gp::GdipAddPathLine(fill_path.ptr, x + w, y, x + w, y + h))?;
            checked(gp::GdipAddPathLine(fill_path.ptr, x + w, y + h, x, y + h))?;
            checked(gp::GdipAddPathLine(fill_path.ptr, x, y + h, x, y + r))?;
            checked(gp::GdipClosePathFigure(fill_path.ptr))?;
        } else {
            checked(gp::GdipAddPathRectangle(fill_path.ptr, x, y, w, h))?;
        }
        let brush = make_brush(fill.0, fill.1, cf)?;
        checked(gp::GdipFillPath(g, brush.ptr.cast(), fill_path.ptr))?;

        let mut stroke_path = Resource::new(gp::GdipDeletePath, cf);
        checked(gp::GdipCreatePath(
            gp::FillModeWinding,
            &mut stroke_path.ptr,
        ))?;
        let (sx, sy) = (x + 0.5, y + 0.5);
        if r > 0.5 {
            let d = r * 2.0;
            checked(gp::GdipAddPathLine(stroke_path.ptr, sx, y + h, sx, sy + r))?;
            checked(gp::GdipAddPathArc(
                stroke_path.ptr,
                sx,
                sy,
                d,
                d,
                180.0,
                90.0,
            ))?;
            checked(gp::GdipAddPathLine(stroke_path.ptr, sx + r, sy, x + w, sy))?;
        } else {
            checked(gp::GdipAddPathLine(stroke_path.ptr, sx, y + h, sx, sy))?;
            checked(gp::GdipAddPathLine(stroke_path.ptr, sx, sy, x + w, sy))?;
        }
        let mut pen = Resource::new(gp::GdipDeletePen, cf);
        checked(gp::GdipCreatePen1(
            argb_alpha(border.0, border.1),
            1.0,
            gp::UnitPixel,
            &mut pen.ptr,
        ))?;
        if pen.ptr.is_null() {
            return None;
        }
        checked(gp::GdipDrawPath(g, pen.ptr, stroke_path.ptr))?;
        Some(())
    })
}

/// Draw an antialiased circle centered at exact floating-point coordinates `(cx, cy)`.
/// Using the same `(cx, cy)` for outer rings and inner dots guarantees sub-pixel
/// concentricity across all DPI scales (96/120/144/168/192).
pub unsafe fn circle(
    dc: HDC,
    cx: f32,
    cy: f32,
    radius: f32,
    fill: Option<COLORREF>,
    border: Option<COLORREF>,
) -> bool {
    if dc.0.is_null() || !cx.is_finite() || !cy.is_finite() || !radius.is_finite() || radius <= 0.5
    {
        return false;
    }
    if fill.is_none() && border.is_none() {
        return true;
    }
    let inset = if border.is_some() { 0.5 } else { 0.0 };
    let r = radius - inset;
    if r <= 0.0 {
        return false;
    }
    let (x, y, d) = (cx - r, cy - r, r * 2.0);
    with_graphics(dc, |g, cf| {
        if let Some(color) = fill {
            let brush = make_brush(color, 0xff, cf)?;
            checked(gp::GdipFillEllipse(g, brush.ptr.cast(), x, y, d, d))?;
        }
        if let Some(color) = border {
            let pen = make_pen(color, 1.0, false, cf)?;
            checked(gp::GdipDrawEllipse(g, pen.ptr, x, y, d, d))?;
        }
        Some(())
    })
}

/// Draw a crisp antialiased WinUI 3 checkmark inside `area`.
pub unsafe fn checkmark(dc: HDC, area: RECT, color: COLORREF, dpi: u32) -> bool {
    let w = (area.right - area.left) as f32;
    let h = (area.bottom - area.top) as f32;
    if dc.0.is_null() || w < 6.0 || h < 6.0 {
        return false;
    }
    let size = w.min(h);
    let ox = area.left as f32 + (w - size) * 0.5;
    let oy = area.top as f32 + (h - size) * 0.5;
    let stroke = ((1.6 * dpi as f32) / 96.0).clamp(1.4, 3.0);
    with_graphics(dc, |g, cf| {
        let mut path = Resource::new(gp::GdipDeletePath, cf);
        checked(gp::GdipCreatePath(gp::FillModeWinding, &mut path.ptr))?;
        let x1 = ox + size * 0.22;
        let y1 = oy + size * 0.52;
        let x2 = ox + size * 0.43;
        let y2 = oy + size * 0.72;
        let x3 = ox + size * 0.78;
        let y3 = oy + size * 0.30;
        checked(gp::GdipAddPathLine(path.ptr, x1, y1, x2, y2))?;
        checked(gp::GdipAddPathLine(path.ptr, x2, y2, x3, y3))?;
        let pen = make_pen(color, stroke, true, cf)?;
        checked(gp::GdipDrawPath(g, pen.ptr, path.ptr))?;
        Some(())
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluentIcon {
    BrandMonitor,
    CaptionMinimize,
    CaptionMaximize,
    CaptionRestore,
    CaptionClose,
    NavOverview,
    Display,
    Keyboard,
    Automation,
    Settings,
    PictureSliders,
    SparkleSensor,
    Moon,
    Sun,
    Power,
    DesktopMouse,
    Timer,
    RestoreHistory,
    Palette,
    Network,
    Startup,
    Import,
    Shield,
    Link,
    MonitorControlsChevron,
    BackArrow,
}

unsafe fn draw_crescent(
    g: *mut gp::GpGraphics,
    cx: f32,
    cy: f32,
    size: f32,
    pen: *mut gp::GpPen,
    cf: &Cell<bool>,
) -> Option<()> {
    let r1 = size * 0.41;
    let offset = r1 * 0.46;
    let r2 = r1 * 0.82;
    let dist = offset * std::f32::consts::SQRT_2;
    let alpha = ((r1 * r1 + dist * dist - r2 * r2) / (2.0 * r1 * dist))
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees();
    let beta = ((r2 * r2 + dist * dist - r1 * r1) / (2.0 * r2 * dist))
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees();
    let theta = -45.0_f32;
    let mut path = Resource::new(gp::GdipDeletePath, cf);
    checked(gp::GdipCreatePath(gp::FillModeWinding, &mut path.ptr))?;
    checked(gp::GdipAddPathArc(
        path.ptr,
        cx - r1,
        cy - r1,
        r1 * 2.0,
        r1 * 2.0,
        theta + alpha,
        360.0 - 2.0 * alpha,
    ))?;
    checked(gp::GdipAddPathArc(
        path.ptr,
        cx + offset - r2,
        cy - offset - r2,
        r2 * 2.0,
        r2 * 2.0,
        135.0 + beta,
        -2.0 * beta,
    ))?;
    checked(gp::GdipClosePathFigure(path.ptr))?;
    checked(gp::GdipDrawPath(g, pen, path.ptr))?;
    Some(())
}

unsafe fn draw_sun(
    g: *mut gp::GpGraphics,
    cx: f32,
    cy: f32,
    size: f32,
    pen: *mut gp::GpPen,
) -> Option<()> {
    let core_r = size * 0.21;
    checked(gp::GdipDrawEllipse(
        g,
        pen,
        cx - core_r,
        cy - core_r,
        core_r * 2.0,
        core_r * 2.0,
    ))?;
    let inner_r = size * 0.34;
    let outer_r = size * 0.45;
    for step in 0..8 {
        let angle = (step as f32) * std::f32::consts::FRAC_PI_4;
        let (sin, cos) = angle.sin_cos();
        checked(gp::GdipDrawLine(
            g,
            pen,
            cx + cos * inner_r,
            cy + sin * inner_r,
            cx + cos * outer_r,
            cy + sin * outer_r,
        ))?;
    }
    Some(())
}

/// Draw a silky antialiased Fluent 2 vector icon centered at `(cx, cy)` inside
/// a `size x size` pixel box. Zero raw GDI jagged strokes or aliased arcs.
pub unsafe fn fluent_icon(
    dc: HDC,
    kind: FluentIcon,
    cx: f32,
    cy: f32,
    size: f32,
    color: COLORREF,
    accent: Option<COLORREF>,
) -> bool {
    if dc.0.is_null() || !cx.is_finite() || !cy.is_finite() || !size.is_finite() || size < 6.0 {
        return false;
    }
    let unit = size / 16.0;
    let ox = cx - size * 0.5;
    let oy = cy - size * 0.5;
    let px = |u: f32| ox + u * unit;
    let py = |v: f32| oy + v * unit;
    let stroke = match kind {
        FluentIcon::CaptionMinimize
        | FluentIcon::CaptionMaximize
        | FluentIcon::CaptionRestore
        | FluentIcon::CaptionClose => (size * 0.088).clamp(1.05, 2.0),
        _ => (size * 0.086).clamp(1.25, 2.5),
    };

    with_graphics(dc, |g, cf| {
        let pen = make_pen(color, stroke, true, cf)?;
        let brush = make_brush(color, 0xff, cf)?;
        match kind {
            FluentIcon::BrandMonitor => {
                // Sleek rounded dark-slate/accent squircle monitor mark.
                let accent_c = accent.unwrap_or(color);
                let accent_brush = make_brush(accent_c, 0xff, cf)?;
                let mut bezel = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut bezel.ptr))?;
                add_rounded_rect_path(
                    bezel.ptr,
                    px(1.2),
                    py(1.8),
                    13.6 * unit,
                    9.6 * unit,
                    2.2 * unit,
                )?;
                let tint = make_brush(accent_c, 0x26, cf)?;
                checked(gp::GdipFillPath(g, tint.ptr.cast(), bezel.ptr))?;
                let bezel_pen = make_pen(color, (stroke * 1.05).clamp(1.3, 2.6), true, cf)?;
                checked(gp::GdipDrawPath(g, bezel_pen.ptr, bezel.ptr))?;
                // Subtle accent power indicator inside lower bezel
                let mut pill = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut pill.ptr))?;
                add_rounded_rect_path(
                    pill.ptr,
                    px(5.2),
                    py(5.8),
                    5.6 * unit,
                    1.8 * unit,
                    0.9 * unit,
                )?;
                checked(gp::GdipFillPath(g, accent_brush.ptr.cast(), pill.ptr))?;
                // Stand stem & base
                checked(gp::GdipDrawLine(
                    g,
                    bezel_pen.ptr,
                    px(8.0),
                    py(11.6),
                    px(8.0),
                    py(14.1),
                ))?;
                checked(gp::GdipDrawLine(
                    g,
                    bezel_pen.ptr,
                    px(5.0),
                    py(14.3),
                    px(11.0),
                    py(14.3),
                ))?;
            }
            FluentIcon::CaptionMinimize => {
                checked(gp::GdipDrawLine(g, pen.ptr, px(3.0), cy, px(13.0), cy))?;
            }
            FluentIcon::CaptionMaximize => {
                let mut path = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut path.ptr))?;
                add_rounded_rect_path(
                    path.ptr,
                    px(3.2),
                    py(3.2),
                    9.6 * unit,
                    9.6 * unit,
                    1.6 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, path.ptr))?;
            }
            FluentIcon::CaptionRestore => {
                // Front rounded square
                let mut front = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut front.ptr))?;
                add_rounded_rect_path(
                    front.ptr,
                    px(2.8),
                    py(4.8),
                    8.2 * unit,
                    8.2 * unit,
                    1.4 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, front.ptr))?;
                // Back tucked upper-right contour
                let mut back = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut back.ptr))?;
                checked(gp::GdipAddPathLine(
                    back.ptr,
                    px(5.2),
                    py(4.4),
                    px(5.2),
                    py(3.4),
                ))?;
                checked(gp::GdipAddPathArc(
                    back.ptr,
                    px(5.2),
                    py(2.6),
                    2.6 * unit,
                    2.6 * unit,
                    180.0,
                    90.0,
                ))?;
                checked(gp::GdipAddPathLine(
                    back.ptr,
                    px(6.5),
                    py(2.6),
                    px(11.7),
                    py(2.6),
                ))?;
                checked(gp::GdipAddPathArc(
                    back.ptr,
                    px(10.6),
                    py(2.6),
                    2.6 * unit,
                    2.6 * unit,
                    270.0,
                    90.0,
                ))?;
                checked(gp::GdipAddPathLine(
                    back.ptr,
                    px(13.2),
                    py(3.9),
                    px(13.2),
                    py(9.5),
                ))?;
                checked(gp::GdipAddPathArc(
                    back.ptr,
                    px(10.6),
                    py(8.4),
                    2.6 * unit,
                    2.6 * unit,
                    0.0,
                    90.0,
                ))?;
                checked(gp::GdipDrawPath(g, pen.ptr, back.ptr))?;
            }
            FluentIcon::CaptionClose => {
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(3.5),
                    py(3.5),
                    px(12.5),
                    py(12.5),
                ))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(12.5),
                    py(3.5),
                    px(3.5),
                    py(12.5),
                ))?;
            }
            FluentIcon::NavOverview => {
                // 2x2 rounded Fluent dashboard grid
                for (tx, ty) in [(2.0, 2.0), (9.0, 2.0), (2.0, 9.0), (9.0, 9.0)] {
                    let mut tile = Resource::new(gp::GdipDeletePath, cf);
                    checked(gp::GdipCreatePath(gp::FillModeWinding, &mut tile.ptr))?;
                    add_rounded_rect_path(
                        tile.ptr,
                        px(tx),
                        py(ty),
                        5.0 * unit,
                        5.0 * unit,
                        1.3 * unit,
                    )?;
                    checked(gp::GdipDrawPath(g, pen.ptr, tile.ptr))?;
                }
            }
            FluentIcon::Display => {
                let mut frame = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut frame.ptr))?;
                add_rounded_rect_path(
                    frame.ptr,
                    px(1.5),
                    py(2.0),
                    13.0 * unit,
                    9.2 * unit,
                    1.8 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, frame.ptr))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(8.0),
                    py(11.3),
                    px(8.0),
                    py(13.8),
                ))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(5.0),
                    py(14.0),
                    px(11.0),
                    py(14.0),
                ))?;
            }
            FluentIcon::Keyboard => {
                let mut frame = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut frame.ptr))?;
                add_rounded_rect_path(
                    frame.ptr,
                    px(1.2),
                    py(3.2),
                    13.6 * unit,
                    9.6 * unit,
                    2.0 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, frame.ptr))?;
                let dot_r = (0.72 * unit).max(0.8);
                for ky in [5.8, 8.2] {
                    for kx in [4.0, 6.65, 9.35, 12.0] {
                        checked(gp::GdipFillEllipse(
                            g,
                            brush.ptr.cast(),
                            px(kx) - dot_r,
                            py(ky) - dot_r,
                            dot_r * 2.0,
                            dot_r * 2.0,
                        ))?;
                    }
                }
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(5.0),
                    py(10.5),
                    px(11.0),
                    py(10.5),
                ))?;
            }
            FluentIcon::Automation => {
                let r = 6.0 * unit;
                checked(gp::GdipDrawEllipse(
                    g,
                    pen.ptr,
                    cx - r,
                    cy - r,
                    r * 2.0,
                    r * 2.0,
                ))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, py(4.6), cx, cy))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, cy, px(11.0), py(9.6)))?;
            }
            FluentIcon::Settings => {
                // Continuous 6-tooth Windows 11 Segoe Fluent gear contour + concentric hub.
                let r_root = 5.05 * unit;
                let r_tip = 7.00 * unit;
                let r_hub = 2.25 * unit;
                let gear_pen = make_pen(color, (size * 0.076).clamp(1.15, 2.4), true, cf)?;
                let mut gear = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut gear.ptr))?;
                let steps = 120usize;
                let mut prev: Option<(f32, f32)> = None;
                for i in 0..steps {
                    let ang = (std::f32::consts::TAU * i as f32 / steps as f32)
                        - std::f32::consts::FRAC_PI_2;
                    let sector =
                        ((ang + std::f32::consts::FRAC_PI_2) / std::f32::consts::FRAC_PI_3 + 0.5)
                            .rem_euclid(1.0)
                            - 0.5;
                    let a = sector.abs();
                    let t = if a <= 0.13 {
                        1.0
                    } else if a >= 0.30 {
                        0.0
                    } else {
                        let u = (a - 0.13) / (0.30 - 0.13);
                        1.0 - u * u * (3.0 - 2.0 * u)
                    };
                    let r = r_root + (r_tip - r_root) * t;
                    let pt = (cx + ang.cos() * r, cy + ang.sin() * r);
                    if let Some((x0, y0)) = prev {
                        checked(gp::GdipAddPathLine(gear.ptr, x0, y0, pt.0, pt.1))?;
                    }
                    prev = Some(pt);
                }
                checked(gp::GdipClosePathFigure(gear.ptr))?;
                checked(gp::GdipDrawPath(g, gear_pen.ptr, gear.ptr))?;
                checked(gp::GdipDrawEllipse(
                    g,
                    gear_pen.ptr,
                    cx - r_hub,
                    cy - r_hub,
                    r_hub * 2.0,
                    r_hub * 2.0,
                ))?;
            }
            FluentIcon::PictureSliders => {
                for (row_y, knob_x) in [(4.0, 5.5), (8.0, 10.8), (12.0, 6.8)] {
                    let kr = 1.55 * unit;
                    if knob_x - 1.9 > 2.0 {
                        checked(gp::GdipDrawLine(
                            g,
                            pen.ptr,
                            px(2.0),
                            py(row_y),
                            px(knob_x) - kr,
                            py(row_y),
                        ))?;
                    }
                    if knob_x + 1.9 < 14.0 {
                        checked(gp::GdipDrawLine(
                            g,
                            pen.ptr,
                            px(knob_x) + kr,
                            py(row_y),
                            px(14.0),
                            py(row_y),
                        ))?;
                    }
                    checked(gp::GdipDrawEllipse(
                        g,
                        pen.ptr,
                        px(knob_x) - kr,
                        py(row_y) - kr,
                        kr * 2.0,
                        kr * 2.0,
                    ))?;
                }
            }
            FluentIcon::SparkleSensor => {
                // Fluent 4-point sparkle + small companion dot
                let mut star = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut star.ptr))?;
                let pts = [
                    (7.2, 2.0),
                    (8.8, 6.4),
                    (13.2, 8.0),
                    (8.8, 9.6),
                    (7.2, 14.0),
                    (5.6, 9.6),
                    (1.2, 8.0),
                    (5.6, 6.4),
                ];
                for pair in pts.windows(2) {
                    checked(gp::GdipAddPathLine(
                        star.ptr,
                        px(pair[0].0),
                        py(pair[0].1),
                        px(pair[1].0),
                        py(pair[1].1),
                    ))?;
                }
                checked(gp::GdipClosePathFigure(star.ptr))?;
                checked(gp::GdipDrawPath(g, pen.ptr, star.ptr))?;
                let sr = 1.2 * unit;
                checked(gp::GdipFillEllipse(
                    g,
                    brush.ptr.cast(),
                    px(13.0) - sr,
                    py(3.2) - sr,
                    sr * 2.0,
                    sr * 2.0,
                ))?;
            }
            FluentIcon::Moon => {
                draw_crescent(g, cx, cy, size, pen.ptr, cf)?;
            }
            FluentIcon::Sun => {
                draw_sun(g, cx, cy, size, pen.ptr)?;
            }
            FluentIcon::Power => {
                let r = 5.6 * unit;
                checked(gp::GdipDrawArc(
                    g,
                    pen.ptr,
                    cx - r,
                    cy - r + 0.5 * unit,
                    r * 2.0,
                    r * 2.0,
                    -52.0,
                    284.0,
                ))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, py(1.8), cx, py(7.8)))?;
            }
            FluentIcon::DesktopMouse => {
                let mut body = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut body.ptr))?;
                add_rounded_rect_path(
                    body.ptr,
                    px(3.6),
                    py(1.6),
                    8.8 * unit,
                    12.8 * unit,
                    4.4 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, body.ptr))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, py(4.4), cx, py(7.0)))?;
            }
            FluentIcon::Timer => {
                let r = 5.4 * unit;
                let cy_off = cy + 1.0 * unit;
                checked(gp::GdipDrawEllipse(
                    g,
                    pen.ptr,
                    cx - r,
                    cy_off - r,
                    r * 2.0,
                    r * 2.0,
                ))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(6.0),
                    py(1.8),
                    px(10.0),
                    py(1.8),
                ))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, cy_off, cx, py(5.8)))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, cy_off, px(10.6), cy_off))?;
            }
            FluentIcon::RestoreHistory => {
                let r = 5.5 * unit;
                checked(gp::GdipDrawArc(
                    g,
                    pen.ptr,
                    cx - r,
                    cy - r,
                    r * 2.0,
                    r * 2.0,
                    -200.0,
                    290.0,
                ))?;
                // Arrowhead at top-left
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(2.4),
                    py(3.2),
                    px(2.8),
                    py(6.4),
                ))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(2.8),
                    py(6.4),
                    px(6.0),
                    py(5.8),
                ))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, py(5.2), cx, cy))?;
                checked(gp::GdipDrawLine(g, pen.ptr, cx, cy, px(10.5), py(9.4)))?;
            }
            FluentIcon::Palette => {
                // Overlapping Fluent theme swatches
                let mut back = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut back.ptr))?;
                add_rounded_rect_path(
                    back.ptr,
                    px(5.2),
                    py(2.0),
                    8.6 * unit,
                    8.6 * unit,
                    2.0 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, back.ptr))?;
                let mut front = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut front.ptr))?;
                add_rounded_rect_path(
                    front.ptr,
                    px(2.2),
                    py(5.4),
                    8.6 * unit,
                    8.6 * unit,
                    2.0 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, front.ptr))?;
            }
            FluentIcon::Network => {
                let dot_r = 1.4 * unit;
                checked(gp::GdipFillEllipse(
                    g,
                    brush.ptr.cast(),
                    cx - dot_r,
                    py(12.2) - dot_r,
                    dot_r * 2.0,
                    dot_r * 2.0,
                ))?;
                for r_u in [4.2_f32, 7.2_f32] {
                    let r = r_u * unit;
                    checked(gp::GdipDrawArc(
                        g,
                        pen.ptr,
                        cx - r,
                        py(12.2) - r,
                        r * 2.0,
                        r * 2.0,
                        -138.0,
                        96.0,
                    ))?;
                }
            }
            FluentIcon::Startup => {
                let mut frame = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut frame.ptr))?;
                add_rounded_rect_path(
                    frame.ptr,
                    px(1.8),
                    py(2.4),
                    12.4 * unit,
                    11.2 * unit,
                    2.0 * unit,
                )?;
                checked(gp::GdipDrawPath(g, pen.ptr, frame.ptr))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(2.0),
                    py(5.8),
                    px(14.0),
                    py(5.8),
                ))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(6.0),
                    py(9.8),
                    px(10.0),
                    py(9.8),
                ))?;
            }
            FluentIcon::Import => {
                // Downward arrow into open tray
                checked(gp::GdipDrawLine(g, pen.ptr, cx, py(2.0), cx, py(9.8)))?;
                checked(gp::GdipDrawLine(g, pen.ptr, px(5.2), py(7.2), cx, py(10.0)))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(10.8),
                    py(7.2),
                    cx,
                    py(10.0),
                ))?;
                let mut tray = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut tray.ptr))?;
                checked(gp::GdipAddPathLine(
                    tray.ptr,
                    px(2.4),
                    py(10.2),
                    px(2.4),
                    py(13.2),
                ))?;
                checked(gp::GdipAddPathLine(
                    tray.ptr,
                    px(2.4),
                    py(13.2),
                    px(13.6),
                    py(13.2),
                ))?;
                checked(gp::GdipAddPathLine(
                    tray.ptr,
                    px(13.6),
                    py(13.2),
                    px(13.6),
                    py(10.2),
                ))?;
                checked(gp::GdipDrawPath(g, pen.ptr, tray.ptr))?;
            }
            FluentIcon::Shield => {
                let mut shield = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut shield.ptr))?;
                checked(gp::GdipAddPathLine(
                    shield.ptr,
                    cx,
                    py(1.8),
                    px(13.2),
                    py(3.8),
                ))?;
                checked(gp::GdipAddPathLine(
                    shield.ptr,
                    px(13.2),
                    py(3.8),
                    px(13.2),
                    py(7.8),
                ))?;
                checked(gp::GdipAddPathBezier(
                    shield.ptr,
                    px(13.2),
                    py(7.8),
                    px(13.2),
                    py(11.4),
                    px(10.5),
                    py(13.2),
                    cx,
                    py(14.3),
                ))?;
                checked(gp::GdipAddPathBezier(
                    shield.ptr,
                    cx,
                    py(14.3),
                    px(5.5),
                    py(13.2),
                    px(2.8),
                    py(11.4),
                    px(2.8),
                    py(7.8),
                ))?;
                checked(gp::GdipAddPathLine(
                    shield.ptr,
                    px(2.8),
                    py(7.8),
                    px(2.8),
                    py(3.8),
                ))?;
                checked(gp::GdipClosePathFigure(shield.ptr))?;
                checked(gp::GdipDrawPath(g, pen.ptr, shield.ptr))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(5.8),
                    py(8.2),
                    px(7.4),
                    py(9.8),
                ))?;
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(7.4),
                    py(9.8),
                    px(10.5),
                    py(6.4),
                ))?;
            }
            FluentIcon::Link => {
                // Two interlocking diagonal chain links
                let mut state = 0u32;
                checked(gp::GdipSaveGraphics(g, &mut state))?;
                let _ = gp::GdipTranslateWorldTransform(g, cx, cy, gp::MatrixOrderPrepend);
                let _ = gp::GdipRotateWorldTransform(g, -45.0, gp::MatrixOrderPrepend);
                let mut left = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut left.ptr))?;
                add_rounded_rect_path(
                    left.ptr,
                    -6.6 * unit,
                    -2.5 * unit,
                    6.8 * unit,
                    5.0 * unit,
                    2.5 * unit,
                )?;
                let _ = gp::GdipDrawPath(g, pen.ptr, left.ptr);
                let mut right = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut right.ptr))?;
                add_rounded_rect_path(
                    right.ptr,
                    -0.2 * unit,
                    -2.5 * unit,
                    6.8 * unit,
                    5.0 * unit,
                    2.5 * unit,
                )?;
                let _ = gp::GdipDrawPath(g, pen.ptr, right.ptr);
                let _ = gp::GdipRestoreGraphics(g, state);
            }
            FluentIcon::MonitorControlsChevron => {
                for (row_y, knob_x) in [(5.4_f32, 6.0_f32), (10.6_f32, 3.8_f32)] {
                    let kr = 1.45 * unit;
                    let left_end = px(knob_x) - kr;
                    if left_end > px(1.0) {
                        checked(gp::GdipDrawLine(
                            g,
                            pen.ptr,
                            px(1.0),
                            py(row_y),
                            left_end,
                            py(row_y),
                        ))?;
                    }
                    let right_start = px(knob_x) + kr;
                    if right_start < px(9.2) {
                        checked(gp::GdipDrawLine(
                            g,
                            pen.ptr,
                            right_start,
                            py(row_y),
                            px(9.2),
                            py(row_y),
                        ))?;
                    }
                    checked(gp::GdipDrawEllipse(
                        g,
                        pen.ptr,
                        px(knob_x) - kr,
                        py(row_y) - kr,
                        kr * 2.0,
                        kr * 2.0,
                    ))?;
                }
                let mut chevron = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut chevron.ptr))?;
                checked(gp::GdipAddPathLine(
                    chevron.ptr,
                    px(11.4),
                    py(4.8),
                    px(14.4),
                    py(8.0),
                ))?;
                checked(gp::GdipAddPathLine(
                    chevron.ptr,
                    px(14.4),
                    py(8.0),
                    px(11.4),
                    py(11.2),
                ))?;
                checked(gp::GdipDrawPath(g, pen.ptr, chevron.ptr))?;
            }
            FluentIcon::BackArrow => {
                checked(gp::GdipDrawLine(
                    g,
                    pen.ptr,
                    px(2.6),
                    py(8.0),
                    px(13.4),
                    py(8.0),
                ))?;
                let mut head = Resource::new(gp::GdipDeletePath, cf);
                checked(gp::GdipCreatePath(gp::FillModeWinding, &mut head.ptr))?;
                checked(gp::GdipAddPathLine(
                    head.ptr,
                    px(6.8),
                    py(3.8),
                    px(2.6),
                    py(8.0),
                ))?;
                checked(gp::GdipAddPathLine(
                    head.ptr,
                    px(2.6),
                    py(8.0),
                    px(6.8),
                    py(12.2),
                ))?;
                checked(gp::GdipDrawPath(g, pen.ptr, head.ptr))?;
            }
        }
        Some(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };

    #[test]
    fn concentric_circles_share_exact_pixel_centroid_across_dpis() {
        for dpi in [96_i32, 120, 144, 168, 192] {
            let scale = |dip: i32| ((dip as i64 * dpi as i64 + 48) / 96) as i32;
            let outer_r = scale(10).max(6);
            let inner_r = scale(5).max(3);
            let size = outer_r * 2 + 16;
            let cx = (size / 2) as f32;
            let cy = (size / 2) as f32;

            unsafe {
                let dc = CreateCompatibleDC(None);
                assert!(!dc.0.is_null());
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: size,
                        biHeight: -size,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let bmp =
                    CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).expect("dib");
                let prev = SelectObject(dc, bmp);
                let pixel_count = (size * size) as usize;
                let buf = std::slice::from_raw_parts_mut(bits.cast::<u32>(), pixel_count);
                buf.fill(0x00FF_FFFF); // white background

                assert!(circle(
                    dc,
                    cx,
                    cy,
                    outer_r as f32,
                    Some(COLORREF(0x00F8_F8F8)),
                    Some(COLORREF(0x0040_4040)),
                ));
                assert!(circle(
                    dc,
                    cx,
                    cy,
                    inner_r as f32,
                    Some(COLORREF(0x00FF_0000)), // pure blue in COLORREF (0x00BBGGRR)
                    None,
                ));

                let mut outer_sum = (0.0_f64, 0.0_f64, 0.0_f64);
                let mut inner_sum = (0.0_f64, 0.0_f64, 0.0_f64);
                for y in 0..size {
                    for x in 0..size {
                        let px = buf[(y * size + x) as usize];
                        let r = ((px >> 16) & 0xFF) as i32;
                        let g = ((px >> 8) & 0xFF) as i32;
                        let b = (px & 0xFF) as i32;
                        if b - r > 120 && b - g > 120 {
                            let w = (b - r) as f64;
                            inner_sum.0 += x as f64 * w;
                            inner_sum.1 += y as f64 * w;
                            inner_sum.2 += w;
                        } else if (r - g).abs() <= 4 && (g - b).abs() <= 4 && r < 220 {
                            let w = (255 - r) as f64;
                            outer_sum.0 += x as f64 * w;
                            outer_sum.1 += y as f64 * w;
                            outer_sum.2 += w;
                        }
                    }
                }
                SelectObject(dc, prev);
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(dc);

                assert!(outer_sum.2 > 10.0, "dpi={dpi} outer ring missing");
                assert!(inner_sum.2 > 10.0, "dpi={dpi} inner dot missing");
                let outer_cx = outer_sum.0 / outer_sum.2;
                let outer_cy = outer_sum.1 / outer_sum.2;
                let inner_cx = inner_sum.0 / inner_sum.2;
                let inner_cy = inner_sum.1 / inner_sum.2;
                assert!(
                    (outer_cx - inner_cx).abs() < 0.25 && (outer_cy - inner_cy).abs() < 0.25,
                    "dpi={dpi}: outer=({outer_cx:.2},{outer_cy:.2}) != inner=({inner_cx:.2},{inner_cy:.2})"
                );
            }
        }
    }

    #[test]
    fn all_fluent_vector_icons_and_winui3_primitives_render_cleanly() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            assert!(!dc.0.is_null());
            let size = 48_i32;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size,
                    biHeight: -size,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).expect("dib");
            let prev = SelectObject(dc, bmp);
            let buf = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (size * size) as usize);

            let icons = [
                FluentIcon::BrandMonitor,
                FluentIcon::CaptionMinimize,
                FluentIcon::CaptionMaximize,
                FluentIcon::CaptionRestore,
                FluentIcon::CaptionClose,
                FluentIcon::NavOverview,
                FluentIcon::Display,
                FluentIcon::Keyboard,
                FluentIcon::Automation,
                FluentIcon::Settings,
                FluentIcon::PictureSliders,
                FluentIcon::SparkleSensor,
                FluentIcon::Moon,
                FluentIcon::Sun,
                FluentIcon::Power,
                FluentIcon::DesktopMouse,
                FluentIcon::Timer,
                FluentIcon::RestoreHistory,
                FluentIcon::Palette,
                FluentIcon::Network,
                FluentIcon::Startup,
                FluentIcon::Import,
                FluentIcon::Shield,
                FluentIcon::Link,
                FluentIcon::MonitorControlsChevron,
                FluentIcon::BackArrow,
            ];
            for icon in icons {
                buf.fill(0x00FF_FFFF);
                assert!(
                    fluent_icon(
                        dc,
                        icon,
                        24.0,
                        24.0,
                        20.0,
                        COLORREF(0x001B_1B1B),
                        Some(COLORREF(0x00C0_6700))
                    ),
                    "icon {icon:?} failed"
                );
                let ink_pixels = buf
                    .iter()
                    .filter(|&&px| (px & 0x00FF_FFFF) != 0x00FF_FFFF)
                    .count();
                assert!(
                    ink_pixels >= 12,
                    "icon {icon:?} drew too few pixels: {ink_pixels}"
                );
            }

            let box_rect = RECT {
                left: 4,
                top: 8,
                right: 44,
                bottom: 40,
            };
            assert!(elevated_rounded_rect(
                dc,
                box_rect,
                5.0,
                COLORREF(0x00FF_FFFF),
                COLORREF(0x00DF_DFDF),
                COLORREF(0x00C6_C6C6),
                false,
            ));
            assert!(textbox_frame(
                dc,
                box_rect,
                5.0,
                COLORREF(0x00FF_FFFF),
                COLORREF(0x00DF_DFDF),
                COLORREF(0x00C0_6700),
                true,
                144,
            ));
            assert!(rounded_top_left_layer(
                dc,
                box_rect,
                8.0,
                COLORREF(0x00F9_F9F9),
                COLORREF(0x00E5_E5E5),
            ));
            assert!(checkmark(dc, box_rect, COLORREF(0x00FF_FFFF), 144));

            SelectObject(dc, prev);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
        }
    }

    #[test]
    fn settings_gear_renders_open_hub_across_sizes() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            assert!(!dc.0.is_null());
            let canvas = 48_i32;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: canvas,
                    biHeight: -canvas,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).expect("dib");
            let prev = SelectObject(dc, bmp);
            let buf =
                std::slice::from_raw_parts_mut(bits.cast::<u32>(), (canvas * canvas) as usize);
            let center = canvas / 2;

            for icon_size in [14.0_f32, 16.0, 20.0, 24.0, 32.0] {
                buf.fill(0x00FF_FFFF);
                assert!(
                    fluent_icon(
                        dc,
                        FluentIcon::Settings,
                        center as f32,
                        center as f32,
                        icon_size,
                        COLORREF(0x001B_1B1B),
                        None,
                    ),
                    "settings gear failed at size {icon_size}"
                );
                let ink_pixels = buf
                    .iter()
                    .filter(|&&px| (px & 0x00FF_FFFF) != 0x00FF_FFFF)
                    .count();
                assert!(
                    ink_pixels >= 24,
                    "settings gear drew too few pixels at size {icon_size}: {ink_pixels}"
                );
                let center_px = buf[(center * canvas + center) as usize] & 0x00FF_FFFF;
                assert_eq!(
                    center_px, 0x00FF_FFFF,
                    "settings gear center pixel at size {icon_size} should remain unfilled, got 0x{center_px:06X}"
                );
            }

            SelectObject(dc, prev);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
        }
    }
}
