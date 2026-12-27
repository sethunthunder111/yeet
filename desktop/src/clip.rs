//! Watching and setting the laptop's clipboard.

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

pub enum Clip {
    Text(String),
    /// PNG bytes.
    Image(Vec<u8>),
}

/// Text above this is almost never a copy someone wants on their phone.
const MAX_TEXT: usize = 2 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct Clipboard {
    /// What we last put there or sent, so it doesn't bounce back and forth.
    last: Arc<Mutex<Option<blake3::Hash>>>,
}

fn sig_text(t: &str) -> blake3::Hash {
    blake3::hash(t.replace("\r\n", "\n").as_bytes())
}
/// Hash of the pixels: Windows hands images back re-encoded.
fn sig_image(w: usize, h: usize, rgba: &[u8]) -> blake3::Hash {
    let mut x = blake3::Hasher::new();
    x.update(&(w as u64).to_le_bytes()).update(&(h as u64).to_le_bytes());
    for p in rgba.chunks_exact(4) {
        x.update(&p[..3]);
    }
    x.finalize()
}

/// The clipboard is shared: another program may hold it for a moment.
fn patient<T>(mut f: impl FnMut() -> Option<T>) -> Option<T> {
    for i in 0..8 {
        if let Some(t) = f() {
            return Some(t);
        }
        thread::sleep(Duration::from_millis(15 << i.min(4)));
    }
    None
}

pub fn encode(w: usize, h: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w as u32, h as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    e.write_header().ok()?.write_image_data(rgba).ok()?;
    Some(out)
}

pub fn decode(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut d = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), png::Limits { bytes: 256 << 20 });
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().ok()?;
    let (w, h) = (r.info().width as usize, r.info().height as usize);
    // 16K x 8K is far beyond any screen. A tiny file can claim a huge picture.
    if w * h > 134_217_728 {
        return None;
    }
    let mut buf = vec![0; r.output_buffer_size()?];
    let i = r.next_frame(&mut buf).ok()?;
    buf.truncate(i.buffer_size());
    let rgba = match i.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        _ => return None,
    };
    (rgba.len() == w * h * 4).then_some((w, h, rgba))
}

impl Clipboard {
    pub fn set_text(&self, t: &str) -> bool {
        *self.last.lock().unwrap() = Some(sig_text(t));
        patient(|| arboard::Clipboard::new().ok()?.set_text(t).ok()).is_some()
    }

    /// Something the phone's app marked as private. Stays out of Windows' clipboard history and cloud.
    pub fn set_secret(&self, t: &str) -> bool {
        *self.last.lock().unwrap() = Some(sig_text(t));
        patient(|| {
            let mut c = arboard::Clipboard::new().ok()?;
            let s = c.set();
            #[cfg(windows)]
            let s = {
                use arboard::SetExtWindows;
                s.exclude_from_cloud().exclude_from_history()
            };
            s.text(t).ok()
        })
        .is_some()
    }

    pub fn set_image(&self, bytes: &[u8]) -> bool {
        let Some((w, h, rgba)) = decode(bytes) else { return false };
        *self.last.lock().unwrap() = Some(sig_image(w, h, &rgba));
        patient(|| {
            let i = arboard::ImageData { width: w, height: h, bytes: (&rgba[..]).into() };
            arboard::Clipboard::new().ok()?.set_image(i).ok()
        })
        .is_some()
    }

    /// Read what is there now. `fresh`: only if it isn't what we saw last.
    pub fn read(&self, fresh: bool) -> Option<Clip> {
        if has_files() {
            return None;
        }
        let mut c = patient(|| arboard::Clipboard::new().ok())?;
        // Office apps offer a picture of the text too. The text is what people mean.
        if let Ok(t) = c.get_text() {
            if !t.is_empty() {
                if t.len() > MAX_TEXT {
                    return None;
                }
                return self.is_new(sig_text(&t), fresh).then_some(Clip::Text(t));
            }
        }
        let i = c.get_image().ok()?;
        if !self.is_new(sig_image(i.width, i.height, &i.bytes), fresh) {
            return None;
        }
        encode(i.width, i.height, &i.bytes).map(Clip::Image)
    }

    fn is_new(&self, s: blake3::Hash, fresh: bool) -> bool {
        let mut l = self.last.lock().unwrap();
        let new = *l != Some(s);
        *l = Some(s);
        new || !fresh
    }

    /// Call `f` for every new copy, for as long as the app runs.
    pub fn watch(&self, on: impl Fn() -> bool + Send + 'static, f: impl Fn(Clip) + Send + 'static) {
        let me = self.clone();
        thread::spawn(move || {
            let mut mark = change_mark();
            // Whatever was copied before the app started stays private.
            let _ = me.read(true);
            loop {
                thread::sleep(Duration::from_millis(250));
                let now = change_mark();
                if now == mark && now.is_some() {
                    continue;
                }
                mark = now;
                if !on() || is_private() {
                    continue;
                }
                // Programs often write several formats one after another.
                thread::sleep(Duration::from_millis(60));
                if let Some(c) = me.read(true) {
                    f(c);
                }
            }
        });
    }
}

#[cfg(windows)]
fn change_mark() -> Option<u32> {
    clipboard_win::raw::seq_num().map(|n| n.get())
}
#[cfg(not(windows))]
fn change_mark() -> Option<u32> {
    None
}

/// Password managers mark their copies. Those never leave the laptop.
#[cfg(windows)]
fn is_private() -> bool {
    use clipboard_win::{raw, register_format};
    let has = |n: &str| register_format(n).is_some_and(|f| raw::is_format_avail(f.get()));
    if has("ExcludeClipboardContentFromMonitorProcessing") || has("Clipboard Viewer Ignore") {
        return true;
    }
    ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"].iter().any(|n| {
        has(n)
            && patient(|| {
                let _c = clipboard_win::Clipboard::new().ok()?;
                let mut v = Vec::new();
                raw::get_vec(register_format(n)?.get(), &mut v).ok()?;
                Some(v.first() == Some(&0))
            })
            .unwrap_or(true)
    })
}
#[cfg(not(windows))]
fn is_private() -> bool {
    false
}

#[cfg(windows)]
fn has_files() -> bool {
    clipboard_win::raw::is_format_avail(clipboard_win::formats::CF_HDROP)
}
#[cfg(not(windows))]
fn has_files() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_round_trip() {
        let px: Vec<u8> = (0..40 * 30 * 4).map(|i| if i % 4 == 3 { 255 } else { (i * 7 % 251) as u8 }).collect();
        assert_eq!(decode(&encode(40, 30, &px).unwrap()).unwrap(), (40, 30, px));
        assert!(decode(b"not a picture").is_none());
    }
}
