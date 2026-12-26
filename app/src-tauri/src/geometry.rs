//! Pure strip placement (SPEC 6.3, 6.5). Rectangles are physical pixels in the OS's global desktop
//! space, exactly as Tauri's `Monitor` reports them (on macOS that is points times the monitor's
//! backing scale, so every rectangle of one monitor is consistent with that monitor's scale).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl PRect {
    pub fn right(&self) -> i32 {
        self.x + self.w as i32
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h as i32
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64 && x < self.right() as f64 && y >= self.y as f64 && y < self.bottom() as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
    Linux,
}

impl Os {
    pub const fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Os::MacOs => "macos",
            Os::Windows => "windows",
            Os::Linux => "linux",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub name: Option<String>,
    pub bounds: PRect,
    pub work: PRect,
    pub scale: f64,
    pub primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Index into the monitor list that was passed in.
    pub monitor: usize,
    /// The strip window's outer rectangle, physical pixels.
    pub rect: PRect,
    pub scale: f64,
}

impl Placement {
    /// The strip rectangle in logical units (points on macOS, DIPs elsewhere) of its own monitor.
    pub fn logical(&self) -> (f64, f64, f64, f64) {
        let s = self.scale;
        (self.rect.x as f64 / s, self.rect.y as f64 / s, self.rect.w as f64 / s, self.rect.h as f64 / s)
    }
}

pub const MIN_HEIGHT: u8 = 72;
pub const MAX_HEIGHT: u8 = 160;

/// Does this monitor host the Dock or a taskbar? On macOS the top inset is the menu bar (present on
/// every display when displays have separate Spaces), so only bottom, left and right insets count.
pub fn has_dock(m: &MonitorInfo, os: Os) -> bool {
    let (b, w) = (m.bounds, m.work);
    let left = w.x > b.x;
    let right = w.right() < b.right();
    let bottom = w.bottom() < b.bottom();
    let top = w.y > b.y;
    match os {
        Os::MacOs => left || right || bottom,
        Os::Windows | Os::Linux => left || right || bottom || top,
    }
}

/// SPEC 6.5: a named display if it exists, else the display with the Dock or taskbar, else the
/// primary, else the first.
pub fn pick_monitor(ms: &[MonitorInfo], named: Option<&str>, os: Os) -> Option<usize> {
    if ms.is_empty() {
        return None;
    }
    if let Some(n) = named {
        if let Some(i) = ms.iter().position(|m| m.name.as_deref() == Some(n)) {
            return Some(i);
        }
    }
    if let Some(i) = ms.iter().position(|m| has_dock(m, os)) {
        return Some(i);
    }
    Some(ms.iter().position(|m| m.primary).unwrap_or(0))
}

/// The strip spans the work area's width and sits on its bottom edge. `height` is in logical
/// pixels (Settings v1 `strip.height`) and is clamped to 72..=160.
pub fn strip_rect(work: PRect, scale: f64, height: u8) -> PRect {
    let h_logical = height.clamp(MIN_HEIGHT, MAX_HEIGHT) as f64;
    let h = ((h_logical * scale).round() as u32).min(work.h).max(1);
    PRect { x: work.x, y: work.bottom() - h as i32, w: work.w, h }
}

/// Reserve-space mode (Windows AppBar, X11 strut): once our own reservation is in place the OS
/// folds it into the work area. Undo that, so placing again lands in the same spot instead of
/// creeping upwards by one strip each time.
pub fn without_own_reservation(work: PRect, own: Option<PRect>) -> PRect {
    match own {
        Some(o) if (work.bottom() - o.y).abs() <= 1 && o.x < work.right() && o.right() > work.x => {
            PRect { h: work.h + (o.bottom() - work.bottom()).max(0) as u32, ..work }
        }
        _ => work,
    }
}

pub fn place(ms: &[MonitorInfo], named: Option<&str>, os: Os, height: u8, own: Option<PRect>) -> Option<Placement> {
    // Undo our own reservation before deciding which display has a dock: our strut or AppBar must
    // not make a dockless display look like the Dock display.
    let adjusted: Vec<MonitorInfo> = ms
        .iter()
        .map(|m| MonitorInfo { work: without_own_reservation(m.work, own), ..m.clone() })
        .collect();
    let i = pick_monitor(&adjusted, named, os)?;
    let m = &adjusted[i];
    Some(Placement { monitor: i, rect: strip_rect(m.work, m.scale, height), scale: m.scale })
}

/// Euclidean distance from a point to a rectangle (0 inside).
pub fn distance_outside(r: PRect, x: f64, y: f64) -> f64 {
    let dx = if x < r.x as f64 { r.x as f64 - x } else if x > r.right() as f64 { x - r.right() as f64 } else { 0.0 };
    let dy = if y < r.y as f64 { r.y as f64 - y } else if y > r.bottom() as f64 { y - r.bottom() as f64 } else { 0.0 };
    (dx * dx + dy * dy).sqrt()
}

/// Keep eight points on each side when possible. Center it if the margins do not fit.
pub fn popover_x(work: PRect, scale: f64, width: f64, x: f64) -> f64 {
    let left = work.x as f64;
    let room = (work.w as f64 - width).max(0.0);
    let margin = 8.0 * scale;
    if room < 2.0 * margin {
        return left + room / 2.0;
    }
    x.clamp(left + margin, left + room - margin)
}

#[test]
fn popover_fits_a_portrait_display_without_room_for_margins() {
    let work = PRect { x: -720, y: 0, w: 720, h: 1280 };
    assert_eq!(popover_x(work, 2.0, 720.0, -400.0), -720.0);
    let wide = PRect { w: 1440, ..work };
    assert_eq!(popover_x(wide, 2.0, 720.0, -900.0), -704.0);
    assert_eq!(popover_x(wide, 2.0, 720.0, 200.0), -16.0);
}

/// Adjust the decorated frame after native centering, in physical pixels.
pub fn fit_window(area: PRect, frame: PRect) -> PRect {
    let h = frame.h.min(area.h);
    let y = frame.y.clamp(area.y, area.bottom() - h as i32);
    PRect { y, h, ..frame }
}

#[test]
fn settings_and_details_fit_above_the_strip_on_a_short_display() {
    // 1024 by 768 points, with a menu bar, Dock and 28-point title bar.
    for scale in [1, 2] {
        let work = PRect { x: -1024 * scale, y: 25 * scale, w: 1024 * scale as u32, h: 673 * scale as u32 };
        for height in [72, 112, 160] {
            let strip = strip_rect(work, scale as f64, height);
            let area = PRect { h: work.h - strip.h, ..work };
            for (width, height) in [(560, 640), (440, 560)] {
                let frame = PRect {
                    x: work.x + (1024 - width) * scale / 2,
                    y: work.y + (673 - height - 28) * scale / 2,
                    w: (width * scale) as u32,
                    h: ((height + 28) * scale) as u32,
                };
                let fitted = fit_window(area, frame);
                assert!(fitted.y >= work.y && fitted.bottom() <= strip.y, "{fitted:?} vs {strip:?}");
                assert_eq!((fitted.x, fitted.w), (frame.x, frame.w));
                assert_eq!(fitted.h, frame.h.min(area.h));
            }
        }
    }
}

#[test]
fn a_window_that_already_fits_keeps_its_native_position() {
    let area = PRect { x: 0, y: 25, w: 1440, h: 810 };
    let frame = PRect { x: 440, y: 110, w: 560, h: 668 };
    assert_eq!(fit_window(area, frame), frame);
}
