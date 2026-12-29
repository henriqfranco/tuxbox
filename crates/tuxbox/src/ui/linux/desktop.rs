//! Asks the desktop through its portals.

use std::fs;

use anyhow::{Context, Result, bail};
use ashpd::desktop::{
    Color, PersistMode, ResponseError, Session,
    location::LocationProxy,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    screenshot::Screenshot,
};
use futures_util::{StreamExt, try_join};
use gpui::AsyncWindowContext;
use image::RgbaImage;
use tuxbox_core::tools::{geo::Place, recorder::Source};

use crate::ui::jobs::blocking;

/// Makes the messages of the portals readable. `None` means that you canceled.
fn answer<T>(result: ashpd::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(ashpd::Error::PortalNotFound(_) | ashpd::Error::Zbus(_)) => {
            bail!("Your desktop doesn’t offer this. It needs xdg-desktop-portal")
        }
        Err(error) => bail!("Your desktop didn’t allow this: {error}"),
    }
}

/// Takes a picture of everything, or of what you choose.
pub async fn screenshot(choose: bool, _: &mut AsyncWindowContext) -> Result<Option<RgbaImage>> {
    let shot = async { Screenshot::request().interactive(choose).modal(false).send().await?.response() };
    let Some(shot) = answer(shot.await)? else { return Ok(None) };
    let url = url::Url::parse(shot.uri().as_str())?;
    let file = url.to_file_path().ok().context("The desktop gave no picture")?;
    blocking(move || {
        let picture = image::open(&file)?.into_rgba8();
        // The desktop saved the file only to hand it over.
        fs::remove_file(&file).ok();
        Ok(Some(picture))
    })
    .await
}

/// The color of the pixel you click, as red, green and blue from 0 to 255.
pub async fn pick_color(_: &mut AsyncWindowContext) -> Result<Option<[u8; 3]>> {
    let color = answer(async { Color::pick().send().await?.response() }.await)?;
    let byte = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Ok(color.map(|color| [byte(color.red()), byte(color.green()), byte(color.blue())]))
}

/// A display or window that you agreed to share.
pub struct Cast {
    proxy: Screencast,
    session: Session<Screencast>,
    node: u32,
}

impl Cast {
    pub async fn choose(windows: bool, pointer: bool) -> Result<Option<Self>> {
        let start = async {
            let proxy = Screencast::new().await?;
            let session = proxy.create_session(Default::default()).await?;
            let kinds = if windows { SourceType::WINDOW } else { SourceType::MONITOR };
            let cursor = if pointer { CursorMode::EMBEDDED } else { CursorMode::HIDDEN };
            let options = SelectSourcesOptions::default()
                .set_sources(kinds)
                .set_cursor_mode(cursor)
                .set_persist_mode(PersistMode::DoNot);
            proxy.select_sources(&session, options).await?.response()?;
            let streams = proxy.start(&session, None, Default::default()).await?.response()?;
            let node = streams.streams().first().map(|stream| stream.pipe_wire_node_id());
            Ok(Self { proxy, session, node: node.ok_or(ashpd::Error::NoResponse)? })
        };
        answer(start.await)
    }

    /// Receives the picture once.
    pub async fn source(&self) -> Result<Source> {
        let connection = self.proxy.open_pipe_wire_remote(&self.session, Default::default()).await;
        let connection = answer(connection)?.context("The recording ended")?;
        Ok(Source::Cast { connection, node: self.node })
    }

    pub async fn close(self) {
        self.session.close().await.ok();
    }
}

pub async fn location() -> Result<Option<Place>> {
    let find = async {
        let proxy = LocationProxy::new().await?;
        let session = proxy.create_session(Default::default()).await?;
        let mut updates = proxy.receive_location_updated().await?;
        let start = async { proxy.start(&session, None, Default::default()).await?.response() };
        let first = async { updates.next().await.ok_or(ashpd::Error::NoResponse) };
        let ((), location) = try_join!(start, first)?;
        session.close().await.ok();
        Ok(location)
    };
    let Some(found) = answer(find.await)? else { return Ok(None) };
    Ok(Some(Place::new(found.latitude(), found.longitude())?))
}
