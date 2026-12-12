use std::collections::HashMap;
use std::io::{self, Cursor};

use ico::{IconDir, IconDirEntry, IconImage};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, GetSystemMetrics, HICON, LR_DEFAULTCOLOR, SM_CXSMICON,
};

use super::supervisor::DaemonState;

const PROGRAM_ICON: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/VoiceMcp.ico"));
const IDLE_GRAY: [u8; 3] = [0x80, 0x80, 0x80];
const CONNECTED_GREEN: [u8; 3] = [0x1E, 0x9E, 0x3E];
const DISCONNECTED_AMBER: [u8; 3] = [0xE0, 0x8A, 0x00];
// [Claude] The version of the icon format that CreateIconFromResourceEx expects, as its documentation prescribes.
const ICON_FORMAT_VERSION: u32 = 0x0003_0000;

/// [Claude] The icons of the notification area, made from the program icon (`VoiceMcp.ico`, which build.rs makes from
/// [Claude] `assets/VoiceMcp.svg` and which is embedded in the program),
/// [Claude] with its bubble recolored green while the daemon is connected to the MCP server, amber while it runs but is
/// [Claude] not connected, and gray while it doesn't run; the white of the icon stays white.
/// [Claude] The whole bubble changes color, because a small mark in a 16-pixel icon is hard to see.
pub struct StatusIconSet {
    connected: OwnedIcon,
    disconnected: OwnedIcon,
    idle: OwnedIcon,
}

impl StatusIconSet {
    pub fn new() -> io::Result<Self> {
        // [Claude] Take the image of the program icon at the size that Windows shows small icons at for the current
        // [Claude] scaling, so that the icon is not scaled and blurred.
        // SAFETY: [Claude] GetSystemMetrics has no preconditions.
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let directory = IconDir::read(Cursor::new(PROGRAM_ICON))?;
        let image = closest_entry(directory.entries(), size)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "the program icon has no images")
            })?
            .decode()?;
        Ok(Self {
            connected: make_icon(&image, CONNECTED_GREEN, size)?,
            disconnected: make_icon(&image, DISCONNECTED_AMBER, size)?,
            idle: make_icon(&image, IDLE_GRAY, size)?,
        })
    }

    pub fn icon_for(&self, state: DaemonState) -> HICON {
        match state {
            DaemonState::Connected => self.connected.0,
            DaemonState::Running => self.disconnected.0,
            _ => self.idle.0,
        }
    }
}

/// [Claude] Returns the image of exactly `size` pixels, else the smallest bigger one, else the biggest one.
fn closest_entry(entries: &[IconDirEntry], size: i32) -> Option<&IconDirEntry> {
    let size = u32::try_from(size).unwrap_or(16);
    entries
        .iter()
        .filter(|entry| entry.width() >= size)
        .min_by_key(|entry| entry.width())
        .or_else(|| entries.iter().max_by_key(|entry| entry.width()))
}

fn make_icon(image: &IconImage, bubble_color: [u8; 3], size: i32) -> io::Result<OwnedIcon> {
    let mut image = image.clone();
    recolor(image.rgba_data_mut(), bubble_color);
    let entry = IconDirEntry::encode_as_bmp(&image)?;
    let data = entry.data();
    let length = u32::try_from(data.len()).map_err(io::Error::other)?;
    // SAFETY: [Claude] `data` is the image of an icon entry, which is the resource format that the function reads, and
    // [Claude] it outlives the call; the function copies what it needs.
    let icon = unsafe {
        CreateIconFromResourceEx(
            data.as_ptr(),
            length,
            1,
            ICON_FORMAT_VERSION,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
    };
    if icon.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(OwnedIcon(icon))
    }
}

/// [Claude] Replaces the bubble color of the image `rgba` with `new_color`, keeping the white and the transparency.
/// [Claude] The bubble color is taken to be the most frequent opaque color of the image.
/// [Claude] Each pixel is placed on the line from the bubble color to white, so that the anti-aliased edges between the
/// [Claude] bubble and the white keep their blend, and then given the same place on the line from `new_color` to white.
fn recolor(rgba: &mut [u8], new_color: [u8; 3]) {
    let Some(old_color) = most_frequent_opaque_color(rgba) else {
        return;
    };
    let towards_white = old_color.map(|channel| 255 - i32::from(channel));
    let length_squared: i32 = towards_white.iter().map(|delta| delta * delta).sum();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        if pixel[3] == 0 {
            continue;
        }
        let whiteness = if length_squared == 0 {
            0.0
        } else {
            let projection: i32 = pixel[..3]
                .iter()
                .zip(old_color)
                .zip(towards_white)
                .map(|((&channel, old), towards)| (i32::from(channel) - i32::from(old)) * towards)
                .sum();
            (f64::from(projection) / f64::from(length_squared)).clamp(0.0, 1.0)
        };
        for (channel, new) in pixel[..3].iter_mut().zip(new_color) {
            let new = f64::from(new);
            // [Claude] Round half to even, as Math.Round of .NET does, so that the icons match those of the C# version.
            *channel = (new + (255.0 - new) * whiteness).round_ties_even() as u8;
        }
    }
}

/// [Claude] Returns the most frequent opaque color of the image `rgba`; of colors equally frequent, the one that comes
/// [Claude] first.
fn most_frequent_opaque_color(rgba: &[u8]) -> Option<[u8; 3]> {
    let opaque_colors = || {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .filter(|&&[.., alpha]| alpha == 255)
            .map(|&[red, green, blue, _]| [red, green, blue])
    };
    let mut count_from_color: HashMap<[u8; 3], u32> = HashMap::new();
    for color in opaque_colors() {
        *count_from_color.entry(color).or_default() += 1;
    }
    let highest_count = *count_from_color.values().max()?;
    opaque_colors().find(|color| count_from_color[color] == highest_count)
}

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // SAFETY: [Claude] The icon came from CreateIconFromResourceEx and is destroyed only here.
        unsafe { DestroyIcon(self.0) };
    }
}
