//! Settings of the desktop, the mouse and the touchpad.

use std::{ffi::c_void, fs, path::PathBuf, ptr::null_mut, thread, time::Duration};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{
            Accessibility::{SKF_HOTKEYACTIVE, STICKYKEYS},
            Input::KeyboardAndMouse::GetDoubleClickTime,
            Shell::{
                ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage, SHCNE_ASSOCCHANGED,
                SHCNF_IDLIST, SHChangeNotify,
            },
            WindowsAndMessaging::{
                FindWindowExW, FindWindowW, GetSystemMetrics, HWND_BROADCAST, IsWindowVisible, SM_SWAPBUTTON,
                SMTO_ABORTIFHUNG, SPI_GETMOUSE, SPI_GETMOUSESONAR, SPI_GETMOUSESPEED, SPI_GETMOUSEVANISH,
                SPI_GETMOUSEWHEELROUTING, SPI_GETSNAPTODEFBUTTON, SPI_GETSTICKYKEYS, SPI_GETWHEELSCROLLCHARS,
                SPI_GETWHEELSCROLLLINES, SPI_SETDOUBLECLICKTIME, SPI_SETMOUSE, SPI_SETMOUSEBUTTONSWAP,
                SPI_SETMOUSESONAR, SPI_SETMOUSESPEED, SPI_SETMOUSEVANISH, SPI_SETMOUSEWHEELROUTING,
                SPI_SETSNAPTODEFBUTTON, SPI_SETSTICKYKEYS, SPI_SETWHEELSCROLLCHARS, SPI_SETWHEELSCROLLLINES,
                SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SW_HIDE, SW_SHOW, SYSTEM_PARAMETERS_INFO_ACTION,
                SendMessageTimeoutW, ShowWindow, SystemParametersInfoW, WM_SETTINGCHANGE,
            },
        },
    },
    core::{BOOL, PCWSTR, w},
};
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

use super::{power::Awake, run_as_admin, system_program};
use crate::{
    engine::data_dir,
    job::{Job, Output},
    tool::{Board, Choices, Item, ItemControl},
};

/// A value in the registry.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Data {
    Number(u32),
    Text(&'static str),
    Nothing,
}

#[derive(Clone, Copy)]
enum Kind {
    /// The values for on and off, and whether it is on as long as there is no value.
    Switch(Data, Data, bool),
    /// From, to, step, unit, and the value that Windows starts with. Stored as text.
    Slider(f64, f64, f64, &'static str, f64),
    /// Numbers as text, and the one that Windows starts with.
    Choice(Choices, &'static str),
}

struct Preference {
    group: &'static str,
    name: &'static str,
    detail: &'static str,
    path: &'static str,
    value: &'static str,
    kind: Kind,
}

const fn preference(
    group: &'static str,
    name: &'static str,
    detail: &'static str,
    path: &'static str,
    value: &'static str,
    kind: Kind,
) -> Preference {
    Preference { group, name, detail, path, value, kind }
}

const fn switch(on: u32, off: u32, at_first: bool) -> Kind {
    Kind::Switch(Data::Number(on), Data::Number(off), at_first)
}

const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const TASKBAR: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarDeveloperSettings";
const CABINET: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\CabinetState";
const ICONS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel";
const NAMES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\NamingTemplates";
const SERIALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize";
const CLASSIC_MENU: &str = r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32";
const DESKTOP: &str = r"Control Panel\Desktop";
const KEYBOARD: &str = r"Control Panel\Keyboard";
const TOUCHPAD: &str = r"Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad";

const HIDDEN_SETTINGS: &[Preference] = &[
    preference(
        "Taskbar",
        "Start button on the left",
        "Windows 11",
        ADVANCED,
        "TaskbarAl",
        switch(0, 1, false),
    ),
    preference(
        "Taskbar",
        "End programs from the taskbar",
        "Adds “End task” to the right-click menu. Windows 11",
        TASKBAR,
        "TaskbarEndTask",
        switch(1, 0, false),
    ),
    preference(
        "Taskbar",
        "Seconds in the clock",
        "",
        ADVANCED,
        "ShowSecondsInSystemClock",
        switch(1, 0, false),
    ),
    preference(
        "Taskbar",
        "Combine windows of the same app",
        "",
        ADVANCED,
        "TaskbarGlomLevel",
        Kind::Choice(&[("0", "Always"), ("1", "When the taskbar is full"), ("2", "Never")], "0"),
    ),
    preference(
        "Files",
        "Show file name extensions",
        "Makes it easy to spot “invoice.pdf.exe”",
        ADVANCED,
        "HideFileExt",
        switch(0, 1, false),
    ),
    preference("Files", "Show hidden files", "", ADVANCED, "Hidden", switch(1, 2, false)),
    preference(
        "Files",
        "Show protected system files",
        "Only together with hidden files. Better leave them alone",
        ADVANCED,
        "ShowSuperHidden",
        switch(1, 0, false),
    ),
    preference("Files", "Full path in the title", "", CABINET, "FullPath", switch(1, 0, false)),
    preference(
        "Files",
        "Open with This PC",
        "Instead of the start page with recent files",
        ADVANCED,
        "LaunchTo",
        switch(1, 2, false),
    ),
    preference(
        "Files",
        "Side bar follows the open folder",
        "",
        ADVANCED,
        "NavPaneExpandToCurrentFolder",
        switch(1, 0, false),
    ),
    preference(
        "Files",
        "Less space between files",
        "Windows 11",
        ADVANCED,
        "UseCompactMode",
        switch(1, 0, false),
    ),
    preference(
        "Files",
        "Plain names for new shortcuts",
        "Without “ - Shortcut” at the end",
        NAMES,
        "ShortcutNameTemplate",
        Kind::Switch(Data::Text("%s.lnk"), Data::Nothing, false),
    ),
    preference(
        "Desktop",
        "Show This PC",
        "",
        ICONS,
        "{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        switch(0, 1, false),
    ),
    preference(
        "Desktop",
        "Show your home folder",
        "",
        ICONS,
        "{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
        switch(0, 1, false),
    ),
    preference(
        "Desktop",
        "Show the Recycle Bin",
        "",
        ICONS,
        "{645FF040-5081-101B-9F08-00AA002F954E}",
        switch(0, 1, true),
    ),
    preference(
        "Desktop",
        "Keep wallpapers sharp",
        "Windows compresses pictures when you set them as the wallpaper",
        DESKTOP,
        "JPEGImportQuality",
        Kind::Switch(Data::Number(100), Data::Nothing, false),
    ),
    preference(
        "Menus and windows",
        "Classic right-click menu",
        "All entries at once, without “Show more options”. Windows 11",
        CLASSIC_MENU,
        "",
        Kind::Switch(Data::Text(""), Data::Nothing, false),
    ),
    preference(
        "Menus and windows",
        "Wait before menus open",
        "",
        DESKTOP,
        "MenuShowDelay",
        Kind::Slider(0.0, 1000.0, 50.0, "ms", 400.0),
    ),
    preference(
        "Menus and windows",
        "Shake a window to minimize the others",
        "",
        ADVANCED,
        "DisallowShaking",
        switch(0, 1, false),
    ),
    preference(
        "Login",
        "Open startup apps right away",
        "Windows waits about ten seconds otherwise",
        SERIALIZE,
        "StartupDelayInMSec",
        Kind::Switch(Data::Number(0), Data::Nothing, false),
    ),
    preference(
        "Login",
        "Num Lock is on",
        "",
        KEYBOARD,
        "InitialKeyboardIndicators",
        Kind::Switch(Data::Text("2"), Data::Text("0"), false),
    ),
];

const TOUCHPAD_SETTINGS: &[Preference] = &[
    preference(
        "Touchpad",
        "Natural scrolling",
        "Content follows your fingers, as on a phone",
        TOUCHPAD,
        "ScrollDirection",
        switch(0, u32::MAX, true),
    ),
    preference("Touchpad", "Tap to click", "", TOUCHPAD, "TapsEnabled", switch(u32::MAX, 0, true)),
    preference(
        "Touchpad",
        "Two fingers for a right click",
        "",
        TOUCHPAD,
        "TwoFingerTapEnabled",
        switch(u32::MAX, 0, true),
    ),
    preference(
        "Touchpad",
        "Reacts to light touches",
        "Less helps against moving the pointer while typing",
        TOUCHPAD,
        "AAPThreshold",
        Kind::Choice(&[("0", "Always"), ("1", "Often"), ("2", "Sometimes"), ("3", "Hardly")], "2"),
    ),
    preference(
        "Touchpad",
        "Stays on with a mouse",
        "",
        TOUCHPAD,
        "LeaveOnWithMouse",
        switch(u32::MAX, 0, true),
    ),
];

pub static HIDDEN: Board = Board {
    note: "Some changes only show in new windows, or after you sign in again.",
    load: || Ok(HIDDEN_SETTINGS.iter().map(item).collect()),
    set: |id, value| set(HIDDEN_SETTINGS, id, value),
};

fn read(path: &str, name: &str) -> Option<String> {
    let key = CURRENT_USER.open(path).ok()?;
    key.get_u32(name).map(|number| number.to_string()).or_else(|_| key.get_string(name)).ok()
}

impl Data {
    fn is(self, stored: Option<&str>) -> bool {
        match (self, stored) {
            (Self::Number(number), Some(stored)) => stored == number.to_string(),
            (Self::Text(text), Some(stored)) => stored == text,
            (Self::Nothing, None) => true,
            _ => false,
        }
    }
}

fn item(p: &Preference) -> Item {
    let stored = read(p.path, p.value);
    let control = match p.kind {
        // Only exactly this value turns it on, or its absence where Windows starts with it.
        Kind::Switch(on, _, at_first) => {
            ItemControl::Switch(on.is(stored.as_deref()) || stored.is_none() && at_first)
        }
        Kind::Slider(min, max, step, unit, at_first) => {
            let value = stored.and_then(|text| text.parse().ok()).unwrap_or(at_first);
            ItemControl::Slider { min, max, step, unit, value }
        }
        Kind::Choice(choices, at_first) => {
            ItemControl::Choice { choices, value: stored.unwrap_or_else(|| at_first.into()) }
        }
    };
    let id = format!(r"{}\{}", p.path, p.value);
    Item { id, group: p.group.into(), name: p.name.into(), detail: p.detail.into(), control }
}

fn set(preferences: &[Preference], id: &str, value: &str) -> Result<()> {
    let p = preferences
        .iter()
        .find(|p| format!(r"{}\{}", p.path, p.value) == id)
        .context("There is no such setting")?;
    match p.kind {
        Kind::Switch(on, off, _) => match if value == "true" { on } else { off } {
            Data::Number(number) => CURRENT_USER.create(p.path)?.set_u32(p.value, number)?,
            Data::Text(text) => CURRENT_USER.create(p.path)?.set_string(p.value, text)?,
            // The menu reacts to the folder itself.
            Data::Nothing if p.path == CLASSIC_MENU => {
                let folder = CLASSIC_MENU.rsplit_once('\\').context("the path has several parts")?.0;
                if CURRENT_USER.open(folder).is_ok() {
                    CURRENT_USER.remove_tree(folder)?;
                }
            }
            Data::Nothing => {
                let key = CURRENT_USER.create(p.path)?;
                if key.get_value(p.value).is_ok() {
                    key.remove_value(p.value)?;
                }
            }
        },
        Kind::Slider(min, max, ..) => {
            let number: f64 = value.parse().context("Not a number")?;
            let text = format!("{:.0}", number.clamp(min, max));
            CURRENT_USER.create(p.path)?.set_string(p.value, text)?;
        }
        Kind::Choice(choices, _) => {
            ensure!(choices.iter().any(|(choice, _)| *choice == value), "There is no such choice");
            CURRENT_USER.create(p.path)?.set_u32(p.value, value.parse()?)?;
        }
    }
    announce();
    Ok(())
}

/// Tells the desktop to read its settings again.
fn announce() {
    // SAFETY: the text lives as long as the program.
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        let what = LPARAM(w!("TraySettings").as_ptr() as isize);
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), what, SMTO_ABORTIFHUNG, 200, None);
    }
}

/// Asks Windows for a setting. `T` has to be what Windows writes for it.
fn ask<T: Default>(what: SYSTEM_PARAMETERS_INFO_ACTION) -> Result<T> {
    let mut value = T::default();
    // SAFETY: only used below, with the types that the documentation gives.
    unsafe { SystemParametersInfoW(what, 0, Some((&raw mut value).cast()), Default::default()) }?;
    Ok(value)
}

/// Changes a setting for now and for later. Some take a number, others a pointer.
fn tell(what: SYSTEM_PARAMETERS_INFO_ACTION, number: u32, pointer: *mut c_void) -> Result<()> {
    let update = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
    // SAFETY: as above.
    Ok(unsafe { SystemParametersInfoW(what, number, Some(pointer), update) }?)
}

/// A setting that Windows changes at once when asked to.
struct Live {
    name: &'static str,
    detail: &'static str,
    get: fn() -> Result<ItemControl>,
    set: fn(u32) -> Result<()>,
}

const fn live(
    name: &'static str,
    detail: &'static str,
    get: fn() -> Result<ItemControl>,
    set: fn(u32) -> Result<()>,
) -> Live {
    Live { name, detail, get, set }
}

fn is_on(what: SYSTEM_PARAMETERS_INFO_ACTION) -> Result<ItemControl> {
    Ok(ItemControl::Switch(ask::<BOOL>(what)?.as_bool()))
}

fn slider(min: f64, max: f64, step: f64, unit: &'static str, value: u32) -> Result<ItemControl> {
    Ok(ItemControl::Slider { min, max, step, unit, value: f64::from(value).clamp(min, max) })
}

/// Numbers that Windows wants in place of a pointer.
fn as_pointer(number: u32) -> *mut c_void {
    std::ptr::without_provenance_mut(number as usize)
}

const LIVE: &[Live] = &[
    live(
        "Natural scrolling",
        "Content follows the wheel, as on a phone. Unplug the mouse once after changing it",
        get_wheel,
        set_wheel,
    ),
    live(
        "Lines for each step of the wheel",
        "",
        || slider(1.0, 20.0, 1.0, "lines", ask(SPI_GETWHEELSCROLLLINES)?),
        |lines| tell(SPI_SETWHEELSCROLLLINES, lines, null_mut()),
    ),
    live(
        "Letters for each step to the side",
        "With a wheel that tilts",
        || slider(1.0, 20.0, 1.0, "letters", ask(SPI_GETWHEELSCROLLCHARS)?),
        |letters| tell(SPI_SETWHEELSCROLLCHARS, letters, null_mut()),
    ),
    live(
        "Scroll the window under the pointer",
        "Instead of the one you clicked last",
        || Ok(ItemControl::Switch(ask::<u32>(SPI_GETMOUSEWHEELROUTING)? == 2)),
        |on| tell(SPI_SETMOUSEWHEELROUTING, 0, as_pointer(on * 2)),
    ),
    live(
        "Pointer speed",
        "10 follows your hand exactly, if the acceleration is off",
        || slider(1.0, 20.0, 1.0, "", ask(SPI_GETMOUSESPEED)?),
        |speed| tell(SPI_SETMOUSESPEED, 0, as_pointer(speed)),
    ),
    live(
        "Acceleration",
        "Off moves the pointer exactly as far as your hand",
        || Ok(ItemControl::Switch(ask::<[i32; 3]>(SPI_GETMOUSE)?[2] != 0)),
        |on| {
            // The values that Windows itself uses.
            let mut values = if on == 1 { [6, 10, 1] } else { [0, 0, 0] };
            tell(SPI_SETMOUSE, 0, values.as_mut_ptr().cast())
        },
    ),
    live(
        "Left-handed",
        "Swaps the buttons",
        // SAFETY: only reads a number.
        || Ok(ItemControl::Switch(unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0)),
        |on| tell(SPI_SETMOUSEBUTTONSWAP, on, null_mut()),
    ),
    live(
        "Time for a double click",
        "",
        // SAFETY: only reads a number.
        || slider(200.0, 900.0, 50.0, "ms", unsafe { GetDoubleClickTime() }),
        |time| tell(SPI_SETDOUBLECLICKTIME, time, null_mut()),
    ),
    live(
        "Show the pointer when you press Ctrl",
        "",
        || is_on(SPI_GETMOUSESONAR),
        |on| tell(SPI_SETMOUSESONAR, 0, as_pointer(on)),
    ),
    live(
        "Hide the pointer while typing",
        "",
        || is_on(SPI_GETMOUSEVANISH),
        |on| tell(SPI_SETMOUSEVANISH, 0, as_pointer(on)),
    ),
    live(
        "Jump to the main button of dialogs",
        "",
        || is_on(SPI_GETSNAPTODEFBUTTON),
        |on| tell(SPI_SETSNAPTODEFBUTTON, on, null_mut()),
    ),
];

/// Windows keeps the direction of the wheel for each mouse that was ever connected, and only an administrator may
/// change it.
fn wheels() -> Vec<u32> {
    const DEVICES: &str = r"SYSTEM\CurrentControlSet\Enum\HID";
    let mut found = Vec::new();
    let Ok(devices) = LOCAL_MACHINE.open(DEVICES) else { return found };
    for model in devices.keys().into_iter().flatten() {
        let Ok(model) = devices.open(&model) else { continue };
        for one in model.keys().into_iter().flatten() {
            let values = model.open(format!(r"{one}\Device Parameters"));
            found.extend(values.and_then(|values| values.get_u32("FlipFlopWheel")));
        }
    }
    found
}

fn get_wheel() -> Result<ItemControl> {
    let wheels = wheels();
    ensure!(!wheels.is_empty(), "There is no mouse");
    Ok(ItemControl::Switch(wheels.contains(&1)))
}

fn set_wheel(on: u32) -> Result<()> {
    let script = format!(
        r"Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Enum\HID\*\*\Device Parameters' FlipFlopWheel -EA 0 | ForEach-Object {{ Set-ItemProperty $_.PSPath FlipFlopWheel {on} }}"
    );
    let shell = system_program(r"WindowsPowerShell\v1.0\powershell.exe");
    run_as_admin(&shell, &format!("-NoProfile -NonInteractive -Command \"{script}\""))
}

const STICKY: &str = "Sticky Keys";

fn sticky_keys() -> Result<STICKYKEYS> {
    let mut keys = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, ..Default::default() };
    // SAFETY: the structure has its size set.
    unsafe {
        SystemParametersInfoW(
            SPI_GETSTICKYKEYS,
            keys.cbSize,
            Some((&raw mut keys).cast()),
            Default::default(),
        )
    }?;
    Ok(keys)
}

pub static MOUSE: Board = Board {
    note: "Changes for the touchpad work after you sign in again.",
    load: || {
        let live = LIVE.iter().filter_map(|live| {
            Some(Item {
                id: live.name.into(),
                group: "Mouse".into(),
                name: live.name.into(),
                detail: live.detail.into(),
                // Things that this computer doesn't have are left out.
                control: (live.get)().ok()?,
            })
        });
        let mut items: Vec<_> = live.collect();
        if CURRENT_USER.open(TOUCHPAD).is_ok() {
            items.extend(TOUCHPAD_SETTINGS.iter().map(item));
        }
        if let Ok(keys) = sticky_keys() {
            items.push(Item {
                id: STICKY.into(),
                group: "Keyboard".into(),
                name: "Shift five times turns on Sticky Keys".into(),
                detail: "Turn off if a game sets it off".into(),
                control: ItemControl::Switch(keys.dwFlags.contains(SKF_HOTKEYACTIVE)),
            });
        }
        Ok(items)
    },
    set: |id, value| {
        if id == STICKY {
            let mut keys = sticky_keys()?;
            keys.dwFlags &= !SKF_HOTKEYACTIVE;
            if value == "true" {
                keys.dwFlags |= SKF_HOTKEYACTIVE;
            }
            return tell(SPI_SETSTICKYKEYS, keys.cbSize, (&raw mut keys).cast());
        }
        let Some(live) = LIVE.iter().find(|live| live.name == id) else {
            return set(TOUCHPAD_SETTINGS, id, value);
        };
        let number = match value {
            "true" => 1.0,
            "false" => 0.0,
            number => number.parse::<f64>().context("Not a number")?,
        };
        if let ItemControl::Slider { min, max, .. } = (live.get)()? {
            ensure!((min..=max).contains(&number), "The value has to be between {min} and {max}");
        }
        (live.set)(number.round() as u32)
    },
};

/// What presentation mode changed, so it can be put back even after a crash.
#[derive(Default, Deserialize, Serialize)]
struct Before {
    icons: bool,
    /// Whether the taskbar hid itself, and more.
    taskbar: Option<u32>,
    notifications: Vec<(String, String, Option<u32>)>,
}

fn saved_state() -> PathBuf {
    data_dir().join("presentation.json")
}

/// The window with the icons of the desktop. It moves when the wallpaper changes.
fn icons() -> Option<HWND> {
    // SAFETY: only searches, with texts that live as long as the program.
    unsafe {
        let view = |parent| FindWindowExW(Some(parent), None, w!("SHELLDLL_DefView"), PCWSTR::null()).ok();
        let mut found = FindWindowW(w!("Progman"), PCWSTR::null()).ok().and_then(view);
        let mut other = None;
        while found.is_none() {
            other = Some(FindWindowExW(None, other, w!("WorkerW"), PCWSTR::null()).ok()?);
            found = other.and_then(view);
        }
        FindWindowExW(found, None, w!("SysListView32"), PCWSTR::null()).ok()
    }
}

fn taskbar(message: u32, state: u32) -> u32 {
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        lParam: LPARAM(state as isize),
        ..Default::default()
    };
    // SAFETY: the structure has its size set.
    unsafe { SHAppBarMessage(message, &mut data) as u32 }
}

/// Two switches, because Windows versions differ in which one counts.
const NOTIFICATIONS: [(&str, &str); 2] = [
    (r"Software\Microsoft\Windows\CurrentVersion\PushNotifications", "ToastEnabled"),
    (
        r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings",
        "NOC_GLOBAL_SETTING_TOASTS_ENABLED",
    ),
];

/// Puts the desktop back the way it was before presentation mode.
pub fn restore() -> Result<()> {
    let Ok(text) = fs::read_to_string(saved_state()) else { return Ok(()) };
    let before: Before = serde_json::from_str(&text)?;
    if let Some(icons) = icons().filter(|_| before.icons) {
        // SAFETY: the window was found just now.
        let _ = unsafe { ShowWindow(icons, SW_SHOW) };
    }
    if let Some(state) = before.taskbar {
        taskbar(ABM_SETSTATE, state);
    }
    for (path, name, value) in &before.notifications {
        let key = CURRENT_USER.create(path)?;
        match value {
            Some(value) => key.set_u32(name, *value)?,
            None if key.get_value(name).is_ok() => key.remove_value(name)?,
            None => {}
        }
    }
    Ok(fs::remove_file(saved_state())?)
}

fn apply(before: &Before) -> Result<()> {
    if before.icons {
        let icons = icons().context("The icons of the desktop weren’t found")?;
        // SAFETY: the window was found just now.
        let _ = unsafe { ShowWindow(icons, SW_HIDE) };
    }
    if let Some(state) = before.taskbar {
        taskbar(ABM_SETSTATE, state | ABS_AUTOHIDE);
    }
    for (path, name, _) in &before.notifications {
        CURRENT_USER.create(path)?.set_u32(name, 0)?;
    }
    Ok(())
}

pub fn present(job: &Job) -> Result<Output> {
    let s = &job.settings;
    restore()?;
    let mut before = Before {
        // SAFETY: the window was found just now.
        icons: s.on("icons") && icons().is_some_and(|icons| unsafe { IsWindowVisible(icons) }.as_bool()),
        taskbar: s.on("dock").then(|| taskbar(ABM_GETSTATE, 0)),
        ..Before::default()
    };
    if s.on("notifications") {
        let state = |(path, name): (&str, &str)| {
            let value = CURRENT_USER.open(path).and_then(|key| key.get_u32(name)).ok();
            (path.to_owned(), name.to_owned(), value)
        };
        before.notifications = NOTIFICATIONS.map(state).into();
    }
    fs::create_dir_all(data_dir())?;
    fs::write(saved_state(), serde_json::to_string(&before)?)?;
    let _awake = if s.on("awake") { Some(Awake::new(true, "Presentation Mode is on")?) } else { None };
    let applied = apply(&before);
    if applied.is_ok() {
        job.monitor.message("Presenting. Stop when you’re done");
        while !job.monitor.is_cancelled() {
            thread::sleep(Duration::from_millis(200));
        }
    }
    restore()?;
    applied?;
    Ok(Output::default().note("Your desktop is back the way it was."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_is_listed_once() {
        for list in [HIDDEN_SETTINGS, TOUCHPAD_SETTINGS] {
            let ids: std::collections::HashSet<_> = list.iter().map(|p| (p.path, p.value)).collect();
            assert_eq!(ids.len(), list.len());
        }
    }

    #[test]
    fn switches_settings() {
        for p in HIDDEN_SETTINGS {
            let before = read(p.path, p.value);
            let id = item(p).id;
            let values = match p.kind {
                Kind::Switch(..) => ["true", "false"],
                Kind::Slider(..) => ["50", "100"],
                Kind::Choice(..) => ["2", "1"],
            };
            for value in values {
                set(HIDDEN_SETTINGS, &id, value).unwrap();
                let now = match item(p).control {
                    ItemControl::Switch(on) => on.to_string(),
                    ItemControl::Slider { value, .. } => value.to_string(),
                    ItemControl::Choice { value, .. } => value,
                };
                assert_eq!(now, value, "{}", p.name);
            }
            if before.is_none() && p.path != CLASSIC_MENU {
                CURRENT_USER.open(p.path).unwrap();
                CURRENT_USER.create(p.path).unwrap().remove_value(p.value).ok();
            }
        }
        assert!(set(HIDDEN_SETTINGS, r"Software\x", "true").is_err());
    }

    #[test]
    fn changes_the_mouse_at_once() {
        let lines = || match (MOUSE.load)()
            .unwrap()
            .into_iter()
            .find(|item| item.id == "Lines for each step of the wheel")
            .unwrap()
            .control
        {
            ItemControl::Slider { value, .. } => value,
            _ => unreachable!(),
        };
        let before = lines();
        (MOUSE.set)("Lines for each step of the wheel", "7").unwrap();
        assert_eq!(lines(), 7.0);
        (MOUSE.set)("Lines for each step of the wheel", &before.to_string()).unwrap();
        assert!((MOUSE.set)("Lines for each step of the wheel", "900").is_err());
    }
}
