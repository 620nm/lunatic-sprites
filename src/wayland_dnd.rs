//! File drag-and-drop for native Wayland windows.
//!
//! winit 0.30 does not implement `wl_data_device` drops, so this listens on its own event
//! queue over winit's `wl_display` connection and forwards dropped `text/uri-list` paths.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use wayland_backend::client::{Backend, ObjectId};
use wayland_client::protocol::{
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::{self, WlDataDeviceManager},
    wl_data_offer::{self, WlDataOffer},
    wl_registry::{self, WlRegistry},
    wl_seat::WlSeat,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};

const URI_LIST: &str = "text/uri-list";

pub enum DndEvent {
    /// A drag carrying files is over the window, at surface-local logical coordinates.
    Hover(Option<(f32, f32)>),
    Drop(Vec<PathBuf>, (f32, f32)),
}

struct State {
    conn: Connection,
    manager: Option<WlDataDeviceManager>,
    seats: Vec<WlSeat>,
    devices: Vec<WlDataDevice>,
    mimes: HashMap<ObjectId, Vec<String>>,
    current: Option<WlDataOffer>,
    pos: (f32, f32),
    tx: Sender<DndEvent>,
    wake: Box<dyn Fn() + Send>,
}

impl State {
    fn send(&self, event: DndEvent) {
        let _ = self.tx.send(event);
        (self.wake)();
    }

    fn ensure_devices(&mut self, qh: &QueueHandle<Self>) {
        let Some(manager) = &self.manager else { return };
        while self.devices.len() < self.seats.len() {
            let seat = &self.seats[self.devices.len()];
            self.devices.push(manager.get_data_device(seat, qh, ()));
        }
    }
}

/// The running listener. Call [`DndListener::shutdown`] before the window closes: the thread
/// borrows winit's `wl_display`, which winit disconnects when its event loop ends.
pub struct DndListener {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DndListener {
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DndListener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Start listening for drops on the Wayland display behind `display`.
///
/// # Safety
/// `display` must be a live `wl_display*` that stays connected until the returned listener
/// has been shut down.
pub unsafe fn spawn(
    display: *mut c_void,
    tx: Sender<DndEvent>,
    wake: Box<dyn Fn() + Send>,
) -> DndListener {
    let ptr = display as usize;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("wayland-dnd".into())
        .spawn(move || {
            // SAFETY: guaranteed by the caller; libwayland allows several queues per display.
            let backend = unsafe { Backend::from_foreign_display(ptr as *mut _) };
            let conn = Connection::from_backend(backend);
            let mut queue = conn.new_event_queue();
            let qh = queue.handle();
            conn.display().get_registry(&qh, ());
            let mut state = State {
                conn: conn.clone(),
                manager: None,
                seats: Vec::new(),
                devices: Vec::new(),
                mimes: HashMap::new(),
                current: None,
                pos: (0.0, 0.0),
                tx,
                wake,
            };
            // Poll with a timeout (instead of blocking_dispatch) so shutdown is prompt.
            let timeout = rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: 100_000_000,
            };
            while !stop_flag.load(Ordering::SeqCst) {
                if queue.dispatch_pending(&mut state).is_err() || conn.flush().is_err() {
                    break;
                }
                let Some(guard) = queue.prepare_read() else {
                    continue;
                };
                let ready = {
                    let fd = guard.connection_fd();
                    let mut fds = [rustix::event::PollFd::new(
                        &fd,
                        rustix::event::PollFlags::IN,
                    )];
                    matches!(rustix::event::poll(&mut fds, Some(&timeout)), Ok(n) if n > 0)
                };
                if ready {
                    if guard.read().is_err() {
                        break;
                    }
                } else {
                    drop(guard);
                }
            }
            for device in state.devices.drain(..) {
                if device.version() >= 2 {
                    device.release();
                }
            }
            if let Some(offer) = state.current.take() {
                offer.destroy();
            }
            let _ = conn.flush();
        })
        .expect("spawning wayland-dnd thread");
    DndListener {
        stop,
        thread: Some(thread),
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_data_device_manager" => {
                    state.manager = Some(registry.bind(name, version.min(3), qh, ()));
                }
                "wl_seat" => state
                    .seats
                    .push(registry.bind(name, version.min(5), qh, ())),
                _ => {}
            }
            state.ensure_devices(qh);
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wayland_client::protocol::wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: wl_data_device_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state.mimes.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter {
                serial, x, y, id, ..
            } => {
                state.pos = (x as f32, y as f32);
                let has_files = id.as_ref().is_some_and(|o| {
                    state
                        .mimes
                        .get(&o.id())
                        .is_some_and(|m| m.iter().any(|m| m == URI_LIST))
                });
                if let Some(offer) = id {
                    if has_files {
                        offer.accept(serial, Some(URI_LIST.into()));
                        if offer.version() >= 3 {
                            let copy = wl_data_device_manager::DndAction::Copy;
                            offer.set_actions(copy, copy);
                        }
                        state.current = Some(offer);
                        state.send(DndEvent::Hover(Some(state.pos)));
                    } else {
                        offer.accept(serial, None);
                    }
                }
            }
            wl_data_device::Event::Motion { x, y, .. } => {
                state.pos = (x as f32, y as f32);
                if state.current.is_some() {
                    state.send(DndEvent::Hover(Some(state.pos)));
                }
            }
            wl_data_device::Event::Leave => {
                if let Some(offer) = state.current.take() {
                    state.mimes.remove(&offer.id());
                    offer.destroy();
                    state.send(DndEvent::Hover(None));
                }
            }
            wl_data_device::Event::Drop => {
                let Some(offer) = state.current.take() else {
                    return;
                };
                state.mimes.remove(&offer.id());
                state.send(DndEvent::Hover(None));
                let Ok((mut reader, writer)) = std::io::pipe() else {
                    offer.destroy();
                    return;
                };
                offer.receive(URI_LIST.into(), std::os::fd::AsFd::as_fd(&writer));
                drop(writer);
                let _ = state.conn.flush();
                let (conn, tx, pos) = (state.conn.clone(), state.tx.clone(), state.pos);
                let wake = &state.wake;
                // The source app writes asynchronously; read off-thread so dispatch continues.
                let (done_tx, done_rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
                std::thread::spawn(move || {
                    let mut text = String::new();
                    let _ = reader.read_to_string(&mut text);
                    let _ = done_tx.send(parse_uri_list(&text));
                });
                // Wait briefly; drops are small and the source responds immediately.
                let paths = done_rx
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap_or_default();
                if offer.version() >= 3 {
                    offer.finish();
                }
                offer.destroy();
                let _ = conn.flush();
                if !paths.is_empty() {
                    let _ = tx.send(DndEvent::Drop(paths, pos));
                }
                wake();
            }
            wl_data_device::Event::Selection { id } => {
                // Clipboard offers are handled by winit's own data device.
                if let Some(offer) = id {
                    state.mimes.remove(&offer.id());
                    offer.destroy();
                }
            }
            wl_data_device::Event::DataOffer { .. } | _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

/// Parse a `text/uri-list` payload into local paths.
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("file://"))
        .map(|rest| {
            // Skip an optional host component ("file://host/path").
            let path = rest.find('/').map_or(rest, |i| &rest[i..]);
            PathBuf::from(percent_decode(path))
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uri_lists() {
        let paths = parse_uri_list(
            "# comment\r\nfile:///home/a/My%20Sprite.aseprite\r\nfile://host/tmp/x.png\r\n",
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/a/My Sprite.aseprite"),
                PathBuf::from("/tmp/x.png")
            ]
        );
    }
}
