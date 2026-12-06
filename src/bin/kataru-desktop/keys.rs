//! メニューから、編集や拡大縮小の操作をアプリ画面へ送る。
//!
//! 貼り付けなどはWebViewのスクリプトから実行できないため、OSやWebViewのAPIを通して実行する。

use wry::WebView;

#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    VK_CONTROL, VK_OEM_MINUS, VK_OEM_PLUS,
};

#[cfg(target_os = "linux")]
const MIN_ZOOM_LEVEL: f64 = 0.5;
#[cfg(target_os = "linux")]
const MAX_ZOOM_LEVEL: f64 = 3.0;
#[cfg(target_os = "linux")]
const ZOOM_STEP: f64 = 0.1;

/// メニューから送れるショートカット。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

impl Shortcut {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "undo" => Self::Undo,
            "redo" => Self::Redo,
            "cut" => Self::Cut,
            "copy" => Self::Copy,
            "paste" => Self::Paste,
            "select-all" => Self::SelectAll,
            "zoom-in" => Self::ZoomIn,
            "zoom-out" => Self::ZoomOut,
            "zoom-reset" => Self::ZoomReset,
            _ => return None,
        })
    }

    /// 前面のウインドウ（フォーカス中のアプリ画面）へ操作を送る。
    #[cfg(windows)]
    pub fn send(self, _app_view: Option<&WebView>) {
        let inputs = [
            key_input(VK_CONTROL, false),
            key_input(self.key(), false),
            key_input(self.key(), true),
            key_input(VK_CONTROL, true),
        ];
        // SAFETY: inputsは呼び出し中有効な配列で、要素数と要素サイズを正しく渡している。
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
    }

    /// アプリ画面のWebKitGTKへ編集コマンドまたは拡大率の変更を適用する。
    #[cfg(target_os = "linux")]
    pub fn send(self, app_view: Option<&WebView>) {
        use webkit2gtk::WebViewExt;
        use wry::WebViewExtUnix;

        let Some(view) = app_view else {
            return;
        };
        let webkit = view.webview();
        match self {
            Self::Undo => webkit.execute_editing_command("Undo"),
            Self::Redo => webkit.execute_editing_command("Redo"),
            Self::Cut => webkit.execute_editing_command("Cut"),
            Self::Copy => webkit.execute_editing_command("Copy"),
            Self::Paste => webkit.execute_editing_command("Paste"),
            Self::SelectAll => webkit.execute_editing_command("SelectAll"),
            Self::ZoomIn => {
                let _ = view.zoom(next_zoom_level(webkit.zoom_level(), ZOOM_STEP));
            }
            Self::ZoomOut => {
                let _ = view.zoom(next_zoom_level(webkit.zoom_level(), -ZOOM_STEP));
            }
            Self::ZoomReset => {
                let _ = view.zoom(1.0);
            }
        }
    }

    /// Ctrlと組み合わせるキー。
    #[cfg(windows)]
    fn key(self) -> VIRTUAL_KEY {
        match self {
            Self::Undo => VIRTUAL_KEY::from(b'Z'),
            Self::Redo => VIRTUAL_KEY::from(b'Y'),
            Self::Cut => VIRTUAL_KEY::from(b'X'),
            Self::Copy => VIRTUAL_KEY::from(b'C'),
            Self::Paste => VIRTUAL_KEY::from(b'V'),
            Self::SelectAll => VIRTUAL_KEY::from(b'A'),
            Self::ZoomIn => VK_OEM_PLUS,
            Self::ZoomOut => VK_OEM_MINUS,
            Self::ZoomReset => VIRTUAL_KEY::from(b'0'),
        }
    }
}

#[cfg(windows)]
fn key_input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[cfg(target_os = "linux")]
fn next_zoom_level(current: f64, delta: f64) -> f64 {
    (((current + delta) * 10.0).round() / 10.0).clamp(MIN_ZOOM_LEVEL, MAX_ZOOM_LEVEL)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn zoom_level_steps_and_clamps() {
        assert_eq!(next_zoom_level(1.0, ZOOM_STEP), 1.1);
        assert_eq!(next_zoom_level(1.1, -ZOOM_STEP), 1.0);
        assert_eq!(next_zoom_level(0.5, -ZOOM_STEP), MIN_ZOOM_LEVEL);
        assert_eq!(next_zoom_level(3.0, ZOOM_STEP), MAX_ZOOM_LEVEL);
    }
}
