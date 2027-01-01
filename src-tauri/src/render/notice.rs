//! Reads FL Studio's "Problems loading the project" notice. FL Studio paints the names of the
//! plugins and the samples on it, and no window text, log or file has them, so this takes a
//! picture of the notice and gives it to the text recognition of Windows. Nothing leaves this PC.
use super::{
    missing::{self, Missing, Reading, Word},
    win32::OnDesktop,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
        BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    },
    Storage::Xps::PrintWindow,
    System::StationsAndDesktops::HDESK,
    UI::WindowsAndMessaging::{GetWindowRect, IsWindow},
};

/// The notice waits this long at most; then the render goes on without the names.
const LIMIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 8 });
/// A notice that says the same twice after this long is not still being drawn.
const SETTLED: Duration = Duration::from_millis(1200);
const PAUSE: Duration = Duration::from_millis(120);

/// A thread that reads one notice. The loop that looks after FL Studio never waits for it.
pub(super) struct Reader {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Missing>>,
}

impl Reader {
    /// `desktop` is the private desktop of the window; null when it is on the desktop of the user.
    pub(super) fn start(window: HWND, desktop: HDESK) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (window, desktop) = (window as usize, desktop as usize);
        let thread = std::thread::Builder::new()
            .name("fl-notice".into())
            .spawn(move || {
                let desktop = desktop as HDESK;
                let on_desktop = (!desktop.is_null()).then(|| OnDesktop::enter(desktop));
                let missing = match on_desktop {
                    Some(None) => Missing::default(),
                    _ => follow(window as HWND, &stopped),
                };
                drop(on_desktop);
                missing
            })
            .ok();
        Self { stop, thread }
    }

    pub(super) fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// What the notice said so far. Waits for the picture that is being read.
    pub(super) fn end(mut self) -> Missing {
        self.stop.store(true, Ordering::Release);
        let thread = self.thread.take();
        thread
            .and_then(|thread| thread.join().ok())
            .unwrap_or_default()
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn follow(window: HWND, stop: &AtomicBool) -> Missing {
    let Some(engine) = engine() else {
        return Missing::default();
    };
    let started = Instant::now();
    let names = |reading: &Reading| reading.missing.plugins.len() + reading.missing.samples.len();
    let (mut best, mut last) = (Reading::default(), None);
    loop {
        let reading = photo(window).and_then(|photo| recognize(&engine, &photo).ok());
        if let Some(reading) = reading {
            if reading.whole {
                return reading.missing;
            }
            let settled = started.elapsed() >= SETTLED && last.as_ref() == Some(&reading);
            if names(&reading) >= names(&best) {
                best = reading.clone();
            }
            if settled {
                return best.missing;
            }
            last = Some(reading);
        }
        if stop.load(Ordering::Acquire)
            || started.elapsed() >= LIMIT
            || unsafe { IsWindow(window) } == 0
        {
            return best.missing;
        }
        std::thread::sleep(PAUSE);
    }
}

/// The text recognition of Windows, in a language of the user or in any that is installed.
fn engine() -> Option<OcrEngine> {
    OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let languages = OcrEngine::AvailableRecognizerLanguages()?;
            OcrEngine::TryCreateFromLanguage(&languages.GetAt(0)?)
        })
        .ok()
}

/// One byte of light for each pixel, from the top left.
struct Photo {
    width: usize,
    height: usize,
    light: Vec<u8>,
}

/// A picture of the window, even behind others, outside the screen or on the private desktop.
fn photo(window: HWND) -> Option<Photo> {
    const PW_CLIENT_AND_FRAME: u32 = 0;
    const PW_RENDERFULLCONTENT: u32 = 2;
    let mut area = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(window, &mut area) } == 0 {
        return None;
    }
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return None;
    }
    [PW_RENDERFULLCONTENT, PW_CLIENT_AND_FRAME]
        .into_iter()
        .find_map(|flag| unsafe { print(window, width, height, flag) })
}

/// None when Windows did not draw the window, which leaves the picture in one color.
unsafe fn print(window: HWND, width: i32, height: i32, flag: u32) -> Option<Photo> {
    unsafe {
        let canvas = CreateCompatibleDC(std::ptr::null_mut());
        if canvas.is_null() {
            return None;
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            canvas,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        let mut light = Vec::new();
        if !bitmap.is_null() && !bits.is_null() {
            let before = SelectObject(canvas, bitmap);
            if PrintWindow(window, canvas, flag) != 0 {
                GdiFlush();
                let pixels = width as usize * height as usize;
                // SAFETY: the bitmap has four bytes for each pixel and lives until DeleteObject.
                let bytes = std::slice::from_raw_parts(bits as *const u8, pixels * 4);
                light = bytes
                    .chunks_exact(4)
                    .map(|p| ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8) as u8)
                    .collect();
            }
            SelectObject(canvas, before);
        }
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        DeleteDC(canvas);
        light.iter().any(|&p| p != light[0]).then_some(Photo {
            width: width as usize,
            height: height as usize,
            light,
        })
    }
}

/// The letters of the notice are 9 pixels high, and the recognition needs about 30.
const LARGER: usize = 3;

fn recognize(engine: &OcrEngine, photo: &Photo) -> windows::core::Result<Reading> {
    let largest = OcrEngine::MaxImageDimension()? as usize;
    let times = (largest / photo.width.max(photo.height).max(1)).clamp(1, LARGER);
    let large = enlarge(photo, times);
    let writer = DataWriter::new()?;
    writer.WriteBytes(&large.light)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        large.width as i32,
        large.height as i32,
    )?;
    let times = times as f32;
    let mut words = Vec::new();
    for line in engine.RecognizeAsync(&bitmap)?.join()?.Lines()? {
        for word in line.Words()? {
            let place = word.BoundingRect()?;
            words.push(Word {
                text: word.Text()?.to_string_lossy(),
                x: place.X / times,
                y: place.Y / times,
                height: place.Height / times,
            });
        }
    }
    Ok(missing::read(&words, photo.width as f32))
}

/// Enlarges with soft curves (Catmull-Rom), first across and then down.
fn enlarge(photo: &Photo, times: usize) -> Photo {
    if times <= 1 {
        return Photo {
            light: photo.light.clone(),
            ..*photo
        };
    }
    // The four nearest pixels and their weights, for each of the `times` places in a pixel.
    let weights: Vec<(isize, [f32; 4])> = (0..times)
        .map(|n| {
            let at = (n as f32 + 0.5) / times as f32 - 0.5;
            let first = at.floor();
            let t = at - first;
            let (t2, t3) = (t * t, t * t * t);
            let weights = [
                (-t3 + 2.0 * t2 - t) / 2.0,
                (3.0 * t3 - 5.0 * t2 + 2.0) / 2.0,
                (-3.0 * t3 + 4.0 * t2 + t) / 2.0,
                (t3 - t2) / 2.0,
            ];
            (first as isize - 1, weights)
        })
        .collect();
    let mix = |length: usize, at: usize, pixel: &dyn Fn(usize) -> f32| -> f32 {
        let (first, weights) = &weights[at % times];
        let first = (at / times) as isize + first;
        (0..4)
            .map(|n| {
                let near = (first + n as isize).clamp(0, length as isize - 1);
                weights[n] * pixel(near as usize)
            })
            .sum()
    };
    let (width, height) = (photo.width * times, photo.height * times);
    let mut across = Vec::with_capacity(width * photo.height);
    for row in photo.light.chunks_exact(photo.width) {
        across.extend((0..width).map(|x| mix(photo.width, x, &|n| f32::from(row[n]))));
    }
    let mut light = Vec::with_capacity(width * height);
    for y in 0..height {
        light.extend((0..width).map(|x| {
            let value = mix(photo.height, y, &|n| across[n * width + x]);
            value.round().clamp(0.0, 255.0) as u8
        }));
    }
    Photo {
        width,
        height,
        light,
    }
}

/// Whether this PC can read text, for the tests that need it.
#[cfg(test)]
pub(super) fn can_read() -> bool {
    engine().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlarging_keeps_flat_areas_and_the_place_of_an_edge() {
        let photo = Photo {
            width: 4,
            height: 2,
            light: vec![10, 10, 200, 200, 10, 10, 200, 200],
        };
        let large = enlarge(&photo, 3);
        assert_eq!((large.width, large.height), (12, 6));
        assert_eq!(large.light.len(), 72);
        for row in large.light.chunks_exact(12) {
            assert!(row[..3].iter().all(|&p| p <= 12), "{row:?}");
            assert!(row[9..].iter().all(|&p| p >= 198), "{row:?}");
            assert!(row[5] < 105 && row[6] > 105, "{row:?}");
        }
        assert_eq!(enlarge(&photo, 1).light, photo.light);
    }
}
