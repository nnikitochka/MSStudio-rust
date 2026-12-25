//! Файловый DnD для Wayland.
//!
//! winit 0.30 получает `DroppedFile` на X11, но не создаёт `wl_data_device`
//! на Wayland. Этот адаптер подключается к тому же `wl_display`, создаёт
//! отдельную очередь событий и передаёт `text/uri-list` в UI. Сокет не читается
//! этим модулем: его читает event loop winit, а мы разбираем уже доставленные
//! сообщения через внутреннюю очередь Wayland.

use std::{
    collections::HashMap,
    ffi::c_void,
    io::Read as _,
    os::fd::AsFd as _,
    path::PathBuf,
    ptr::NonNull,
    sync::mpsc::{self, Receiver, Sender},
};

use eframe::egui::Context;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
    },
};

const URI_LIST: &str = "text/uri-list";
const ACTIONS_SINCE: u32 = 3;
const MAX_DROP_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct DropEvent {
    pub paths: Vec<PathBuf>,
    pub position: Option<(f32, f32)>,
}

pub(crate) struct WaylandDrop {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    dropped: Receiver<DropPayload>,
    failed: bool,
}

struct DropPayload {
    text: String,
    position: Option<(f32, f32)>,
}

struct State {
    manager: Option<WlDataDeviceManager>,
    seats: Vec<(u32, WlSeat)>,
    devices: Vec<(u32, WlDataDevice)>,
    offers: HashMap<ObjectId, Vec<String>>,
    current: Option<(WlDataOffer, Option<(f32, f32)>)>,
    hovering: bool,
    sender: Sender<DropPayload>,
    repaint: Context,
}

impl WaylandDrop {
    /// # Safety
    ///
    /// `display` must be the live `wl_display` used by the application window.
    pub(crate) unsafe fn new(display: NonNull<c_void>, repaint: Context) -> Option<Self> {
        // SAFETY: caller provides the live display handle from the window.
        let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        connection.flush().ok()?;

        let (sender, dropped) = mpsc::channel();
        Some(Self {
            connection,
            queue,
            state: State {
                manager: None,
                seats: Vec::new(),
                devices: Vec::new(),
                offers: HashMap::new(),
                current: None,
                hovering: false,
                sender,
                repaint,
            },
            dropped,
            failed: false,
        })
    }

    pub(crate) fn poll(&mut self) -> Vec<DropEvent> {
        if !self.failed {
            let result = self.connection.backend().dispatch_inner_queue();
            let dispatched = result.is_ok() && self.queue.dispatch_pending(&mut self.state).is_ok();
            if !dispatched {
                self.failed = true;
            }
            let _ = self.connection.flush();
        }
        self.dropped
            .try_iter()
            .map(|payload| DropEvent {
                paths: parse_uri_list(&payload.text),
                position: payload.position,
            })
            .filter(|event| !event.paths.is_empty())
            .collect()
    }

    pub(crate) fn hovering(&self) -> bool {
        self.state.hovering
    }

    pub(crate) fn position(&self) -> Option<(f32, f32)> {
        self.state
            .current
            .as_ref()
            .and_then(|(_, position)| *position)
    }
}

impl State {
    fn bind_devices(&mut self, queue: &QueueHandle<Self>) {
        let Some(manager) = &self.manager else { return };
        for (name, seat) in &self.seats {
            if !self.devices.iter().any(|(owner, _)| owner == name) {
                self.devices
                    .push((*name, manager.get_data_device(seat, queue, ())));
            }
        }
    }

    fn forget_offer(&mut self, offer: &WlDataOffer) {
        self.offers.remove(&offer.id());
        offer.destroy();
    }

    fn leave(&mut self) {
        if let Some((offer, _)) = self.current.take() {
            self.forget_offer(&offer);
        }
        self.hovering = false;
        self.repaint.request_repaint();
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                match interface.as_str() {
                    "wl_data_device_manager" if state.manager.is_none() => {
                        state.manager = Some(registry.bind(name, version.min(3), queue, ()));
                    }
                    "wl_seat" => state.seats.push((name, registry.bind(name, 1, queue, ()))),
                    _ => return,
                }
                state.bind_devices(queue);
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.seats.retain(|(seat, _)| *seat != name);
                state.devices.retain(|(seat, device)| {
                    if *seat == name {
                        device.release();
                    }
                    *seat != name
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: <WlSeat as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: <WlDataDeviceManager as Proxy>::Event,
        (): &(),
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
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event
            && let Some(types) = state.offers.get_mut(&offer.id())
        {
            types.push(mime_type);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                state.offers.insert(id.id(), Vec::new());
            }
            wl_data_device::Event::Enter {
                serial, id, x, y, ..
            } => {
                state.leave();
                let Some(offer) = id else { return };
                let has_files = state
                    .offers
                    .get(&offer.id())
                    .is_some_and(|types| types.iter().any(|mime| mime == URI_LIST));
                if !has_files {
                    offer.accept(serial, None);
                    state.forget_offer(&offer);
                    return;
                }
                offer.accept(serial, Some(URI_LIST.to_owned()));
                if offer.version() >= ACTIONS_SINCE {
                    offer.set_actions(DndAction::Copy, DndAction::Copy);
                }
                state.current = Some((offer, Some((x as f32, y as f32))));
                state.hovering = true;
                state.repaint.request_repaint();
            }
            wl_data_device::Event::Motion { x, y, .. } => {
                if let Some((_, position)) = &mut state.current {
                    *position = Some((x as f32, y as f32));
                    state.repaint.request_repaint();
                }
            }
            wl_data_device::Event::Leave => state.leave(),
            wl_data_device::Event::Drop => {
                let Some((offer, position)) = state.current.take() else {
                    return;
                };
                state.offers.remove(&offer.id());
                state.hovering = false;
                receive(
                    offer,
                    connection,
                    state.sender.clone(),
                    state.repaint.clone(),
                    position,
                );
                state.repaint.request_repaint();
            }
            wl_data_device::Event::Selection { id: Some(offer) } => state.forget_offer(&offer),
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

fn receive(
    offer: WlDataOffer,
    connection: &Connection,
    sender: Sender<DropPayload>,
    repaint: Context,
    position: Option<(f32, f32)>,
) {
    let Ok((reader, writer)) = std::io::pipe() else {
        offer.destroy();
        return;
    };
    offer.receive(URI_LIST.to_owned(), writer.as_fd());
    let _ = connection.flush();
    drop(writer);
    let connection = connection.clone();
    let _ = std::thread::Builder::new()
        .name("wayland-file-drop".to_owned())
        .spawn(move || {
            let mut text = String::new();
            let result = reader.take(MAX_DROP_BYTES).read_to_string(&mut text);
            if offer.version() >= ACTIONS_SINCE {
                offer.finish();
            }
            offer.destroy();
            let _ = connection.flush();
            if result.is_ok() {
                let _ = sender.send(DropPayload { text, position });
                repaint.request_repaint();
            }
        });
}

fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let url = url::Url::parse(line).ok()?;
            (url.scheme() == "file")
                .then(|| url.to_file_path().ok())
                .flatten()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::parse_uri_list;
    use std::path::Path;

    #[test]
    fn parses_file_uris_and_ignores_comments_and_non_files() {
        let paths = parse_uri_list(
            "# copied from a file manager\nfile:///tmp/MS%20Studio.json\nhttps://example.test/a\n",
        );

        assert_eq!(paths, [Path::new("/tmp/MS Studio.json")]);
    }

    #[test]
    fn ignores_malformed_and_non_file_lines() {
        let paths =
            parse_uri_list("not a uri\nhttps://example.test/file.yml\nfile:///tmp/ok.yml\n");

        assert_eq!(paths, [Path::new("/tmp/ok.yml")]);
    }
}
