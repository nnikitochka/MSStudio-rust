//! Минимальный ABI-адаптер libwayland-client. Ни один вызов не читает
//! wl_display и не забирает ownership очереди или wl_surface winit.

use std::{
    ffi::{c_char, c_int, c_void},
    ptr::NonNull,
};

use libloading::Library;
use wayland_client::backend::protocol::{Interface, wl_interface};
pub(super) use wayland_client::backend::protocol::{wl_argument as Arg, wl_message as Message};

pub(super) type Proxy = NonNull<c_void>;
pub(super) type Dispatcher =
    unsafe extern "C" fn(*const c_void, *mut c_void, u32, *const Message, *const Arg) -> c_int;

pub(super) struct Api {
    _library: Library,
    get_queue: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    wrap: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    destroy_wrapper: unsafe extern "C" fn(*mut c_void),
    set_queue: unsafe extern "C" fn(*mut c_void, *mut c_void),
    add_dispatcher:
        unsafe extern "C" fn(*mut c_void, Dispatcher, *const c_void, *mut c_void) -> c_int,
    version: unsafe extern "C" fn(*mut c_void) -> u32,
    marshal: unsafe extern "C" fn(
        *mut c_void,
        u32,
        *const wl_interface,
        u32,
        u32,
        *mut Arg,
    ) -> *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
}

const DESTROY_REQUEST: u32 = 1;

impl Api {
    pub(super) fn load() -> Option<Self> {
        // SAFETY: имена и сигнатуры соответствуют публичному ABI
        // libwayland-client; Library живёт дольше функций и всех наших proxy.
        unsafe {
            let library = Library::new("libwayland-client.so.0").ok()?;
            Some(Self {
                get_queue: *library.get(b"wl_proxy_get_queue\0").ok()?,
                wrap: *library.get(b"wl_proxy_create_wrapper\0").ok()?,
                destroy_wrapper: *library.get(b"wl_proxy_wrapper_destroy\0").ok()?,
                set_queue: *library.get(b"wl_proxy_set_queue\0").ok()?,
                add_dispatcher: *library.get(b"wl_proxy_add_dispatcher\0").ok()?,
                version: *library.get(b"wl_proxy_get_version\0").ok()?,
                marshal: *library.get(b"wl_proxy_marshal_array_flags\0").ok()?,
                destroy: *library.get(b"wl_proxy_destroy\0").ok()?,
                _library: library,
            })
        }
    }

    /// # Safety
    /// Оба handle живые, от одного winit-окна на текущем UI-потоке.
    pub(super) unsafe fn registry(
        &self,
        display: Proxy,
        surface: Proxy,
        interface: &'static Interface,
        opcode: u16,
    ) -> Option<Proxy> {
        // Дочерние proxy наследуют C-очередь временной обёртки. Реальные
        // display/surface принадлежат winit и остаются нетронутыми.
        let queue = NonNull::new(unsafe { (self.get_queue)(surface.as_ptr()) })?;
        let wrapper = NonNull::new(unsafe { (self.wrap)(display.as_ptr()) })?;
        unsafe { (self.set_queue)(wrapper.as_ptr(), queue.as_ptr()) };
        let registry = self.construct(wrapper, opcode, interface, 1, &mut [new_id()]);
        unsafe { (self.destroy_wrapper)(wrapper.as_ptr()) };
        registry
    }

    pub(super) fn construct(
        &self,
        parent: Proxy,
        opcode: u16,
        interface: &'static Interface,
        version: u32,
        args: &mut [Arg],
    ) -> Option<Proxy> {
        let c_interface = interface.c_ptr?;
        // SAFETY: внутренние call sites передают живой proxy и аргументы
        // по сгенерированным сигнатурам Wayland (включая new_id placeholder).
        NonNull::new(unsafe {
            (self.marshal)(
                parent.as_ptr(),
                opcode.into(),
                c_interface,
                version,
                0,
                args.as_mut_ptr(),
            )
        })
    }

    pub(super) fn listen(&self, proxy: Proxy, dispatch: Dispatcher, state: *mut c_void) -> bool {
        // SAFETY: state живёт в Box вплоть до уничтожения всех proxy
        // с этим диспетчером. Callback не вызывает чтение/dispatch очереди.
        unsafe { (self.add_dispatcher)(proxy.as_ptr(), dispatch, state, std::ptr::null_mut()) == 0 }
    }

    pub(super) fn version(&self, proxy: Proxy) -> u32 {
        // SAFETY: proxy живёт в State; доступ только на потоке окна.
        unsafe { (self.version)(proxy.as_ptr()) }
    }

    pub(super) fn request(&self, proxy: Proxy, opcode: u16, args: &mut [Arg]) {
        // SAFETY: запрос, версия и аргументы согласованы с протоколом.
        unsafe {
            (self.marshal)(
                proxy.as_ptr(),
                opcode.into(),
                std::ptr::null(),
                self.version(proxy),
                0,
                args.as_mut_ptr(),
            )
        };
    }

    pub(super) fn release(&self, proxy: Proxy, request: Option<u16>) {
        // SAFETY: State удалил живой proxy из своих таблиц. Флаг DESTROY
        // завершает proxy атомарно с отправкой destructor request.
        unsafe {
            if let Some(opcode) = request {
                (self.marshal)(
                    proxy.as_ptr(),
                    opcode.into(),
                    std::ptr::null(),
                    self.version(proxy),
                    DESTROY_REQUEST,
                    std::ptr::null_mut(),
                );
            } else {
                (self.destroy)(proxy.as_ptr());
            }
        }
    }
}

pub(super) const fn new_id() -> Arg {
    object(None)
}

pub(super) const fn object(proxy: Option<Proxy>) -> Arg {
    Arg {
        o: match proxy {
            Some(proxy) => proxy.as_ptr(),
            None => std::ptr::null(),
        },
    }
}

pub(super) const fn string(value: *const c_char) -> Arg {
    Arg { s: value }
}

pub(super) const fn uint(value: u32) -> Arg {
    Arg { u: value }
}
