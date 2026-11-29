//! The portal window: creating it, navigating it, and keeping external links out of it.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use tauri::{
    webview::{NewWindowResponse, PageLoadEvent, WebviewWindowBuilder},
    App, AppHandle, Manager, Url, WebviewUrl, WebviewWindow, Window, WindowEvent,
};
use tauri_plugin_opener::OpenerExt;

use crate::{
    links::{self, Destination},
    user_agent::user_agent,
};

pub const MAIN: &str = "main";

/// How long the page gets to say whether it has unsaved text before it counts as frozen.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Asks the portal's own `beforeunload` handler whether something would be lost.
const HAS_UNSAVED_TEXT: &str = "(function(){\
    var e=new Event('beforeunload',{cancelable:true});\
    window.dispatchEvent(e);\
    return e.defaultPrevented})()";
const CONFIRM_CLOSE: &str =
    "confirm('You have unsaved text on screen. Close the portal and lose it?')";

#[derive(Default)]
pub struct State {
    /// The portal finished loading once, so there may be typed text to protect.
    loaded: AtomicBool,
    /// A close request is waiting for the page or for the user.
    closing: AtomicBool,
    /// The page did not answer the last close request, so the next one is not held up.
    frozen: AtomicBool,
}

pub fn create_window(app: &mut App, initial: Option<Url>) -> tauri::Result<()> {
    let mut config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN)
        .cloned()
        .ok_or(tauri::Error::WindowNotFound)?;
    if let Some(url) = initial {
        config.url = WebviewUrl::External(url);
    }

    let on_navigation = app.handle().clone();
    let on_new_window = app.handle().clone();

    let builder = WebviewWindowBuilder::from_config(app, &config)?
        .user_agent(&user_agent())
        .on_navigation(move |url| match links::destination(url) {
            Destination::App => true,
            other => {
                follow(&on_navigation, url, other);
                false
            }
        })
        .on_new_window(move |url, _features| {
            // There is only one window: our own pages load in it, after the unsaved-text warning.
            if !matches!(url.scheme(), "about" | "blob") {
                follow(&on_new_window, &url, links::destination(&url));
            }
            NewWindowResponse::Deny
        })
        .on_page_load(|window, payload| {
            if payload.event() == PageLoadEvent::Finished && links::is_portal_domain(payload.url())
            {
                window.state::<State>().loaded.store(true, Ordering::SeqCst);
            }
        });

    // WebView2 has its own download UI. WKWebView ignores downloads unless the app handles them.
    #[cfg(target_os = "macos")]
    let builder = builder.on_download(crate::macos::on_download);

    builder.build()?;
    Ok(())
}

/// Brings the window to the front, whatever state it is in. macOS needs `macos::raise`.
#[cfg(not(target_os = "macos"))]
pub fn focus(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Loads one of our own pages in the portal window.
pub fn open(app: &AppHandle, target: Url) {
    let Some(window) = app.get_webview_window(MAIN) else {
        return;
    };
    // Once the portal is up, navigate from inside the page so that its `beforeunload` warning can
    // stop us from discarding typed text.
    if app.state::<State>().loaded.load(Ordering::SeqCst) && assign(&window, &target).is_ok() {
        return;
    }
    let _ = window.navigate(target);
}

fn assign(window: &WebviewWindow, target: &Url) -> tauri::Result<()> {
    // Encoded as a JSON string, so the URL cannot break out of the script.
    let target = serde_json::to_string(target.as_str())?;
    window.eval(format!("window.location.assign({target})"))
}

/// Acts on a URL that must not simply load where it was clicked.
fn follow(app: &AppHandle, url: &Url, destination: Destination) {
    let app = app.clone();
    let url = url.clone();
    // Webview callbacks must return before the webview or the OS is called again.
    match destination {
        Destination::App => drop(thread::spawn(move || open(&app, url))),
        Destination::Upgrade(secure) => drop(thread::spawn(move || open(&app, secure))),
        Destination::System => drop(thread::spawn(move || {
            let _ = app.opener().open_url(url.as_str(), None::<&str>);
        })),
        Destination::Block => {}
    }
}

/// Closing a native window skips `beforeunload`, so ask the page before letting typed text go.
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let state = window.state::<State>();
    if !state.loaded.load(Ordering::SeqCst) || state.frozen.load(Ordering::SeqCst) {
        return;
    }
    let Some(webview) = window.app_handle().get_webview_window(MAIN) else {
        return;
    };
    if state.closing.swap(true, Ordering::SeqCst) {
        api.prevent_close();
        return;
    }

    let answered = Arc::new(AtomicBool::new(false));
    let on_answer = {
        let (webview, answered) = (webview.clone(), answered.clone());
        move |unsaved: String| {
            answered.store(true, Ordering::SeqCst);
            let webview = webview.clone();
            thread::spawn(move || {
                webview
                    .state::<State>()
                    .frozen
                    .store(false, Ordering::SeqCst);
                if unsaved == "true" {
                    confirm_close(webview);
                } else {
                    let _ = webview.destroy();
                }
            });
        }
    };
    if webview
        .eval_with_callback(HAS_UNSAVED_TEXT, on_answer)
        .is_err()
    {
        return;
    }
    api.prevent_close();

    thread::spawn(move || {
        thread::sleep(CLOSE_TIMEOUT);
        if !answered.load(Ordering::SeqCst) {
            let state = webview.state::<State>();
            state.frozen.store(true, Ordering::SeqCst);
            state.closing.store(false, Ordering::SeqCst);
        }
    });
}

fn confirm_close(webview: WebviewWindow) {
    let on_answer = {
        let webview = webview.clone();
        move |confirmed: String| {
            let webview = webview.clone();
            thread::spawn(move || {
                webview
                    .state::<State>()
                    .closing
                    .store(false, Ordering::SeqCst);
                if confirmed == "true" {
                    let _ = webview.destroy();
                }
            });
        }
    };
    if webview
        .eval_with_callback(CONFIRM_CLOSE, on_answer)
        .is_err()
    {
        webview
            .state::<State>()
            .closing
            .store(false, Ordering::SeqCst);
    }
}
