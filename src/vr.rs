use crate::ui::Canvas;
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
        w: c_uint,
        h: c_uint,
    ) -> *mut c_void;
    fn framevr_close(vr: *mut c_void);
    fn framevr_draw(vr: *mut c_void, target: c_int, pixels: *mut u8, w: c_uint, h: c_uint)
    -> c_int;
    fn framevr_pin(vr: *mut c_void, hand: c_int, visible: c_int) -> c_int;
    fn framevr_poll(vr: *mut c_void, x: *mut f32, y: *mut f32) -> c_int;
    fn framevr_keyboard(vr: *mut c_void, existing: *mut c_char) -> c_int;
    fn framevr_read_keyboard(vr: *mut c_void, out: *mut c_char, length: c_uint);
}

pub enum Event {
    Quit,
    Click(f32, f32),
    KeyboardDone,
    KeyboardClosed,
}
#[derive(Copy, Clone)]
pub enum Target {
    Wrist = 0,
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
        // The bridge only uses these strings during initialization.
        let ptr = unsafe {
            framevr_open(
                lib.as_ptr(),
                manifest.as_ptr(),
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

    pub fn pin(&mut self, right: bool, visible: bool) -> io::Result<()> {
        result(unsafe { framevr_pin(self.0.as_ptr(), right.into(), visible.into()) })
    }

    pub fn poll(&mut self) -> Option<Event> {
        let (mut x, mut y) = (0., 0.);
        match unsafe { framevr_poll(self.0.as_ptr(), &mut x, &mut y) } {
            1 => Some(Event::Quit),
            2 => Some(Event::Click(x, y)),
            3 => Some(Event::KeyboardDone),
            4 => Some(Event::KeyboardClosed),
            _ => None,
        }
    }

    pub fn keyboard(&mut self, existing: &str) -> io::Result<()> {
        let mut bytes = CString::new(existing)?.into_bytes_with_nul();
        result(unsafe { framevr_keyboard(self.0.as_ptr(), bytes.as_mut_ptr().cast()) })
    }

    pub fn read_keyboard(&mut self) -> String {
        let mut bytes = [0; 128];
        unsafe {
            framevr_read_keyboard(
                self.0.as_ptr(),
                bytes.as_mut_ptr().cast(),
                bytes.len() as u32,
            )
        };
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).into_owned()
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
