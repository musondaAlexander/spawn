//! The viewer's mouse and keyboard. The agent has already dropped all of it
//! unless the person allowed control.

use std::sync::mpsc;

use spawn_proto::screen::{Button, Input};
use windows::Win32::{
    Foundation::RECT,
    UI::{
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC,
            MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
            MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
            MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
            MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY,
        },
        WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        },
    },
};

use super::{Shared, desktop::Desktop};

/// Does what arrives until the sender is gone, then lets go of everything.
pub(super) fn run(inputs: &mpsc::Receiver<Input>, shared: &Shared) {
    let mut desktop = Desktop::default();
    let mut held = Held::default();
    while let Ok(input) = inputs.recv() {
        desktop.follow();
        // Only the last of several moves in a row matters.
        let mut next = Some(input);
        while let Some(input) = next.take() {
            next = inputs.try_recv().ok();
            if matches!(
                (&input, &next),
                (Input::Move { .. }, Some(Input::Move { .. }))
            ) {
                continue;
            }
            held.act(&input, shared.place());
        }
    }
    held.let_go();
}

/// What is held down, so that nothing stays down when the viewer leaves.
#[derive(Default)]
struct Held {
    keys: Vec<u8>,
    buttons: Vec<Button>,
}

impl Held {
    fn act(&mut self, input: &Input, place: RECT) {
        match input {
            Input::Move { x, y } => {
                let (dx, dy) = (
                    across(*x, place.left, place.right, whole_desktop(true)),
                    across(*y, place.top, place.bottom, whole_desktop(false)),
                );
                let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
                mouse(flags, dx, dy, 0);
            }
            Input::Button { button, down } => {
                self.buttons.retain(|held| held != button);
                if *down {
                    self.buttons.push(*button);
                }
                press(*button, *down);
            }
            Input::Wheel { across, up } => {
                if *up != 0 {
                    mouse(MOUSEEVENTF_WHEEL, 0, 0, i32::from(*up));
                }
                if *across != 0 {
                    mouse(MOUSEEVENTF_HWHEEL, 0, 0, i32::from(*across));
                }
            }
            Input::Key { key, down } => {
                self.keys.retain(|held| held != key);
                if *down {
                    self.keys.push(*key);
                }
                strike(*key, *down);
            }
            Input::Text(text) => {
                for unit in text.encode_utf16() {
                    keyboard(0, unit, KEYEVENTF_UNICODE);
                    keyboard(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
                }
            }
            Input::LetGo => self.let_go(),
        }
    }

    fn let_go(&mut self) {
        for key in self.keys.drain(..) {
            strike(key, false);
        }
        for button in self.buttons.drain(..) {
            press(button, false);
        }
    }
}

/// Start and length of the whole desktop, all monitors together.
fn whole_desktop(across: bool) -> (i32, i32) {
    let (start, length) = if across {
        (SM_XVIRTUALSCREEN, SM_CXVIRTUALSCREEN)
    } else {
        (SM_YVIRTUALSCREEN, SM_CYVIRTUALSCREEN)
    };
    // SAFETY: takes a number and returns one.
    unsafe { (GetSystemMetrics(start), GetSystemMetrics(length)) }
}

/// From a part of the monitor (0 to 65535) between `from` and `to` to the
/// part of the whole desktop that Windows wants.
fn across(part: u16, from: i32, to: i32, (start, length): (i32, i32)) -> i32 {
    let pixel = i64::from(from) + (i64::from(part) * i64::from(to - from - 1) + 32767) / 65535;
    // The middle of the pixel, or rounding would hit the one before.
    let whole = ((pixel - i64::from(start)) * 65536 + 32768) / i64::from(length.max(1));
    i32::try_from(whole.clamp(0, 65535)).unwrap_or(0)
}

/// Keys that Windows tells from their twins on the number pad, or that
/// exist only in the extended set.
fn is_extended(key: u8) -> bool {
    matches!(
        key,
        0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5 | 0xA6..=0xB7
    )
}

fn strike(key: u8, down: bool) {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if is_extended(key) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    // SAFETY: takes numbers and returns one.
    let scan = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) };
    keyboard(u16::from(key), u16::try_from(scan).unwrap_or(0), flags);
}

fn press(button: Button, down: bool) {
    // SAFETY: takes a number and returns one.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    // Windows swaps what it is given for a left-handed mouse, so the main
    // button has to be the other one there.
    let button = match button {
        Button::Left if swapped => Button::Right,
        Button::Right if swapped => Button::Left,
        button => button,
    };
    let flags = match (button, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    mouse(flags, 0, 0, 0);
}

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data.cast_unsigned(),
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    });
}

fn keyboard(key: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) {
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(key),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    });
}

fn send(input: INPUT) {
    let size = i32::try_from(size_of::<INPUT>()).unwrap_or(0);
    // SAFETY: one complete `INPUT` of the size given.
    unsafe {
        SendInput(&[input], size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows finds the pixel by `part * length / 65536`.
    fn pixel(part: i32, (start, length): (i32, i32)) -> i32 {
        i32::try_from(i64::from(part) * i64::from(length) / 65536).unwrap() + start
    }

    #[test]
    fn a_click_lands_on_the_pixel_that_was_clicked() {
        // One monitor; and a second one to the left of the main one.
        for (from, to, desktop) in [
            (0, 1920, (0, 1920)),
            (-1280, 0, (-1280, 3200)),
            (0, 1920, (-1280, 3200)),
        ] {
            let width = to - from;
            for at in [0, 1, 7, width / 2, width - 2, width - 1] {
                let part = u16::try_from(at * 65535 / (width - 1)).unwrap();
                let hit = pixel(across(part, from, to, desktop), desktop);
                assert!((hit - from - at).abs() <= 1, "{at} hit {}", hit - from);
            }
            assert_eq!(pixel(across(0, from, to, desktop), desktop), from);
            assert_eq!(pixel(across(65535, from, to, desktop), desktop), to - 1);
        }
    }
}
