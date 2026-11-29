/// Lets the portal detect that it runs inside the desktop app.
const SUFFIX: &str = "DistinctivPortalDesktop/1.0";

/// The webview's own User-Agent plus our suffix. Tauri can only replace the User-Agent, not append
/// to it, so the platform default is rebuilt here.
pub fn user_agent() -> String {
    format!("{} {SUFFIX}", platform_default())
}

/// Chromium freezes everything but the major version, which follows the installed WebView2 runtime.
#[cfg(windows)]
fn platform_default() -> String {
    let version = tauri::webview_version().unwrap_or_default();
    let major = version
        .split('.')
        .next()
        .filter(|major| !major.is_empty() && major.bytes().all(|byte| byte.is_ascii_digit()))
        .unwrap_or("140");
    format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
         Chrome/{major}.0.0.0 Safari/537.36 Edg/{major}.0.0.0"
    )
}

/// WebKit freezes this string on both Intel and Apple Silicon.
#[cfg(target_os = "macos")]
fn platform_default() -> String {
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)"
        .into()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn platform_default() -> String {
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) \
     Version/18.0 Safari/605.1.15"
        .into()
}
