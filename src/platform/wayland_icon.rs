//! Значок окна на Wayland.
//!
//! `Window::set_window_icon` в winit на Wayland ничего не делает. KWin берёт картинку из
//! `xdg_toplevel_icon_v1`, а если клиент её не задал — имя `Icon=` из `.desktop` по app_id.
//! Нет ни того, ни другого — в заголовке и на панели остаётся значок «wayland».

use std::os::fd::AsFd;
use std::os::unix::io::OwnedFd;

use slint::winit_030::winit::{
    platform::wayland::WindowExtWayland,
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
};
use slint::winit_030::WinitWindowAccessor;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1;
use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_v1::XdgToplevelIconV1;

const ICONS: &[&[u8]] = &[
    include_bytes!("../../packaging/icons/16.png"),
    include_bytes!("../../packaging/icons/32.png"),
    include_bytes!("../../packaging/icons/48.png"),
    include_bytes!("../../packaging/icons/64.png"),
    include_bytes!("../../packaging/icons/128.png"),
    include_bytes!("../../packaging/icons/256.png"),
];

struct IconState;

impl Dispatch<WlRegistry, GlobalListContents> for IconState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(IconState: ignore WlShm);
wayland_client::delegate_noop!(IconState: ignore WlShmPool);
wayland_client::delegate_noop!(IconState: ignore WlBuffer);
wayland_client::delegate_noop!(IconState: ignore XdgToplevelIconManagerV1);
wayland_client::delegate_noop!(IconState: ignore XdgToplevelIconV1);

/// Буферы значка живут вместе с окном: композитор читает их, пока жив объект иконки.
struct Kept {
    _shm: WlShm,
    _pools: Vec<WlShmPool>,
    _buffers: Vec<WlBuffer>,
    _manager: XdgToplevelIconManagerV1,
    _icon: XdgToplevelIconV1,
    _toplevel: XdgToplevel,
}

pub(super) fn apply(w: &slint::Window) {
    w.with_winit_window(|window| {
        let Ok(display) = window.display_handle() else { return };
        let RawDisplayHandle::Wayland(display) = display.as_raw() else { return };
        let Ok(surface) = window.window_handle() else { return };
        let RawWindowHandle::Wayland(_) = surface.as_raw() else { return };
        let Some(toplevel) = window.xdg_toplevel() else { return };
        // Указатели принадлежат соединению winit и живы, пока живо окно.
        // Своя очередь на том же wl_display только шлёт запросы и не читает чужие события.
        let _ = set_icon(display.display.as_ptr(), toplevel.as_ptr());
    });
}

fn set_icon(display: *mut std::ffi::c_void, toplevel: *mut std::ffi::c_void) -> Result<(), ()> {
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    let conn = Connection::from_backend(backend);
    let (globals, queue) = registry_queue_init::<IconState>(&conn).map_err(|_| ())?;
    let qh = queue.handle();
    let shm: WlShm = globals.bind(&qh, 1..=1, ()).map_err(|_| ())?;
    let manager: XdgToplevelIconManagerV1 = globals.bind(&qh, 1..=1, ()).map_err(|_| ())?;
    let toplevel = foreign_toplevel(&conn, toplevel)?;
    let icon = manager.create_icon(&qh, ());
    icon.set_name(super::sys::APP_ID.to_string());

    let mut pools = Vec::new();
    let mut buffers = Vec::new();
    for png in ICONS {
        let Some((side, pixels)) = argb(png) else { continue };
        let Some((pool, buffer)) = shm_buffer(&shm, &qh, &pixels, side) else { continue };
        icon.add_buffer(&buffer, 1);
        pools.push(pool);
        buffers.push(buffer);
    }
    if buffers.is_empty() {
        return Err(());
    }
    manager.set_icon(&toplevel, Some(&icon));
    // Запросы уходят в общий буфер wl_display. Следующий commit поверхности (его делает winit)
    // применяет значок: состояние set_icon двойной буферизации.
    conn.flush().map_err(|_| ())?;
    // Не уничтожаем буферы: пока жив значок, композитор может их читать.
    let _kept = Box::leak(Box::new(Kept { _shm: shm, _pools: pools, _buffers: buffers, _manager: manager, _icon: icon, _toplevel: toplevel }));
    Ok(())
}

fn foreign_toplevel(conn: &Connection, ptr: *mut std::ffi::c_void) -> Result<XdgToplevel, ()> {
    let id = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), ptr.cast()) }.map_err(|_| ())?;
    XdgToplevel::from_id(conn, id).map_err(|_| ())
}

fn shm_buffer(shm: &WlShm, qh: &QueueHandle<IconState>, pixels: &[u8], side: i32) -> Option<(WlShmPool, WlBuffer)> {
    let fd: OwnedFd = rustix::fs::memfd_create(c"yamusic-icon", rustix::fs::MemfdFlags::CLOEXEC).ok()?;
    let mut file = std::fs::File::from(fd);
    std::io::Write::write_all(&mut file, pixels).ok()?;
    let pool = shm.create_pool(file.as_fd(), pixels.len() as i32, qh, ());
    let buffer = pool.create_buffer(0, side, side, side * 4, Format::Argb8888, qh, ());
    Some((pool, buffer))
}

/// Wayland ARGB8888: little-endian B,G,R,A и предумноженная альфа.
fn argb(png: &[u8]) -> Option<(i32, Vec<u8>)> {
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || w != h {
        return None;
    }
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for p in img.pixels() {
        let [r, g, b, a] = p.0;
        let scale = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
        out.extend_from_slice(&[scale(b), scale(g), scale(r), a]);
    }
    Some((w as i32, out))
}
