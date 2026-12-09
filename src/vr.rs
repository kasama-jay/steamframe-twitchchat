use crate::{Anchor, Offset, ui::Canvas};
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
pub struct Vr(NonNull<c_void>);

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
            .map(Self)
            .ok_or_else(|| io::Error::other("SteamVR overlay setup failed; see OpenVR error above"))
    }

    pub fn draw(&mut self, target: Target, canvas: &mut Canvas) -> io::Result<()> {
        debug_assert_eq!(canvas.pixels.len(), canvas.width * canvas.height * 4);
        result(unsafe {
            framevr_draw(
                self.0.as_ptr(),
                target as c_int,
                canvas.pixels.as_mut_ptr(),
                canvas.width as u32,
                canvas.height as u32,
            )
        })
    }

    pub fn pin(&mut self, anchor: Anchor, offset: Offset, visible: bool) -> io::Result<()> {
        result(unsafe {
            framevr_pin(
                self.0.as_ptr(),
                anchor as c_int,
                offset.x.into(),
                offset.y.into(),
                visible.into(),
            )
        })
    }

    pub fn poll(&mut self) -> Option<Event> {
        let (mut x, mut y) = (0., 0.);
        match unsafe { framevr_poll(self.0.as_ptr(), &mut x, &mut y) } {
            1 => Some(Event::Quit),
            2 => Some(Event::Click(x, y)),
            _ => None,
        }
    }
}

impl Drop for Vr {
    fn drop(&mut self) {
        unsafe { framevr_close(self.0.as_ptr()) };
    }
}

fn result(code: c_int) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("OpenVR error {code}")))
    }
}
