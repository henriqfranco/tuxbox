//! Watches the clipboard through X11.

use anyhow::Result;
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, WindowClass},
    },
    wrapper::ConnectionExt as _,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        TUXBOX_TARGETS,
        // Password managers mark what they copy with this.
        SECRET: b"x-kde-passwordManagerHint",
    }
}

/// Calls `copied` for every copy that isn't a secret, until it returns `false`. Wayland shows them only to the app in front, but tells X11 about them too.
pub fn watch(copied: impl Fn() -> bool) -> Result<()> {
    let (connection, screen) = x11rb::connect(None)?;
    let atoms = Atoms::new(&connection)?.reply()?;
    let root = connection.setup().roots[screen].root;
    let window = connection.generate_id()?;
    let class = WindowClass::INPUT_ONLY;
    connection.create_window(0, window, root, 0, 0, 1, 1, 0, class, 0, &CreateWindowAux::new())?.check()?;
    connection.xfixes_query_version(5, 0)?.reply()?;
    let events = SelectionEventMask::SET_SELECTION_OWNER;
    connection.xfixes_select_selection_input(window, atoms.CLIPBOARD, events)?.check()?;
    loop {
        match connection.wait_for_event()? {
            Event::XfixesSelectionNotify(event) if event.owner != x11rb::NONE => {
                // First see what kinds of data there are.
                let (kinds, into) = (atoms.TARGETS, atoms.TUXBOX_TARGETS);
                connection.convert_selection(window, atoms.CLIPBOARD, kinds, into, event.timestamp)?;
                connection.sync()?;
            }
            Event::SelectionNotify(event) if event.property != x11rb::NONE => {
                let kinds = connection.get_property(true, window, event.property, AtomEnum::ATOM, 0, 4096)?;
                let is_secret =
                    kinds.reply()?.value32().is_some_and(|mut all| all.any(|kind| kind == atoms.SECRET));
                if !is_secret && !copied() {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}
