//! Looks at the screen and finds your location.

use std::mem;

use anyhow::{Context as _, Result, bail, ensure};
use gpui::AsyncWindowContext;
use image::RgbaImage;
use tuxbox_core::tools::{geo::Place, recorder::Source};
use windows::{
    Devices::Geolocation::Geolocator,
    Win32::{
        Foundation::E_ACCESSDENIED,
        Graphics::Gdi::{
            BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
        },
        UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        },
    },
};

use super::overlay::{self, Kind};
use crate::ui::jobs::blocking;

/// Takes a picture of all displays, or of what you choose.
pub async fn screenshot(choose: bool, cx: &mut AsyncWindowContext) -> Result<Option<RgbaImage>> {
    if choose {
        return overlay::choose(Kind::Part, cx).await;
    }
    // SAFETY: takes nothing but numbers.
    let everything = [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN]
        .map(|what| unsafe { GetSystemMetrics(what) });
    picture(everything).map(Some)
}

/// The color of the pixel you click, as red, green and blue from 0 to 255.
pub async fn pick_color(cx: &mut AsyncWindowContext) -> Result<Option<[u8; 3]>> {
    let pixel = overlay::choose(Kind::Pixel, cx).await?;
    Ok(pixel.map(|pixel| {
        let [r, g, b, _] = pixel.get_pixel(0, 0).0;
        [r, g, b]
    }))
}

/// What a part of the screen shows now. `width` and `height` are in pixels.
pub fn picture([left, top, width, height]: [i32; 4]) -> Result<RgbaImage> {
    let mut pixels = vec![0; (width * height * 4) as usize];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative means from top to bottom.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: everything that is created is freed below, and `pixels` has room for all rows.
    let (copied, rows) = unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(memory, bitmap.into());
        let copied = BitBlt(memory, 0, 0, width, height, Some(screen), left, top, SRCCOPY | CAPTUREBLT);
        SelectObject(memory, before);
        let into = pixels.as_mut_ptr().cast();
        let rows = GetDIBits(memory, bitmap, 0, height as u32, Some(into), &mut info, DIB_RGB_COLORS);
        DeleteObject(bitmap.into()).ok().ok();
        DeleteDC(memory).ok().ok();
        ReleaseDC(None, screen);
        (copied, rows)
    };
    copied.context("Windows didn’t allow a picture of the screen")?;
    ensure!(rows == height, "Windows gave only a part of the picture");
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    RgbaImage::from_raw(width as u32, height as u32, pixels).context("the picture has another size")
}

/// A display or window that you agreed to share.
pub struct Cast(Source);

impl Cast {
    /// The list that Windows shows always has both, displays and windows.
    pub async fn choose(_windows: bool, pointer: bool) -> Result<Option<Self>> {
        blocking(move || Ok(Source::choose(pointer)?.map(Self))).await
    }

    pub async fn source(&self) -> Result<Source> {
        Ok(self.0.clone())
    }

    pub async fn close(self) {}
}

pub async fn location() -> Result<Option<Place>> {
    blocking(|| {
        let found = Geolocator::new().and_then(|locator| locator.GetGeopositionAsync()?.join());
        let position = match found {
            Err(error) if error.code() == E_ACCESSDENIED => {
                bail!("Turn on location for desktop apps in the Settings app, under Privacy & security")
            }
            found => found.context("Windows doesn’t know your location")?,
        };
        let point = position.Coordinate()?.Point()?.Position()?;
        Ok(Some(Place::new(point.Latitude, point.Longitude)?))
    })
    .await
}
