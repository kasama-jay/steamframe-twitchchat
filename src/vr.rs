use crate::{Anchor, Offset, ui::Canvas, vulkan};
use std::{
    ffi::{CString, c_char, c_int, c_uint, c_void},
    io,
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::NonNull,
};

unsafe extern "C" {
    fn framevr_open(
        library: *const c_char,
        manifest: *const c_char,
        registry: *const c_char,
        w: c_uint,
        h: c_uint,
    ) -> *mut c_void;
    fn framevr_close(vr: *mut c_void);
    fn framevr_vk_extensions(
        vr: *mut c_void,
        physical: u64,
        out: *mut c_char,
        len: c_uint,
    ) -> c_uint;
    fn framevr_vk_output(vr: *mut c_void, instance: u64) -> u64;
    fn framevr_vk_submit(vr: *mut c_void, texture: *const vulkan::Texture) -> c_int;
    fn framevr_clear_chat(vr: *mut c_void) -> c_int;
    fn framevr_draw(vr: *mut c_void, target: c_int, pixels: *mut u8, w: c_uint, h: c_uint)
    -> c_int;
    fn framevr_pin(
        vr: *mut c_void,
        anchor: c_int,
        x_cm: c_int,
        y_cm: c_int,
        visible: c_int,
    ) -> c_int;
    fn framevr_poll(vr: *mut c_void, x: *mut f32, y: *mut f32) -> c_int;
}

pub enum Event {
    Quit,
    Click(f32, f32),
}
#[derive(Copy, Clone)]
pub enum Target {
    Chat = 0,
    Dashboard = 1,
    Icon = 2,
}
pub struct Vr {
    ptr: NonNull<c_void>,
    gpu: Option<vulkan::Gpu>,
    animation_disabled: bool,
}

impl Vr {
    pub fn open(directory: &Path) -> io::Result<Self> {
        let lib = CString::new(directory.join("libopenvr_api.so").as_os_str().as_bytes())?;
        let manifest = CString::new(
            directory
                .join("twitchchat.vrmanifest")
                .as_os_str()
                .as_bytes(),
        )?;
        let registry = crate::config_home()?.join("openvr/openvrpaths.vrpath");
        let registry = CString::new(registry.as_os_str().as_bytes())?;
        // Call before starting any worker threads. The bridge may set an OpenVR
        // environment override and only borrows these strings during startup.
        let ptr = unsafe {
            framevr_open(
                lib.as_ptr(),
                manifest.as_ptr(),
                registry.as_ptr(),
                crate::ui::DASH_W as u32,
                crate::ui::DASH_H as u32,
            )
        };
        NonNull::new(ptr)
            .map(|ptr| Self {
                ptr,
                gpu: None,
                animation_disabled: false,
            })
            .ok_or_else(|| io::Error::other("SteamVR overlay setup failed; see OpenVR error above"))
    }

    pub fn draw(&mut self, target: Target, canvas: &mut Canvas) -> io::Result<()> {
        debug_assert_eq!(canvas.pixels.len(), canvas.width * canvas.height * 4);
        result(unsafe {
            framevr_draw(
                self.ptr.as_ptr(),
                target as c_int,
                canvas.pixels.as_mut_ptr(),
                canvas.width as u32,
                canvas.height as u32,
            )
        })
    }

    pub fn prepare_animation(&mut self) -> bool {
        if self.animation_disabled {
            return false;
        }
        if self.gpu.is_some() {
            return true;
        }
        let ptr = self.ptr.as_ptr();
        let gpu = vulkan::Gpu::open(
            |physical| {
                let len = unsafe { framevr_vk_extensions(ptr, physical, std::ptr::null_mut(), 0) };
                if len == 0 {
                    return Ok(Vec::new());
                }
                if len > 16_384 {
                    return Err(io::Error::other(
                        "OpenVR Vulkan extension list is too large",
                    ));
                }
                let mut bytes = vec![0; len as usize];
                let actual =
                    unsafe { framevr_vk_extensions(ptr, physical, bytes.as_mut_ptr().cast(), len) };
                if actual > len {
                    return Err(io::Error::other("OpenVR Vulkan extension list grew"));
                }
                vulkan::parse_extensions(&bytes)
            },
            |instance| unsafe { framevr_vk_output(ptr, instance) },
        );
        match gpu {
            Ok(gpu) => {
                self.gpu = Some(gpu);
                true
            }
            Err(e) => {
                eprintln!("Animated emotes unavailable; using still frames: {e}");
                self.animation_disabled = true;
                false
            }
        }
    }

    pub fn animation_active(&self) -> bool {
        self.gpu.is_some() && !self.animation_disabled
    }

    pub fn draw_chat(&mut self, canvas: &mut Canvas) -> io::Result<()> {
        if self.animation_active() {
            let ptr = self.ptr.as_ptr();
            let gpu = self.gpu.as_mut().unwrap();
            let (width, height) = (canvas.width as u32, canvas.height as u32);
            let attempt = (|| {
                if gpu.needs_resize(width, height) {
                    result(unsafe { framevr_clear_chat(ptr) })?;
                    gpu.retire()?;
                }
                let texture = gpu.upload(width, height, &canvas.pixels)?;
                result(unsafe { framevr_vk_submit(ptr, &texture) })
            })();
            let Err(error) = attempt else {
                return Ok(());
            };
            eprintln!("Animated emotes disabled after Vulkan upload error: {error}");
            // Keep Vulkan resources alive until VR shutdown even when falling
            // back: the compositor may still have a reference to the image.
            self.animation_disabled = true;
            let _ = unsafe { framevr_clear_chat(ptr) };
            return Err(error);
        }
        self.draw(Target::Chat, canvas)
    }

    pub fn pin(&mut self, anchor: Anchor, offset: Offset, visible: bool) -> io::Result<()> {
        result(unsafe {
            framevr_pin(
                self.ptr.as_ptr(),
                anchor as c_int,
                offset.x.into(),
                offset.y.into(),
                visible.into(),
            )
        })
    }

    pub fn poll(&mut self) -> Option<Event> {
        let (mut x, mut y) = (0., 0.);
        match unsafe { framevr_poll(self.ptr.as_ptr(), &mut x, &mut y) } {
            1 => Some(Event::Quit),
            2 => Some(Event::Click(x, y)),
            _ => None,
        }
    }
}

impl Drop for Vr {
    fn drop(&mut self) {
        unsafe { framevr_close(self.ptr.as_ptr()) };
    }
}

fn result(code: c_int) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("OpenVR error {code}")))
    }
}
