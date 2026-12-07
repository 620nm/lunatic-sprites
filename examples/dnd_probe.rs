//! End-to-end Wayland drag-and-drop probe for testing file drops into the app.
//!
//! Run it inside a nested `kwin_wayland --virtual` session next to the app. It opens a small
//! window, uses KWin's `org_kde_kwin_fake_input` to press the pointer on that window (a real
//! button-press serial, which `wl_data_device.start_drag` requires), drags a `text/uri-list`
//! payload across the output until a client accepts it, and releases there.
//!
//! Usage: `dnd_probe <output-width> <output-height> <file>...`

use std::io::Write;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_compositor::WlCompositor,
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::{DndAction, WlDataDeviceManager},
    wl_data_offer::WlDataOffer,
    wl_data_source::{self, WlDataSource},
    wl_pointer::{self, WlPointer},
    wl_registry::WlRegistry,
    wl_seat::WlSeat,
    wl_shm::{Format, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;

const BTN_LEFT: u32 = 0x110;
const URI_LIST: &str = "text/uri-list";

#[derive(Default)]
struct Probe {
    configured: bool,
    entered: bool,
    press_serial: Option<u32>,
    accepted: Option<String>,
    sent: bool,
    finished: bool,
    cancelled: bool,
    payload: String,
}

impl Dispatch<WlRegistry, GlobalListContents> for Probe {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgWmBase, ()> for Probe {
    fn event(
        _: &mut Self,
        wm: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for Probe {
    fn event(
        state: &mut Self,
        s: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            s.ack_configure(serial);
            state.configured = true;
        }
    }
}

impl Dispatch<WlPointer, ()> for Probe {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { .. } => state.entered = true,
            wl_pointer::Event::Leave { .. } => state.entered = false,
            wl_pointer::Event::Button {
                serial,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => state.press_serial = Some(serial),
            _ => {}
        }
    }
}

impl Dispatch<WlDataSource, ()> for Probe {
    fn event(
        state: &mut Self,
        _: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Target { mime_type } => state.accepted = mime_type,
            wl_data_source::Event::Send { mime_type, fd } => {
                eprintln!("probe: target requested {mime_type}");
                let mut file = std::fs::File::from(fd);
                let _ = file.write_all(state.payload.as_bytes());
                state.sent = true;
            }
            wl_data_source::Event::DndFinished => state.finished = true,
            wl_data_source::Event::Cancelled => state.cancelled = true,
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for Probe {
    fn event(
        _: &mut Self,
        _: &WlDataDevice,
        _: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
    event_created_child!(Probe, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

delegate_noop!(Probe: ignore WlCompositor);
delegate_noop!(Probe: ignore WlSurface);
delegate_noop!(Probe: ignore WlShm);
delegate_noop!(Probe: ignore WlShmPool);
delegate_noop!(Probe: ignore WlBuffer);
delegate_noop!(Probe: ignore WlSeat);
delegate_noop!(Probe: ignore WlDataDeviceManager);
delegate_noop!(Probe: ignore WlDataOffer);
delegate_noop!(Probe: ignore XdgToplevel);
delegate_noop!(Probe: ignore OrgKdeKwinFakeInput);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (width, height): (u32, u32) = (args[0].parse()?, args[1].parse()?);
    let files: Vec<std::path::PathBuf> = args[2..]
        .iter()
        .map(std::fs::canonicalize)
        .collect::<Result<_, _>>()?;
    let mut probe = Probe {
        payload: files
            .iter()
            .map(|f| format!("file://{}\r\n", f.display()))
            .collect(),
        ..Probe::default()
    };

    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&conn)?;
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 4..=6, ())?;
    let shm: WlShm = globals.bind(&qh, 1..=1, ())?;
    let wm: XdgWmBase = globals.bind(&qh, 1..=6, ())?;
    let seat: WlSeat = globals.bind(&qh, 1..=8, ())?;
    let ddm: WlDataDeviceManager = globals.bind(&qh, 3..=3, ())?;
    let fake: OrgKdeKwinFakeInput = globals.bind(&qh, 4..=5, ())?;
    let _pointer = seat.get_pointer(&qh, ());
    let device = ddm.get_data_device(&seat, &qh, ());

    // A small solid window to start the drag from.
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("dnd-probe".into());
    surface.commit();
    while !probe.configured {
        queue.blocking_dispatch(&mut probe)?;
    }
    let (w, h) = (120i32, 120i32);
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let path = std::path::Path::new(&dir).join(format!("dnd-probe-{}.shm", std::process::id()));
    let mut file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    let pixels: Vec<u8> = (0..w * h)
        .flat_map(|_| [0x40u8, 0xc0, 0xff, 0xff])
        .collect();
    file.write_all(&pixels)?;
    let pool = shm.create_pool(file.as_fd(), w * h * 4, &qh, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage(0, 0, w, h);
    surface.commit();
    queue.roundtrip(&mut probe)?;
    std::thread::sleep(Duration::from_millis(300));
    queue.roundtrip(&mut probe)?;

    fake.authenticate("dnd-probe".into(), "automated drag-and-drop test".into());
    let motion = |x: f64,
                  y: f64,
                  q: &mut wayland_client::EventQueue<Probe>,
                  p: &mut Probe|
     -> Result<(), Box<dyn std::error::Error>> {
        fake.pointer_motion_absolute(x, y);
        q.roundtrip(p)?;
        Ok(())
    };

    // 1. Find our own window.
    let mut origin = None;
    'find: for y in (10..height).step_by(30) {
        for x in (10..width).step_by(30) {
            motion(f64::from(x), f64::from(y), &mut queue, &mut probe)?;
            if probe.entered {
                origin = Some((x + 20, y + 20));
                break 'find;
            }
        }
    }
    let (ox, oy) = origin.ok_or("probe window never received pointer focus")?;
    motion(f64::from(ox), f64::from(oy), &mut queue, &mut probe)?;
    eprintln!("probe: own window under pointer at ({ox}, {oy})");

    // 2. Press on it to get a serial, then start the drag.
    fake.button(BTN_LEFT, 1);
    queue.roundtrip(&mut probe)?;
    let serial = probe.press_serial.ok_or("no button-press serial")?;
    let source = ddm.create_data_source(&qh, ());
    source.offer(URI_LIST.into());
    source.set_actions(DndAction::Copy);
    device.start_drag(Some(&source), &surface, None, serial);
    queue.roundtrip(&mut probe)?;
    eprintln!("probe: drag started with serial {serial}");

    // 3. Sweep from the output centre outward until a client accepts the URI list.
    let (cx, cy) = (width as i64 / 2, height as i64 / 2);
    let mut points: Vec<(i64, i64)> = (0..height as i64)
        .step_by(40)
        .flat_map(|y| (0..width as i64).step_by(40).map(move |x| (x + 20, y + 20)))
        .collect();
    points.sort_by_key(|(x, y)| (x - cx).pow(2) + (y - cy).pow(2));
    let mut drop_at = None;
    for (x, y) in points {
        motion(x as f64, y as f64, &mut queue, &mut probe)?;
        std::thread::sleep(Duration::from_millis(15));
        queue.roundtrip(&mut probe)?;
        if probe.accepted.as_deref() == Some(URI_LIST) {
            drop_at = Some((x, y));
            break;
        }
    }
    let (dx, dy) = drop_at.ok_or("no client accepted the drag")?;
    eprintln!("probe: target accepted {URI_LIST} at ({dx}, {dy})");

    // 4. Release to drop and wait for the transfer to complete.
    fake.button(BTN_LEFT, 0);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(probe.finished || probe.cancelled) && Instant::now() < deadline {
        queue.roundtrip(&mut probe)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!(
        "probe: sent={} finished={} cancelled={}",
        probe.sent, probe.finished, probe.cancelled
    );
    if probe.sent && probe.finished {
        Ok(())
    } else {
        Err("drop did not complete".into())
    }
}
