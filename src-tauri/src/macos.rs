//! What WKWebView leaves to the app and Tauri does not provide: JavaScript dialogs, downloads, a
//! menu with Reload and a Quit that respects unsaved text, and coming to the front for a link.

use std::{ffi::CStr, mem, path::Path, ptr, thread, time::Duration};

use block2::Block;
use objc2::{
    available, ffi,
    rc::Retained,
    runtime::{AnyObject, Bool, Imp, Sel},
    sel, MainThreadMarker,
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationOptions,
    NSRunningApplication, NSTextField, NSWindow, NSWorkspace, NSWorkspaceOpenConfiguration,
};
use objc2_foundation::{NSBundle, NSSize, NSString};
use objc2_web_kit::WKWebView;
use tauri::{
    menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu},
    webview::DownloadEvent,
    AppHandle, Manager, Webview, WebviewWindow,
};
use tauri_plugin_opener::OpenerExt;

use crate::{links, portal};

const RELOAD: &str = "reload";
const QUIT: &str = "quit";

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    app.set_menu(menu(app)?)?;
    app.on_menu_event(|app, event| {
        let Some(window) = app.get_webview_window(portal::MAIN) else {
            return;
        };
        if event.id() == RELOAD {
            match window.url() {
                Ok(url) if links::is_portal_domain(&url) => {
                    let _ = window.eval("window.location.reload()");
                }
                // The first load failed (offline), so there is no page to reload.
                _ => portal::open(app, links::portal_url()),
            }
        } else if event.id() == QUIT {
            // Goes through the unsaved-text check. Closing the only window quits the app.
            let _ = window.close();
        }
    });

    if let Some(window) = app.get_webview_window(portal::MAIN) {
        window.with_webview(|webview| unsafe { add_javascript_dialogs(webview.inner().cast()) })?;
    }
    Ok(())
}

/// When to check that a link really brought the app forward, counted from the previous check. The
/// browser is still closing its "Open Distinctiv Portal?" prompt when the link arrives, and can take
/// the focus back. Short, so that it never fights a user who moves on to something else.
const RECHECKS: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
];

/// Puts the portal in front of every other app, for a link that was opened somewhere else.
pub fn bring_to_front(app: &AppHandle) {
    raise(app);

    let app = app.clone();
    thread::spawn(move || {
        for (attempt, delay) in RECHECKS.into_iter().enumerate() {
            thread::sleep(delay);
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                let active = MainThreadMarker::new()
                    .is_none_or(|mtm| NSApplication::sharedApplication(mtm).isActive());
                if active {
                    return;
                }
                raise(&handle);
                // Asking for ourselves was not enough, so have the system do it, once.
                if attempt == 1 {
                    activate_through_launch_services();
                }
            });
        }
    });
}

/// Unhides and unminimizes the window, orders it to the front and makes this the active app.
pub fn raise(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let (Some(mtm), Some(window)) = (
            MainThreadMarker::new(),
            handle.get_webview_window(portal::MAIN),
        ) else {
            return;
        };
        raise_on_main_thread(&NSApplication::sharedApplication(mtm), &window);
    });
}

/// Tauri's `set_focus` is not used here: it skips a window that is hidden or still unminimizing,
/// and does not know the activation API of macOS 14.
fn raise_on_main_thread(app: &NSApplication, window: &WebviewWindow) {
    if app.isHidden() {
        app.unhide(None);
    }

    let window = window.ns_window().unwrap_or(ptr::null_mut());
    // SAFETY: Tauri returns its live NSWindow, and we are on the main thread.
    if let Some(window) = unsafe { window.cast::<NSWindow>().as_ref() } {
        if window.isMiniaturized() {
            window.deminiaturize(None);
        }
        // A dialog (such as the unsaved-text question) must keep the keyboard.
        if let Some(dialog) = app.modalWindow() {
            window.orderFrontRegardless();
            dialog.orderFrontRegardless();
        } else {
            window.makeKeyAndOrderFront(None);
            // Unlike the line above, this works while another app is still the active one.
            window.orderFrontRegardless();
        }
    }

    // macOS 14 replaced "ignoring other apps" with requests the system may decline. Older versions
    // only know the deprecated calls.
    if available!(macos = 14.0) {
        app.activate();
    }
    #[allow(deprecated)]
    {
        NSRunningApplication::currentApplication().activateWithOptions(
            NSApplicationActivationOptions::ActivateAllWindows
                | NSApplicationActivationOptions::ActivateIgnoringOtherApps,
        );
        app.activateIgnoringOtherApps(true);
    }
}

/// What `open -a` does. For the running app it arrives as a `Reopen` event, which only calls
/// [`raise`], so this cannot repeat itself.
fn activate_through_launch_services() {
    let url = NSBundle::mainBundle().bundleURL();
    // Not bundled under `tauri dev`: there this would open a folder in Finder.
    if url
        .pathExtension()
        .is_none_or(|ext| ext.to_string() != "app")
    {
        return;
    }
    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setActivates(true);
    NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
        &url,
        &configuration,
        None,
    );
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let name = app.package_info().name.clone();
    let about = AboutMetadata {
        name: Some(name.clone()),
        version: Some(app.package_info().version.to_string()),
        copyright: app.config().bundle.copyright.clone(),
        ..Default::default()
    };
    let separator = || PredefinedMenuItem::separator(app);

    Menu::with_items(
        app,
        &[
            &Submenu::with_items(
                app,
                &name,
                true,
                &[
                    &PredefinedMenuItem::about(app, None, Some(about))?,
                    &separator()?,
                    &PredefinedMenuItem::services(app, None)?,
                    &separator()?,
                    &PredefinedMenuItem::hide(app, None)?,
                    &PredefinedMenuItem::hide_others(app, None)?,
                    &PredefinedMenuItem::show_all(app, None)?,
                    &separator()?,
                    &MenuItem::with_id(app, QUIT, format!("Quit {name}"), true, Some("Cmd+Q"))?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Edit",
                true,
                &[
                    &PredefinedMenuItem::undo(app, None)?,
                    &PredefinedMenuItem::redo(app, None)?,
                    &separator()?,
                    &PredefinedMenuItem::cut(app, None)?,
                    &PredefinedMenuItem::copy(app, None)?,
                    &PredefinedMenuItem::paste(app, None)?,
                    &PredefinedMenuItem::select_all(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "View",
                true,
                &[
                    &MenuItem::with_id(app, RELOAD, "Reload", true, Some("Cmd+R"))?,
                    &separator()?,
                    &PredefinedMenuItem::fullscreen(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Window",
                true,
                &[
                    &PredefinedMenuItem::minimize(app, None)?,
                    &PredefinedMenuItem::maximize(app, None)?,
                    &separator()?,
                    &PredefinedMenuItem::close_window(app, None)?,
                ],
            )?,
        ],
    )
}

/// Saves to Downloads without overwriting, then shows the file in Finder.
pub fn on_download(webview: Webview, event: DownloadEvent<'_>) -> bool {
    match event {
        DownloadEvent::Requested { destination, .. } => {
            let mut path = destination.clone();
            let mut copy = 1;
            while path.exists() {
                path.set_file_name(numbered(destination, copy));
                copy += 1;
            }
            *destination = path;
        }
        DownloadEvent::Finished {
            path: Some(path),
            success: true,
            ..
        } => {
            let _ = webview.opener().reveal_item_in_dir(path);
        }
        _ => {}
    }
    true
}

/// `backup.json` -> `backup (1).json`
fn numbered(path: &Path, copy: u32) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    match path.extension() {
        Some(extension) => format!("{stem} ({copy}).{}", extension.to_string_lossy()),
        None => format!("{stem} ({copy})"),
    }
}

/// WKWebView asks its UI delegate to show alert(), confirm(), prompt() and the `beforeunload`
/// warning. Wry's delegate implements none of them, so confirm() would always answer "no" and
/// unsaved text would be dropped without a word. Add the missing methods to that delegate.
///
/// The `beforeunload` one is WebKit SPI (macOS 10.13+). It has no public counterpart.
unsafe fn add_javascript_dialogs(webview: *const WKWebView) {
    let Some(webview) = webview.as_ref() else {
        return;
    };
    let Some(delegate) = webview.UIDelegate() else {
        return;
    };
    let object: &AnyObject = delegate.as_ref();
    let class = ptr::from_ref(object.class()).cast_mut();

    // Argument types after self and _cmd: web view, message, [default text,] frame, reply block.
    let dialog: &CStr = c"v@:@@@@?";
    let text_input: &CStr = c"v@:@@@@@?";

    // `class_addMethod` leaves a method alone if a future wry implements it.
    let add = |selector: Sel, imp: Imp, types: &CStr| {
        let _ = ffi::class_addMethod(class, selector, imp, types.as_ptr());
    };
    add(
        sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:),
        mem::transmute::<AlertFn, Imp>(run_alert),
        dialog,
    );
    add(
        sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:),
        mem::transmute::<ConfirmFn, Imp>(run_confirm),
        dialog,
    );
    add(
        sel!(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:),
        mem::transmute::<PromptFn, Imp>(run_prompt),
        text_input,
    );
    add(
        sel!(_webView:runBeforeUnloadConfirmPanelWithMessage:initiatedByFrame:completionHandler:),
        mem::transmute::<ConfirmFn, Imp>(run_before_unload),
        dialog,
    );

    // WebKit checks which methods a delegate has when it is assigned.
    webview.setUIDelegate(None);
    webview.setUIDelegate(Some(&delegate));
}

type Object = *const AnyObject;
type AlertFn = unsafe extern "C-unwind" fn(
    Object,
    Sel,
    Object,
    *const NSString,
    Object,
    *const Block<dyn Fn()>,
);
type ConfirmFn = unsafe extern "C-unwind" fn(
    Object,
    Sel,
    Object,
    *const NSString,
    Object,
    *const Block<dyn Fn(Bool)>,
);
type PromptFn = unsafe extern "C-unwind" fn(
    Object,
    Sel,
    Object,
    *const NSString,
    *const NSString,
    Object,
    *const Block<dyn Fn(*const NSString)>,
);

unsafe extern "C-unwind" fn run_alert(
    _this: Object,
    _cmd: Sel,
    _webview: Object,
    message: *const NSString,
    _frame: Object,
    reply: *const Block<dyn Fn()>,
) {
    if let Some(alert) = new_alert(&text(message), &["OK"]) {
        alert.runModal();
    }
    (*reply).call(());
}

unsafe extern "C-unwind" fn run_confirm(
    _this: Object,
    _cmd: Sel,
    _webview: Object,
    message: *const NSString,
    _frame: Object,
    reply: *const Block<dyn Fn(Bool)>,
) {
    let confirmed = new_alert(&text(message), &["OK", "Cancel"])
        .is_some_and(|alert| alert.runModal() == NSAlertFirstButtonReturn);
    (*reply).call((Bool::new(confirmed),));
}

unsafe extern "C-unwind" fn run_prompt(
    _this: Object,
    _cmd: Sel,
    _webview: Object,
    message: *const NSString,
    default_text: *const NSString,
    _frame: Object,
    reply: *const Block<dyn Fn(*const NSString)>,
) {
    let mut answer = None;
    if let (Some(alert), Some(mtm)) = (
        new_alert(&text(message), &["OK", "Cancel"]),
        MainThreadMarker::new(),
    ) {
        let field = NSTextField::textFieldWithString(&NSString::from_str(&text(default_text)), mtm);
        field.setFrameSize(NSSize::new(320.0, 24.0));
        alert.setAccessoryView(Some(&field));
        alert.window().setInitialFirstResponder(Some(&field));
        if alert.runModal() == NSAlertFirstButtonReturn {
            answer = Some(field.stringValue());
        }
    }
    (*reply).call((answer.as_deref().map_or(ptr::null(), ptr::from_ref),));
}

unsafe extern "C-unwind" fn run_before_unload(
    _this: Object,
    _cmd: Sel,
    _webview: Object,
    _message: *const NSString,
    _frame: Object,
    reply: *const Block<dyn Fn(Bool)>,
) {
    let leave = new_alert(
        "You have unsaved text on screen. Leave this page and lose it?",
        &["Leave", "Stay"],
    )
    .is_none_or(|alert| alert.runModal() == NSAlertFirstButtonReturn);
    (*reply).call((Bool::new(leave),));
}

fn new_alert(message: &str, buttons: &[&str]) -> Option<Retained<NSAlert>> {
    let alert = NSAlert::new(MainThreadMarker::new()?);
    alert.setMessageText(&NSString::from_str(message));
    for button in buttons {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    Some(alert)
}

unsafe fn text(string: *const NSString) -> String {
    string.as_ref().map(NSString::to_string).unwrap_or_default()
}
