//! The phone on its cable, through Windows' own access to phones (the one Explorer uses for photos).
//! No driver, no developer setting, and no network, so nobody's internet changes.

use std::io;
use yeet_core::cable::{Long, Shelf};

/// Where the phone app keeps its side, from the top of the phone's storage.
#[cfg(windows)]
const PATH: [&str; 4] = ["Android", "media", "app.carry.sync", "cable"];

/// Why a device that opened is of no use.
#[derive(Debug)]
pub enum Missing {
    /// It shows no storage, or an empty one: nobody pressed Allow yet, or it only charges.
    Storage,
    Folder(String),
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc,
    };
    use std::time::{Duration, Instant};
    use windows::{
        core::{Interface, HSTRING, PCWSTR, PWSTR},
        Win32::{
            Devices::PortableDevices::*,
            Foundation::PROPERTYKEY,
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, IStream, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STGC_DEFAULT, STGM_READ,
            },
        },
    };

    fn bad(e: windows::core::Error) -> io::Error {
        io::Error::other(format!("{} ({:#x})", e.message(), e.code().0))
    }
    fn com() {
        // Fine to call again on the same thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }
    /// Copies the text out and frees what COM gave us.
    unsafe fn take(p: PWSTR) -> String {
        if p.is_null() {
            return String::new();
        }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }

    /// What is plugged in right now. Cheap: talks to no device.
    pub fn plugged() -> Vec<String> {
        com();
        unsafe {
            let Ok(m) = CoCreateInstance::<_, IPortableDeviceManager>(&PortableDeviceManager, None, CLSCTX_INPROC_SERVER) else { return vec![] };
            let _ = m.RefreshDeviceList();
            let mut n = 0u32;
            if m.GetDevices(std::ptr::null_mut(), &mut n).is_err() || n == 0 {
                return vec![];
            }
            let mut v = vec![PWSTR::null(); n as usize];
            if m.GetDevices(v.as_mut_ptr(), &mut n).is_err() {
                return vec![];
            }
            v.into_iter().map(|p| take(p)).filter(|s| !s.is_empty()).collect()
        }
    }

    /// Like "Galaxy A06". For the log.
    pub fn name(id: &str) -> String {
        com();
        unsafe {
            let Ok(m) = CoCreateInstance::<_, IPortableDeviceManager>(&PortableDeviceManager, None, CLSCTX_INPROC_SERVER) else { return String::new() };
            let id = HSTRING::from(id);
            let mut b = [0u16; 128];
            let mut n = b.len() as u32;
            if m.GetDeviceFriendlyName(&id, PWSTR(b.as_mut_ptr()), &mut n).is_err() {
                n = b.len() as u32;
                if m.GetDeviceDescription(&id, PWSTR(b.as_mut_ptr()), &mut n).is_err() {
                    return "no name".into();
                }
            }
            String::from_utf16_lossy(&b).trim_end_matches('\0').chars().filter(|c| !c.is_control()).take(40).collect()
        }
    }

    pub struct Phone {
        _dev: IPortableDevice,
        content: IPortableDeviceContent,
        folder: HSTRING,
        /// Bytes the phone took, ever.
        moved: Arc<AtomicU64>,
        /// The block size Windows asks for.
        step: Arc<AtomicU64>,
    }
    /// A file on its way to the phone.
    struct Growing {
        s: IStream,
        step: usize,
        moved: Arc<AtomicU64>,
        ended: bool,
    }
    impl Long for Growing {
        fn write(&mut self, data: &[u8]) -> io::Result<()> {
            for c in data.chunks(self.step) {
                let mut at = 0;
                while at < c.len() {
                    let mut n = 0u32;
                    // SAFETY: the pointer and length belong to `c`.
                    unsafe { self.s.Write(c[at..].as_ptr() as _, (c.len() - at) as u32, Some(&mut n)) }.ok().map_err(bad)?;
                    if n == 0 {
                        return Err(io::ErrorKind::WriteZero.into());
                    }
                    at += n as usize;
                    self.moved.fetch_add(n as u64, Relaxed);
                }
            }
            Ok(())
        }
        fn end(mut self: Box<Self>) -> io::Result<()> {
            self.ended = true;
            unsafe { self.s.Commit(STGC_DEFAULT) }.map_err(bad)
        }
    }
    impl Drop for Growing {
        fn drop(&mut self) {
            if !self.ended {
                // Without this the phone would wait for the rest, and answer nothing else.
                if let Ok(d) = self.s.cast::<IPortableDeviceDataStream>() {
                    let _ = unsafe { d.Cancel() };
                }
            }
        }
    }
    // SAFETY: made from the free-threaded class, which Windows allows on any thread.
    unsafe impl Send for Phone {}
    unsafe impl Sync for Phone {}

    /// Name of one object and its id.
    unsafe fn children(c: &IPortableDeviceContent, parent: &HSTRING) -> windows::core::Result<Vec<(String, HSTRING)>> {
        let list = c.EnumObjects(0, PCWSTR(parent.as_ptr()), None)?;
        let props = c.Properties()?;
        let keys: IPortableDeviceKeyCollection = CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER)?;
        keys.Add(&WPD_OBJECT_ORIGINAL_FILE_NAME)?;
        keys.Add(&WPD_OBJECT_NAME)?;
        let mut out = vec![];
        loop {
            let mut ids = [PWSTR::null(); 32];
            let mut got = 0u32;
            let _ = list.Next(&mut ids, &mut got);
            if got == 0 {
                return Ok(out);
            }
            for p in ids.into_iter().take(got as usize) {
                let id = HSTRING::from(take(p));
                let Ok(v) = props.GetValues(PCWSTR(id.as_ptr()), &keys) else { continue };
                let name = |k: &PROPERTYKEY| v.GetStringValue(k).map(|p| take(p)).ok().filter(|s| !s.is_empty());
                if let Some(n) = name(&WPD_OBJECT_ORIGINAL_FILE_NAME).or_else(|| name(&WPD_OBJECT_NAME)) {
                    out.push((n, id));
                }
            }
        }
    }

    impl Phone {
        /// Err: can't be opened. Ok(Err): opened, but no Yeet there, with what was missing.
        /// Otherwise the start of the phone's id, as its app left it, and the phone.
        pub fn open(id: &str) -> io::Result<Result<(String, Self), Missing>> {
            com();
            unsafe {
                let info: IPortableDeviceValues = CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER).map_err(bad)?;
                info.SetStringValue(&WPD_CLIENT_NAME, &HSTRING::from("Yeet")).map_err(bad)?;
                info.SetUnsignedIntegerValue(&WPD_CLIENT_MAJOR_VERSION, 1).map_err(bad)?;
                info.SetUnsignedIntegerValue(&WPD_CLIENT_MINOR_VERSION, 0).map_err(bad)?;
                info.SetUnsignedIntegerValue(&WPD_CLIENT_REVISION, 0).map_err(bad)?;
                const IMPERSONATE: u32 = 2 << 16;
                info.SetUnsignedIntegerValue(&WPD_CLIENT_SECURITY_QUALITY_OF_SERVICE, IMPERSONATE).map_err(bad)?;
                let dev: IPortableDevice = CoCreateInstance(&PortableDeviceFTM, None, CLSCTX_INPROC_SERVER).map_err(bad)?;
                dev.Open(&HSTRING::from(id), &info).map_err(bad)?;
                let content = dev.Content().map_err(bad)?;
                let mut lost = Missing::Storage;
                'store: for (name, store) in children(&content, &HSTRING::from("DEVICE")).map_err(bad)? {
                    let (mut at, mut path) = (store, name);
                    for want in PATH {
                        let here = children(&content, &at).map_err(bad)?;
                        let n = here.len();
                        match here.into_iter().find(|c| c.0.eq_ignore_ascii_case(want)) {
                            Some(c) => at = c.1,
                            None => {
                                if n == 0 && path.find('/').is_none() {
                                    continue 'store;
                                }
                                lost = Missing::Folder(format!("{path} has {n} things in it, but no {want}"));
                                continue 'store;
                            }
                        }
                        path = format!("{path}/{want}");
                    }
                    let who = children(&content, &at).map_err(bad)?.into_iter().find_map(|c| c.0.strip_prefix("id-").map(String::from));
                    if let Some(w) = who {
                        return Ok(Ok((w, Phone { _dev: dev, content, folder: at, moved: Default::default(), step: Default::default() })));
                    }
                    lost = Missing::Folder(format!("{path} has no id file"));
                }
                Ok(Err(lost))
            }
        }
    }

    impl Phone {
        fn make(&self, name: &str, size: u64) -> io::Result<Growing> {
            com();
            unsafe {
                let v: IPortableDeviceValues = CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER).map_err(bad)?;
                let n = HSTRING::from(name);
                v.SetStringValue(&WPD_OBJECT_PARENT_ID, &self.folder).map_err(bad)?;
                v.SetStringValue(&WPD_OBJECT_NAME, &n).map_err(bad)?;
                v.SetStringValue(&WPD_OBJECT_ORIGINAL_FILE_NAME, &n).map_err(bad)?;
                v.SetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE, size).map_err(bad)?;
                v.SetGuidValue(&WPD_OBJECT_FORMAT, &WPD_OBJECT_FORMAT_UNSPECIFIED).map_err(bad)?;
                v.SetGuidValue(&WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_UNSPECIFIED).map_err(bad)?;
                let (mut s, mut step, mut cookie) = (None::<IStream>, 0u32, PWSTR::null());
                self.content.CreateObjectWithPropertiesAndData(&v, &mut s, &mut step, &mut cookie).map_err(bad)?;
                take(cookie);
                let s = s.ok_or_else(|| io::Error::other("no stream"))?;
                self.step.store(step as u64, Relaxed);
                Ok(Growing { s, step: (step as usize).max(256 * 1024), moved: self.moved.clone(), ended: false })
            }
        }
    }

    impl Shelf for Phone {
        fn put(&self, name: &str, data: &[u8]) -> io::Result<()> {
            let mut f = self.make(name, data.len() as u64)?;
            f.write(data)?;
            Box::new(f).end()
        }

        fn begin(&self, name: &str, total: u64) -> Option<io::Result<Box<dyn Long>>> {
            Some(self.make(name, total).map(|f| Box::new(f) as Box<dyn Long>))
        }

        fn moved(&self) -> u64 {
            self.moved.load(Relaxed)
        }

        fn note(&self) -> String {
            format!(", in blocks of {} KB", self.step.load(Relaxed) / 1024)
        }

        fn get(&self, name: &str) -> io::Result<Vec<u8>> {
            com();
            unsafe {
                // The phone tells Windows about new files a moment after they're there.
                let end = Instant::now() + Duration::from_secs(6);
                let id = loop {
                    if let Some(c) = children(&self.content, &self.folder).map_err(bad)?.into_iter().find(|c| c.0 == name) {
                        break c.1;
                    }
                    if Instant::now() > end {
                        return Err(io::Error::other("Windows didn't see the phone's file"));
                    }
                    std::thread::sleep(Duration::from_millis(120));
                };
                let r = self.content.Transfer().map_err(bad)?;
                let (mut step, mut s) = (0u32, None::<IStream>);
                r.GetStream(&id, &WPD_RESOURCE_DEFAULT, STGM_READ.0, &mut step, &mut s).map_err(bad)?;
                let s = s.ok_or_else(|| io::Error::other("no stream"))?;
                let mut out = Vec::new();
                let mut b = vec![0u8; (step as usize).max(256 * 1024)];
                loop {
                    let mut n = 0u32;
                    s.Read(b.as_mut_ptr() as _, b.len() as u32, Some(&mut n)).ok().map_err(bad)?;
                    if n == 0 {
                        return Ok(out);
                    }
                    out.extend_from_slice(&b[..n as usize]);
                    if out.len() > yeet_core::cable::PACK_LIMIT {
                        return Err(io::Error::other("pack too big"));
                    }
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn plugged() -> Vec<String> {
        vec![]
    }
    pub fn name(_: &str) -> String {
        String::new()
    }
    pub struct Phone;
    impl Phone {
        pub fn open(_: &str) -> io::Result<Result<(String, Self), Missing>> {
            Ok(Err(Missing::Storage))
        }
    }
    impl Shelf for Phone {
        fn put(&self, _: &str, _: &[u8]) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn get(&self, _: &str) -> io::Result<Vec<u8>> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

pub use imp::{name, plugged, Phone};

/// How long one file of this size takes, step by step, in words for the log. And bytes a second.
pub fn time_one(p: &Phone, name: &str, mb: usize) -> io::Result<(String, u64)> {
    use std::time::Instant;
    let block = vec![7u8; 1 << 20];
    let t = Instant::now();
    let mut f = p.begin(name, (mb as u64) << 20).ok_or(io::ErrorKind::Unsupported)??;
    let start = t.elapsed();
    let mut worst = 0;
    for _ in 0..mb {
        let t = Instant::now();
        f.write(&block)?;
        worst = worst.max(t.elapsed().as_millis());
    }
    let wrote = t.elapsed();
    f.end()?;
    let all = t.elapsed();
    let rate = ((mb as u64) << 20) * 1000 / (all.as_millis() as u64).max(1);
    Ok((format!("one file of {mb} MB to the phone: {} ms to start, {} ms to write (slowest MB {worst} ms), {} ms to finish, {} KB/s{}", start.as_millis(), (wrote - start).as_millis(), (all - wrote).as_millis(), rate / 1000, p.note()), rate))
}
