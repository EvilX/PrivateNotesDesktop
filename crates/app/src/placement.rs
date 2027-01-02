//! Место окна на экране. В Wayland программа его не знает и не выбирает, поэтому окна
//! работают через X11: в сеансе Wayland это XWayland.

use adw::prelude::*;
use gdk4_x11::{X11Display, X11Monitor, X11Surface};
use gtk::glib;
use std::cell::Cell;

/// Сколько кадров ждать размера. Потом окно показывается как есть.
const LONGEST: u32 = 60;

/// Левый верхний угол, ширина и высота.
pub type Area = (i32, i32, i32, i32);

/// Вызывается до создания приложения.
pub fn prefer_x11() {
    gtk::gdk::set_allowed_backends("x11,*");
    // По этому имени рабочий стол находит значок.
    glib::set_prgname(Some(crate::APP_ID));
}

fn x11(window: &impl IsA<gtk::Window>) -> Option<(X11Display, X11Surface)> {
    let display = WidgetExt::display(window.as_ref()).downcast().ok()?;
    Some((display, window.as_ref().surface().and_downcast()?))
}

/// Место видимой части окна: тень входит в его поверхность.
pub fn position(window: &impl IsA<gtk::Window>) -> Option<(i32, i32)> {
    let (display, surface) = x11(window)?;
    let (left, top) = window.as_ref().surface_transform();
    let scale = surface.scale_factor();
    let (mut x, mut y, mut child) = (0, 0, 0);
    // SAFETY: дисплей и окно живы, вызов идёт из потока GTK.
    let known = unsafe {
        let display = display.xdisplay().cast();
        let root = x11::xlib::XDefaultRootWindow(display);
        x11::xlib::XTranslateCoordinates(
            display,
            surface.xid(),
            root,
            0,
            0,
            &mut x,
            &mut y,
            &mut child,
        )
    };
    (known != 0).then_some((x / scale + left as i32, y / scale + top as i32))
}

pub fn move_to(window: &impl IsA<gtk::Window>, (x, y): (i32, i32)) {
    let Some((display, surface)) = x11(window) else { return };
    let (left, top) = window.as_ref().surface_transform();
    let scale = surface.scale_factor();
    let (x, y) = ((x - left as i32) * scale, (y - top as i32) * scale);
    // SAFETY: дисплей и окно живы, вызов идёт из потока GTK.
    unsafe {
        x11::xlib::XMoveWindow(display.xdisplay().cast(), surface.xid(), x, y);
        x11::xlib::XFlush(display.xdisplay().cast());
    }
}

fn area(monitor: &X11Monitor) -> Area {
    let area = monitor.workarea();
    (area.x(), area.y(), area.width(), area.height())
}

/// Свободная часть экрана, на котором стоит окно.
pub fn screen(window: &impl IsA<gtk::Window>) -> Option<Area> {
    let (display, surface) = x11(window)?;
    display.monitor_at_surface(&surface).and_downcast::<X11Monitor>().map(|m| area(&m))
}

pub fn screens(window: &impl IsA<gtk::Window>) -> Vec<Area> {
    let monitors = WidgetExt::display(window.as_ref()).monitors();
    let monitors = monitors.iter::<gtk::gdk::Monitor>().flatten();
    monitors.filter_map(|m| m.downcast::<X11Monitor>().ok()).map(|m| area(&m)).collect()
}

/// Ставит окно, когда оно впервые появится. Пока оно не на своём месте и не своего
/// размера, его не видно: иначе оно бы прыгнуло. Развёрнутое окно `put` не трогает.
/// `placed` вызывается один раз, когда размер уже не изменится.
pub fn place<W: IsA<gtk::Window> + IsA<gtk::Widget>>(
    window: &W,
    put: impl Fn(&W) + 'static,
    placed: impl Fn(&W) + 'static,
) {
    if !WidgetExt::display(window).is::<X11Display>() {
        return placed(window);
    }
    // Запрошено до показа: оконный менеджер развернёт окно не сразу.
    let maximize = window.is_maximized();
    window.set_opacity(0.0);
    let (frames, width) = (Cell::new(0), Cell::new(0));
    window.add_tick_callback(move |window, _| {
        // Сначала оконный менеджер ставит окно сам, а размер уточняется после показа.
        frames.set(frames.get() + 1);
        if !maximize && matches!(frames.get(), 3 | 6) {
            put(window);
        }
        let steady = width.replace(window.width()) == window.width();
        let grown = !maximize || screen(window).is_none_or(|area| window.width() >= area.2);
        if frames.get() >= LONGEST || frames.get() >= 6 && steady && grown {
            placed(window);
            window.set_opacity(1.0);
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

/// Ставит окно, которое только что перестало быть развёрнутым: тень вокруг него
/// появляется не сразу, а место считается вместе с ней.
pub fn after_resize<W: IsA<gtk::Window> + IsA<gtk::Widget>>(
    window: &W,
    put: impl Fn(&W) + 'static,
) {
    let frames = Cell::new(0);
    window.add_tick_callback(move |window, _| {
        frames.set(frames.get() + 1);
        if frames.get() < 4 {
            return glib::ControlFlow::Continue;
        }
        if !window.is_maximized() {
            put(window);
        }
        glib::ControlFlow::Break
    });
}

/// Нажата ли кнопка мыши: окно могут тащить.
pub fn pressed(window: &impl IsA<gtk::Window>) -> bool {
    let Some((display, surface)) = x11(window) else { return false };
    let (mut root, mut child, mut mask) = (0, 0, 0);
    let (mut a, mut b, mut c, mut d) = (0, 0, 0, 0);
    // SAFETY: дисплей и окно живы, вызов идёт из потока GTK.
    unsafe {
        x11::xlib::XQueryPointer(
            display.xdisplay().cast(),
            surface.xid(),
            &mut root,
            &mut child,
            &mut a,
            &mut b,
            &mut c,
            &mut d,
            &mut mask,
        );
    }
    mask & x11::xlib::Button1Mask != 0
}

/// Прежнее место окна, сдвинутое так, чтобы окно было на экране целиком. `None`, если
/// экрана в этом месте больше нет.
pub fn on_screen((x, y): (i32, i32), size: (i32, i32), screens: &[Area]) -> Option<(i32, i32)> {
    let overlap = |area: &Area| {
        let along = |at: i32, length: i32, start: i32, room: i32| {
            ((at + length).min(start + room) - at.max(start)).max(0) as i64
        };
        along(x, size.0, area.0, area.2) * along(y, size.1, area.1, area.3)
    };
    let area = screens.iter().max_by_key(|area| overlap(area)).filter(|area| overlap(area) > 0)?;
    let fit =
        |at: i32, length: i32, start: i32, room: i32| at.min(start + room - length).max(start);
    Some((fit(x, size.0, area.0, area.2), fit(y, size.1, area.1, area.3)))
}
