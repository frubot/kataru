//! アプリ画面からのダウンロード（キャラクターの共有やバックアップ）の完了を画面に知らせる。
//!
//! wryは既定でダウンロードを処理済みにするため、WebView標準のダウンロード表示は出ない。

use std::{path::PathBuf, process::Command};

use serde_json::json;
use wry::WebView;

use crate::title_bar::emit_to_app_view;

/// 完了したダウンロードのうち、最後に保存できたファイル。
#[derive(Default)]
pub struct Downloads {
    last_saved: Option<PathBuf>,
}

impl Downloads {
    /// ダウンロードの結果を記録し、アプリ画面に通知する。
    pub fn finished(&mut self, view: Option<&WebView>, path: Option<PathBuf>, success: bool) {
        let path = path.filter(|_| success).map(normalize_download_path);
        let file_name = path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        if path.is_some() {
            self.last_saved = path;
        }
        if let Some(view) = view {
            emit_to_app_view(
                view,
                &json!({
                    "type": "download-finished",
                    "success": success,
                    "fileName": file_name,
                }),
            );
        }
    }

    /// 最後に保存したファイルを、ファイルマネージャーで表示する。
    #[cfg(windows)]
    pub fn reveal_last(&self) {
        use std::{ffi::OsString, os::windows::process::CommandExt};

        let Some(path) = self.last_saved.as_ref().filter(|path| path.exists()) else {
            return;
        };
        // Windowsのパスに `"` は含まれないため、そのまま引用符で囲める。
        let mut argument = OsString::from("/select,\"");
        argument.push(path);
        argument.push("\"");
        if let Err(error) = Command::new("explorer.exe").raw_arg(argument).spawn() {
            tracing::warn!(%error, "failed to reveal downloaded file");
        }
    }

    /// 最後に保存したファイルを、ファイルマネージャーで選択した状態で開く。
    ///
    /// D-Busの `FileManager1.ShowItems`（Dolphin等に対応）を試し、失敗時は親フォルダを開く。
    #[cfg(target_os = "linux")]
    pub fn reveal_last(&self) {
        let Some(path) = self
            .last_saved
            .as_ref()
            .filter(|path| path.exists())
            .cloned()
        else {
            return;
        };
        std::thread::spawn(move || {
            let uri = path_to_file_uri(&path);
            let items_arg = format!("['{uri}']");
            let dbus_ok = Command::new("gdbus")
                .args([
                    "call",
                    "--session",
                    "--dest",
                    "org.freedesktop.FileManager1",
                    "--object-path",
                    "/org/freedesktop/FileManager1",
                    "--method",
                    "org.freedesktop.FileManager1.ShowItems",
                    &items_arg,
                    "",
                ])
                .status()
                .is_ok_and(|status| status.success());
            if dbus_ok {
                return;
            }
            let target = path.parent().unwrap_or(&path);
            if let Err(error) = Command::new("xdg-open").arg(target).spawn() {
                tracing::warn!(%error, "failed to open download folder");
            }
        });
    }
}

/// WebKitGTK等が `file://` URI 形式で返すパスを通常のファイルパスへ変換する。
fn normalize_download_path(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        if let Some(raw) = path.to_str()
            && let Some(encoded) = raw.strip_prefix("file://")
        {
            return PathBuf::from(OsString::from_vec(percent_decode(encoded)));
        }
    }
    path
}

#[cfg(target_os = "linux")]
fn path_to_file_uri(path: &std::path::Path) -> String {
    use std::fmt::Write as _;
    use std::os::unix::ffi::OsStrExt;

    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            uri.push(byte as char);
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

#[cfg(target_os = "linux")]
fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            output.push((high << 4) | low);
            index += 3;
            continue;
        }
        output.push(bytes[index]);
        index += 1;
    }
    output
}

#[cfg(target_os = "linux")]
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn encodes_and_decodes_file_uris() {
        let path = Path::new("/home/user/Downloads/キャラ '1' (2).json");
        let uri = path_to_file_uri(path);
        assert!(uri.starts_with("file:///home/user/Downloads/"));
        assert!(!uri.contains('\''));
        assert!(!uri.contains(' '));
        assert_eq!(normalize_download_path(PathBuf::from(uri)), path);
    }

    #[test]
    fn leaves_plain_paths_unchanged() {
        let path = PathBuf::from("/home/user/Downloads/backup.zip");
        assert_eq!(normalize_download_path(path.clone()), path);
    }
}
