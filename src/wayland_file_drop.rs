//! Файловый DnD на нативном Wayland. Свои proxy привязываем к C-очереди
//! окна winit: callbacks выполняются в штатном dispatch даже без кадра egui.
//! Адаптер не читает display и не запускает второй event loop.

mod payload;
mod protocol;

use std::{
    collections::HashMap,
    ffi::{CStr, c_int, c_void},
    io::{self, PipeReader, PipeWriter},
    os::fd::AsRawFd as _,
    path::PathBuf,
    ptr::NonNull,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};

use eframe::egui::{Context, Pos2, Rect, pos2};
use wayland_client::{
    Proxy as _,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{self, DndAction, WlDataDeviceManager},
        wl_data_offer, wl_display, wl_registry,
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
    },
};

pub(crate) use payload::DropError;
use protocol::{Api, Arg, Message, Proxy, new_id, object, string, uint};

const URI_LIST: &CStr = c"text/uri-list";
const COPY: u32 = DndAction::Copy.bits();
const DEVICE_VERSION: u32 = 3;
const MAX_TRANSFERS: usize = 4;
const MAX_EVENTS: usize = 32;

pub(crate) enum DropEvent {
    Started {
        id: u64,
        position: Pos2,
    },
    Finished {
        id: u64,
        paths: Result<Vec<PathBuf>, DropError>,
    },
    QueueFull,
}

/// Единственный владелец State. Callback получает тот же raw pointer,
/// а не указатель из временного &mut или перемещаемого Box.
pub(crate) struct WaylandDrop(NonNull<State>);

struct State {
    api: Api,
    callback_data: *mut c_void,
    surface: Proxy,
    areas: Vec<Rect>,
    registry: Option<Proxy>,
    manager: Option<(u32, Proxy)>,
    seats: HashMap<u32, Proxy>,
    devices: HashMap<Proxy, u32>,
    offers: HashMap<Proxy, Offer>,
    current: HashMap<Proxy, Hover>,
    next_id: u64,
    events: Vec<DropEvent>,
    saturated: bool,
    transfers: HashMap<u64, Transfer>,
    worker_results: Receiver<WorkerResult>,
    sender: Sender<WorkerResult>,
    cancel: Arc<PipeReader>,
    cancel_signal: Option<PipeWriter>,
    repaint: Context,
}

struct Offer {
    device: Proxy,
    uri_list: bool,
    selected_action: u32,
}

struct Hover {
    offer: Proxy,
    position: Pos2,
    serial: u32,
    accepted: bool,
}

struct Transfer {
    offer: Proxy,
    worker: JoinHandle<()>,
}

struct WorkerResult {
    id: u64,
    paths: Result<Vec<PathBuf>, DropError>,
}

impl WaylandDrop {
    /// # Safety
    /// Оба handle относятся к живому окну winit; адаптер живёт только на
    /// потоке winit и уничтожается до уничтожения соединения/очереди.
    pub(crate) unsafe fn new(display: Proxy, surface: Proxy, repaint: Context) -> Option<Self> {
        let api = Api::load()?;
        let (cancel, cancel_signal) = io::pipe().ok()?;
        let (sender, worker_results) = mpsc::channel();
        // SAFETY: контракт вызывающего кода. registry получает очередь
        // окна через публичный API той же libwayland, что использует winit.
        let registry = unsafe {
            api.registry(
                display,
                surface,
                WlRegistry::interface(),
                wl_display::REQ_GET_REGISTRY_OPCODE,
            )
        }?;
        let state = Box::new(State {
            api,
            callback_data: std::ptr::null_mut(),
            surface,
            areas: Vec::new(),
            registry: Some(registry),
            manager: None,
            seats: HashMap::new(),
            devices: HashMap::new(),
            offers: HashMap::new(),
            current: HashMap::new(),
            next_id: 0,
            events: Vec::new(),
            saturated: false,
            transfers: HashMap::new(),
            worker_results,
            sender,
            cancel: Arc::new(cancel),
            cancel_signal: Some(cancel_signal),
            repaint,
        });
        let owner = Self(NonNull::new(Box::into_raw(state)).expect("Box allocation is non-null"));
        let pointer = owner.0.as_ptr();
        // SAFETY: мы единственный владелец; callback ещё не установлен,
        // указатель получен из allocation, возвращается владельцу в Drop.
        unsafe { (*pointer).callback_data = pointer.cast() };
        if !unsafe { &mut *pointer }.listen(registry, registry_event) {
            return None;
        }
        Some(owner)
    }

    pub(crate) fn take_events(&mut self) -> Vec<DropEvent> {
        // SAFETY: winit не исполняет callbacks одновременно с App::logic;
        // вызовы finish/request только маршалят сообщения, не dispatch.
        let state = unsafe { &mut *self.0.as_ptr() };
        while let Ok(WorkerResult { id, paths }) = state.worker_results.try_recv() {
            if state.transfers.contains_key(&id) {
                state.events.push(DropEvent::Finished { id, paths });
            }
        }
        if std::mem::take(&mut state.saturated) {
            state.events.push(DropEvent::QueueFull);
        }
        std::mem::take(&mut state.events)
    }

    pub(crate) fn set_areas(&mut self, areas: Vec<Rect>) {
        // SAFETY: как в take_events; меняем только собственное состояние
        // и отправляем accept без повторного входа в event loop.
        let state = unsafe { &mut *self.0.as_ptr() };
        if state.areas != areas {
            state.areas = areas;
            for hover in state.current.values_mut() {
                update_acceptance(&state.api, &state.areas, hover);
            }
        }
    }

    pub(crate) fn finish_delivery(&mut self, id: u64, accepted: bool) {
        // SAFETY: вызывается только из logic после Finished именно этого
        // transfer, т. е. чтение завершено и worker не владеет proxy.
        let state = unsafe { &mut *self.0.as_ptr() };
        if let Some(Transfer { offer, worker }) = state.transfers.remove(&id) {
            drop(worker);
            state.finish(offer, accepted);
        }
    }

    pub(crate) fn position(&self) -> Option<Pos2> {
        // SAFETY: читаем только на том же потоке, не вызывая dispatch.
        unsafe { self.0.as_ref() }
            .current
            .values()
            .max_by_key(|hover| hover.serial)
            .map(|hover| hover.position)
    }
}

impl Drop for WaylandDrop {
    fn drop(&mut self) {
        // SAFETY: это единственный возврат allocation, утёкшей в new;
        // State::drop снимает callbacks до освобождения памяти.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

impl State {
    fn listen(&mut self, proxy: Proxy, dispatcher: protocol::Dispatcher) -> bool {
        self.api.listen(proxy, dispatcher, self.callback_data)
    }

    fn bind(
        &self,
        name: u32,
        interface: &'static wayland_client::backend::protocol::Interface,
        version: u32,
    ) -> Option<Proxy> {
        let registry = self.registry?;
        let c_interface = interface.c_ptr?;
        self.api.construct(
            registry,
            wl_registry::REQ_BIND_OPCODE,
            interface,
            version,
            &mut [
                uint(name),
                string(c_interface.name),
                uint(version),
                new_id(),
            ],
        )
    }

    fn bind_devices(&mut self) {
        let Some((_, manager)) = self.manager else {
            return;
        };
        // Не держим заимствование seats при установке callback на нашем proxy.
        let unbound: Vec<_> = self
            .seats
            .iter()
            .filter(|(name, _)| !self.devices.values().any(|owner| owner == *name))
            .map(|(&name, &seat)| (name, seat))
            .collect();
        for (name, seat) in unbound {
            let Some(device) = self.api.construct(
                manager,
                wl_data_device_manager::REQ_GET_DATA_DEVICE_OPCODE,
                WlDataDevice::interface(),
                self.api.version(manager),
                &mut [new_id(), object(Some(seat))],
            ) else {
                continue;
            };
            if self.listen(device, device_event) {
                self.devices.insert(device, name);
            } else {
                self.release_device(device);
            }
        }
    }

    fn release_device(&self, device: Proxy) {
        self.api.release(
            device,
            (self.api.version(device) >= wl_data_device::REQ_RELEASE_SINCE)
                .then_some(wl_data_device::REQ_RELEASE_OPCODE),
        );
    }

    fn forget_offer(&mut self, offer: Proxy) {
        if self.offers.remove(&offer).is_some() {
            self.api
                .release(offer, Some(wl_data_offer::REQ_DESTROY_OPCODE));
        }
    }

    fn leave(&mut self, device: Proxy) {
        if let Some(hover) = self.current.remove(&device) {
            self.forget_offer(hover.offer);
            self.repaint.request_repaint();
        }
    }

    fn remove_device(&mut self, device: Proxy) {
        self.leave(device);
        while let Some(offer) = self
            .offers
            .iter()
            .find_map(|(&proxy, offer)| (offer.device == device).then_some(proxy))
        {
            self.forget_offer(offer);
        }
        self.devices.remove(&device);
        self.release_device(device);
    }

    fn finish(&self, offer: Proxy, success: bool) {
        if success && self.api.version(offer) >= wl_data_offer::REQ_FINISH_SINCE {
            self.api
                .request(offer, wl_data_offer::REQ_FINISH_OPCODE, &mut []);
        }
        self.api
            .release(offer, Some(wl_data_offer::REQ_DESTROY_OPCODE));
    }

    fn begin_transfer(&mut self, device: Proxy) {
        let Some(Hover {
            offer,
            position,
            accepted,
            ..
        }) = self.current.remove(&device)
        else {
            return;
        };
        let Some(meta) = self.offers.remove(&offer) else {
            return;
        };
        if !accepted {
            self.finish(offer, false);
            self.repaint.request_repaint();
            return;
        }
        if self.events.len() >= MAX_EVENTS {
            self.saturated = true;
            self.finish(offer, false);
            self.repaint.request_repaint();
            return;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.events.push(DropEvent::Started { id, position });
        let result = if self.api.version(offer) >= wl_data_offer::REQ_FINISH_SINCE
            && meta.selected_action != COPY
        {
            Err(DropError::Invalid)
        } else if self.transfers.len() >= MAX_TRANSFERS {
            Err(DropError::Busy)
        } else {
            self.receive(id, offer)
        };
        if let Err(error) = result {
            self.finish(offer, false);
            self.events.push(DropEvent::Finished {
                id,
                paths: Err(error),
            });
        }
        self.repaint.request_repaint();
    }

    fn receive(&mut self, id: u64, offer: Proxy) -> Result<(), DropError> {
        let (reader, writer) = io::pipe().map_err(|_| DropError::Read)?;
        let cancel = Arc::clone(&self.cancel);
        let sender = self.sender.clone();
        let repaint = self.repaint.clone();
        let worker = thread::Builder::new()
            .name("msstudio-dnd-read".to_owned())
            .spawn(move || {
                let paths = payload::read_pipe(reader, &cancel);
                if sender.send(WorkerResult { id, paths }).is_ok() {
                    repaint.request_repaint();
                }
            })
            .map_err(|_| DropError::Read)?;
        // libwayland дублирует fd при маршалинге. Worker не получает ни
        // display, ни offer; finish/destructor всегда выполняются на UI.
        self.api.request(
            offer,
            wl_data_offer::REQ_RECEIVE_OPCODE,
            &mut [
                string(URI_LIST.as_ptr()),
                Arg {
                    h: writer.as_raw_fd(),
                },
            ],
        );
        self.transfers.insert(id, Transfer { offer, worker });
        Ok(())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // Закрытие write-end будит все ожидающие poll. Не оставляем worker
        // или proxy с callback pointer после освобождения State.
        drop(self.cancel_signal.take());
        for (_, transfer) in std::mem::take(&mut self.transfers) {
            let _ = transfer.worker.join();
            self.finish(transfer.offer, false);
        }
        for (device, _) in std::mem::take(&mut self.devices) {
            self.release_device(device);
        }
        for (offer, _) in self.offers.drain() {
            self.api
                .release(offer, Some(wl_data_offer::REQ_DESTROY_OPCODE));
        }
        for (_, seat) in self.seats.drain() {
            self.api.release(seat, None); // wl_seat v1 не имеет release
        }
        if let Some((_, manager)) = self.manager.take() {
            self.api.release(manager, None);
        }
        if let Some(registry) = self.registry.take() {
            self.api.release(registry, None);
        }
    }
}

// SAFETY всех диспетчеров: C вызывает их на UI-потоке для принадлежащих
// State proxy. implementation — тот же Box<State>, пока proxy живы;
// union-поля соответствуют opcode в wayland.xml. Методы не читают сокет,
// не запускают dispatch и не сохраняют указатели на event arguments.
unsafe extern "C" fn registry_event(
    state: *const c_void,
    _: *mut c_void,
    opcode: u32,
    _: *const Message,
    args: *const Arg,
) -> c_int {
    let state = unsafe { &mut *state.cast_mut().cast::<State>() };
    match u16::try_from(opcode).unwrap_or(u16::MAX) {
        wl_registry::EVT_GLOBAL_OPCODE => {
            let (name, interface, version) =
                unsafe { ((*args).u, (*args.add(1)).s, (*args.add(2)).u) };
            if interface.is_null() || version == 0 {
                return 0;
            }
            let interface = unsafe { CStr::from_ptr(interface) };
            match interface.to_bytes() {
                b"wl_data_device_manager" if state.manager.is_none() => {
                    state.manager = state
                        .bind(
                            name,
                            WlDataDeviceManager::interface(),
                            version.min(DEVICE_VERSION),
                        )
                        .map(|proxy| (name, proxy));
                }
                b"wl_seat" if !state.seats.contains_key(&name) => {
                    if let Some(seat) = state.bind(name, WlSeat::interface(), 1) {
                        state.seats.insert(name, seat);
                    }
                }
                _ => return 0,
            }
            state.bind_devices();
        }
        wl_registry::EVT_GLOBAL_REMOVE_OPCODE => {
            let name = unsafe { (*args).u };
            if let Some(seat) = state.seats.remove(&name) {
                if let Some(device) = state
                    .devices
                    .iter()
                    .find_map(|(&device, &owner)| (owner == name).then_some(device))
                {
                    state.remove_device(device);
                }
                state.api.release(seat, None);
            }
            if state.manager.is_some_and(|(owner, _)| owner == name)
                && let Some((_, manager)) = state.manager.take()
            {
                state.api.release(manager, None);
            }
        }
        _ => {}
    }
    0
}

unsafe extern "C" fn offer_event(
    state: *const c_void,
    proxy: *mut c_void,
    opcode: u32,
    _: *const Message,
    args: *const Arg,
) -> c_int {
    let state = unsafe { &mut *state.cast_mut().cast::<State>() };
    if let Some(offer) = NonNull::new(proxy).and_then(|proxy| state.offers.get_mut(&proxy)) {
        match u16::try_from(opcode).unwrap_or(u16::MAX) {
            wl_data_offer::EVT_OFFER_OPCODE => {
                let mime = unsafe { (*args).s };
                if !mime.is_null() && unsafe { CStr::from_ptr(mime) } == URI_LIST {
                    offer.uri_list = true;
                }
            }
            wl_data_offer::EVT_ACTION_OPCODE => offer.selected_action = unsafe { (*args).u },
            _ => {}
        }
    }
    0
}

fn update_acceptance(api: &Api, areas: &[Rect], hover: &mut Hover) {
    let accepted = areas.iter().any(|rect| rect.contains(hover.position));
    if hover.accepted != accepted {
        hover.accepted = accepted;
        let mime = if accepted {
            URI_LIST.as_ptr()
        } else {
            std::ptr::null()
        };
        api.request(
            hover.offer,
            wl_data_offer::REQ_ACCEPT_OPCODE,
            &mut [uint(hover.serial), string(mime)],
        );
    }
}

fn point(x: i32, y: i32) -> Pos2 {
    // wl_fixed_t имеет восемь дробных битов. Координаты — логические
    // координаты поверхности, как и egui points при штатном zoom=1.
    pos2(x as f32 / 256., y as f32 / 256.)
}

unsafe extern "C" fn device_event(
    state: *const c_void,
    proxy: *mut c_void,
    opcode: u32,
    _: *const Message,
    args: *const Arg,
) -> c_int {
    let state = unsafe { &mut *state.cast_mut().cast::<State>() };
    let Some(device) = NonNull::new(proxy) else {
        return 0;
    };
    match u16::try_from(opcode).unwrap_or(u16::MAX) {
        wl_data_device::EVT_DATA_OFFER_OPCODE => {
            let Some(offer) = NonNull::new(unsafe { (*args).o.cast_mut() }) else {
                return 0;
            };
            if state.listen(offer, offer_event) {
                state.offers.insert(
                    offer,
                    Offer {
                        device,
                        uri_list: false,
                        selected_action: 0,
                    },
                );
            } else {
                state
                    .api
                    .release(offer, Some(wl_data_offer::REQ_DESTROY_OPCODE));
            }
        }
        wl_data_device::EVT_ENTER_OPCODE => {
            state.leave(device);
            let (serial, surface, x, y, offer) = unsafe {
                (
                    (*args).u,
                    (*args.add(1)).o,
                    (*args.add(2)).f,
                    (*args.add(3)).f,
                    (*args.add(4)).o,
                )
            };
            let Some(offer) = NonNull::new(offer.cast_mut()) else {
                return 0;
            };
            let Some(meta) = state.offers.get(&offer) else {
                return 0;
            };
            if surface != state.surface.as_ptr() || !meta.uri_list {
                state.api.request(
                    offer,
                    wl_data_offer::REQ_ACCEPT_OPCODE,
                    &mut [uint(serial), string(std::ptr::null())],
                );
                state.forget_offer(offer);
                return 0;
            }
            if state.api.version(offer) >= wl_data_offer::REQ_SET_ACTIONS_SINCE {
                state.api.request(
                    offer,
                    wl_data_offer::REQ_SET_ACTIONS_OPCODE,
                    &mut [uint(COPY), uint(COPY)],
                );
            }
            let mut hover = Hover {
                offer,
                position: point(x, y),
                serial,
                accepted: false,
            };
            // При Enter сообщаем MIME или явный отказ, затем меняем
            // его в Motion, если пересекли границу дерева.
            hover.accepted = state.areas.iter().any(|rect| rect.contains(hover.position));
            let mime = if hover.accepted {
                URI_LIST.as_ptr()
            } else {
                std::ptr::null()
            };
            state.api.request(
                offer,
                wl_data_offer::REQ_ACCEPT_OPCODE,
                &mut [uint(serial), string(mime)],
            );
            state.current.insert(device, hover);
            state.repaint.request_repaint();
        }
        wl_data_device::EVT_MOTION_OPCODE => {
            if let Some(hover) = state.current.get_mut(&device) {
                hover.position = unsafe { point((*args.add(1)).f, (*args.add(2)).f) };
                update_acceptance(&state.api, &state.areas, hover);
                state.repaint.request_repaint();
            }
        }
        wl_data_device::EVT_LEAVE_OPCODE => state.leave(device),
        wl_data_device::EVT_DROP_OPCODE => state.begin_transfer(device),
        wl_data_device::EVT_SELECTION_OPCODE => {
            if let Some(offer) = NonNull::new(unsafe { (*args).o.cast_mut() }) {
                // Этот device слушает DnD, а не буфер обмена.
                state.forget_offer(offer);
            }
        }
        _ => {}
    }
    0
}
