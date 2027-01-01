//! The bar at the top of the screen that says who is watching, with *Stop*.
//! It is Windows' own window, text and button: small, readable for screen
//! readers, and independent of the Spawn window and icon. No picture is
//! taken before it is there, and closing it ends everything.

use std::sync::mpsc;

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
            GetDC, GetTextExtentPoint32W, HBRUSH, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS, ReleaseDC,
            SelectObject, SetBkColor, SetTextColor,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                BN_CLICKED, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DispatchMessageW,
                GetMessageW, GetSystemMetrics, HMENU, HTCAPTION, HTCLIENT, HWND_TOPMOST, IDC_ARROW,
                IsDialogMessageW, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetTimer,
                SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
                WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY, WM_NCHITTEST, WM_SETFONT,
                WM_TIMER, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_POPUP, WS_TABSTOP, WS_VISIBLE,
            },
        },
    },
    core::{HSTRING, PCWSTR, Result, w},
};

/// The green that stands for a connection everywhere in Spawn (blue, green,
/// red): it has to be noticed on any desktop.
const GROUND: COLORREF = COLORREF(0x008A_C952);
const INK: COLORREF = COLORREF(0x0014_1F0B);

pub(super) fn words(who: &str, control: bool) -> String {
    let who = if who.is_empty() { "Support" } else { who };
    if control {
        format!("{who} sees and controls this screen")
    } else {
        format!("{who} sees this screen")
    }
}

/// Shows the bar on a thread of its own and calls `stopped` when the person
/// presses *Stop* (or it closes in any other way). `false` if there is no
/// bar, and then nothing may be shown.
pub(super) fn show(words: String, stopped: impl FnOnce() + Send + 'static) -> bool {
    let (up, is_up) = mpsc::channel();
    let started = std::thread::Builder::new()
        .name("bar".into())
        .spawn(move || {
            let made = make(&words);
            let _ = up.send(made.is_ok());
            if let Ok(window) = made {
                run(window);
                stopped();
            }
        });
    started.is_ok() && is_up.recv().unwrap_or(false)
}

fn run(window: HWND) {
    let mut message = MSG::default();
    // SAFETY: the usual message loop; `message` outlives each call. 0 is
    // `WM_QUIT`, -1 an error: both end it.
    unsafe {
        while GetMessageW(&raw mut message, None, 0, 0).0 > 0 {
            if !IsDialogMessageW(window, &raw const message).as_bool() {
                let _ = TranslateMessage(&raw const message);
                DispatchMessageW(&raw const message);
            }
        }
    }
}

fn make(words: &str) -> Result<HWND> {
    let words = HSTRING::from(words);
    let class = w!("SpawnScreenBar");
    // SAFETY: all strings and structures outlive the calls. The brush and
    // font live as long as the program, which ends with the bar.
    unsafe {
        let module = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: CreateSolidBrush(GROUND),
            lpszClassName: class,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Spawn screen"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let dpi = i32::try_from(GetDpiForWindow(window)).unwrap_or(96);
        let px = |units: i32| units * dpi / 96;
        let font = CreateFontW(
            -px(15),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let mut size = SIZE::default();
        let dc = GetDC(Some(window));
        let before = SelectObject(dc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(dc, &words, &raw mut size);
        SelectObject(dc, before);
        ReleaseDC(Some(window), dc);

        let (height, side, stop) = (px(40), px(16), px(72));
        let width = side + size.cx + side + stop + px(6);
        let child = |class, text: PCWSTR, style: WINDOW_STYLE, at: RECT| {
            let made = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                text,
                WS_CHILD | WS_VISIBLE | style,
                at.left,
                at.top,
                at.right,
                at.bottom,
                Some(window),
                None::<HMENU>,
                Some(module.into()),
                None,
            )?;
            SendMessageW(
                made,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            Result::Ok(())
        };
        // Left, top, width, height.
        let at = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        child(
            w!("STATIC"),
            PCWSTR(words.as_ptr()),
            WINDOW_STYLE(0),
            at(side, (height - size.cy) / 2, size.cx, size.cy),
        )?;
        child(
            w!("BUTTON"),
            w!("Stop"),
            WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON.cast_unsigned()),
            at(width - stop - px(6), px(6), stop, height - px(12)),
        )?;
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            0,
            width,
            height,
            SWP_NOACTIVATE,
        )?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        // Another window that is always in front must not hide it for long.
        SetTimer(Some(window), 1, 1000, None);
        Ok(window)
    }
}

/// SAFETY: only called by Windows, for the window made above.
unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    // SAFETY: passes on what Windows gave, or acts on this window only.
    unsafe {
        match message {
            WM_COMMAND if u32::try_from(first.0 >> 16) == Ok(BN_CLICKED) => PostQuitMessage(0),
            WM_CLOSE | WM_DESTROY => PostQuitMessage(0),
            WM_TIMER => {
                let _ = SetWindowPos(
                    window,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            // It can be dragged out of the way.
            WM_NCHITTEST => {
                let hit = DefWindowProcW(window, message, first, second);
                return if hit.0 == HTCLIENT as isize {
                    LRESULT(HTCAPTION as isize)
                } else {
                    hit
                };
            }
            WM_CTLCOLORSTATIC => {
                let dc = HDC(first.0 as *mut _);
                SetBkColor(dc, GROUND);
                SetTextColor(dc, INK);
                let ground: HBRUSH = CreateSolidBrush(GROUND);
                return LRESULT(ground.0 as isize);
            }
            _ => return DefWindowProcW(window, message, first, second),
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_says_who_and_what() {
        assert_eq!(words("alex", false), "alex sees this screen");
        assert_eq!(words("alex", true), "alex sees and controls this screen");
        assert_eq!(words("", false), "Support sees this screen");
    }
}
