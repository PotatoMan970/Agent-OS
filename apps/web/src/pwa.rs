//! Browser PWA integration written in Rust: service worker registration,
//! update detection, controller reload, online state, and install prompt.
//!
//! Only the service worker itself is JavaScript. The browser requires that
//! file to be JavaScript; all page-side control stays in Rust.

use std::cell::{Cell, RefCell};

use js_sys::{Function, Reflect};
use leptos::prelude::{RwSignal, Set};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    Event, Notification, NotificationPermission, PushSubscription, PushSubscriptionOptionsInit,
    ServiceWorker, ServiceWorkerContainer, ServiceWorkerRegistration,
};

thread_local! {
    static REGISTRATION: RefCell<Option<ServiceWorkerRegistration>> = const { RefCell::new(None) };
    static INSTALL_EVENT: RefCell<Option<JsValue>> = const { RefCell::new(None) };
    static RELOAD_ON_CONTROLLER_CHANGE: Cell<bool> = const { Cell::new(false) };
    static HAD_CONTROLLER: Cell<bool> = const { Cell::new(false) };
}

/// Read the browser's current network state.
pub fn is_online() -> bool {
    web_sys::window()
        .map(|window| window.navigator().on_line())
        .unwrap_or(false)
}

fn reload_page() {
    if let Some(window) = web_sys::window() {
        let _ = window.location().reload();
    }
}

fn controller_changed(_event: Event) {
    let forced = RELOAD_ON_CONTROLLER_CHANGE.with(Cell::get);
    RELOAD_ON_CONTROLLER_CHANGE.with(|flag| flag.set(false));
    if forced || HAD_CONTROLLER.with(Cell::get) {
        HAD_CONTROLLER.with(|flag| flag.set(false));
        reload_page();
    }
}

fn attach_controller_listener(container: &ServiceWorkerContainer) {
    let listener = Closure::<dyn FnMut(Event)>::new(controller_changed);
    if container
        .add_event_listener_with_callback("controllerchange", listener.as_ref().unchecked_ref())
        .is_ok()
    {
        listener.forget();
    }
}

/// Register the service worker and publish its state to the UI.
pub fn setup_service_worker(set_update_ready: RwSignal<bool>, set_sw_status: RwSignal<String>) {
    let Some(window) = web_sys::window() else {
        set_sw_status.set("Unavailable".to_owned());
        return;
    };

    let container = window.navigator().service_worker();
    HAD_CONTROLLER.with(|flag| flag.set(container.controller().is_some()));
    attach_controller_listener(&container);

    let ready_promise = ServiceWorkerContainer::ready(&container).ok();
    let register_promise = container.register("/sw.js");

    spawn_local(async move {
        let registration = match JsFuture::from(register_promise).await {
            Ok(value) => match value.dyn_into::<ServiceWorkerRegistration>() {
                Ok(registration) => registration,
                Err(_) => {
                    set_sw_status.set("Registration failed".to_owned());
                    return;
                }
            },
            Err(_) => {
                set_sw_status.set("Not available in this browser".to_owned());
                return;
            }
        };

        let ready = match ready_promise {
            Some(promise) => JsFuture::from(promise).await.is_ok(),
            None => false,
        };
        set_sw_status.set(if ready {
            "Active".to_owned()
        } else {
            "Registered".to_owned()
        });

        REGISTRATION.with(|slot| *slot.borrow_mut() = Some(registration));
        check_for_update(set_update_ready);
    });
}

/// Ask the browser to check for a new service worker. If a new worker is
/// waiting, the UI shows the update banner.
pub fn check_for_update(set_update_ready: RwSignal<bool>) {
    let Some(registration) = REGISTRATION.with(|slot| slot.borrow().clone()) else {
        return;
    };

    if registration.waiting().is_some() {
        set_update_ready.set(true);
        return;
    }

    let Ok(update_promise) = ServiceWorkerRegistration::update(&registration) else {
        return;
    };

    spawn_local(async move {
        if JsFuture::from(update_promise).await.is_ok() {
            let waiting = REGISTRATION.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .and_then(ServiceWorkerRegistration::waiting)
                    .is_some()
            });
            if waiting {
                set_update_ready.set(true);
            }
        }
    });
}

/// Activate a waiting service worker, then reload once it takes control.
pub fn apply_update() {
    let waiting = REGISTRATION.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(ServiceWorkerRegistration::waiting)
    });

    let Some(worker) = waiting else {
        reload_page();
        return;
    };

    RELOAD_ON_CONTROLLER_CHANGE.with(|flag| flag.set(true));
    if ServiceWorker::post_message(&worker, &JsValue::from_str("SKIP_WAITING")).is_err() {
        RELOAD_ON_CONTROLLER_CHANGE.with(|flag| flag.set(false));
        reload_page();
    }
}

/// Capture the browser's install prompt without showing it on page load.
///
/// The prompt is kept in thread-local storage because browser event objects
/// are not thread-safe. The button only appears after the browser says the app
/// is installable.
pub fn setup_install_prompt(set_install_available: RwSignal<bool>) {
    let Some(window) = web_sys::window() else {
        return;
    };

    let on_prompt = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
        event.prevent_default();
        let event_value: JsValue = event.into();
        INSTALL_EVENT.with(|slot| *slot.borrow_mut() = Some(event_value));
        set_install_available.set(true);
    });

    if window
        .add_event_listener_with_callback("beforeinstallprompt", on_prompt.as_ref().unchecked_ref())
        .is_ok()
    {
        on_prompt.forget();
    }

    let on_installed = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
        INSTALL_EVENT.with(|slot| *slot.borrow_mut() = None);
        set_install_available.set(false);
    });

    if window
        .add_event_listener_with_callback("appinstalled", on_installed.as_ref().unchecked_ref())
        .is_ok()
    {
        on_installed.forget();
    }
}

/// Open the browser's install prompt, if one is waiting.
pub fn prompt_install() {
    let event = INSTALL_EVENT.with(|slot| slot.borrow_mut().take());
    let Some(event) = event else {
        return;
    };

    if let Ok(prompt) = Reflect::get(&event, &JsValue::from_str("prompt"))
        && let Ok(function) = prompt.dyn_into::<Function>()
    {
        let _ = function.call0(&event);
    }
}

/// True when this browser exposes the Web Push APIs on a secure origin.
pub fn push_supported() -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    if !window.is_secure_context() {
        return false;
    }
    let global = js_sys::global();
    ["Notification", "PushManager", "ServiceWorkerRegistration"]
        .iter()
        .all(|name| js_sys::Reflect::get(&global, &JsValue::from_str(name)).is_ok())
}

/// Convert the binary string returned by `atob` into raw bytes. Rust's
/// `String::bytes` would UTF-8 encode bytes above 0x7F, which corrupts the
/// VAPID key and makes the browser refuse the push subscription.
fn binary_string_bytes(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        if code > 0xFF {
            return Err("VAPID public key is not valid base64url.".to_owned());
        }
        bytes.push(code as u8);
    }
    Ok(bytes)
}

fn decode_base64url(input: &str) -> Result<Vec<u8>, String> {
    let window = web_sys::window().ok_or_else(|| "No browser window is available.".to_owned())?;
    let normalized = input.replace('-', "+").replace('_', "/");
    let padding = (4 - normalized.len() % 4) % 4;
    let padded = format!("{normalized}{}", "=".repeat(padding));
    let text = window
        .atob(&padded)
        .map_err(|_| "VAPID public key is not valid base64url.".to_owned())?;
    let bytes = binary_string_bytes(&text)?;
    if bytes.len() != 65 || bytes[0] != 0x04 {
        return Err("VAPID public key has an unexpected format.".to_owned());
    }
    Ok(bytes)
}

fn describe_js_error(error: JsValue) -> String {
    let name = Reflect::get(&error, &JsValue::from_str("name"))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default();
    let message = Reflect::get(&error, &JsValue::from_str("message"))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default();
    match (name.is_empty(), message.is_empty()) {
        (false, false) => format!("{name}: {message}"),
        (false, true) => name,
        (true, false) => message,
        (true, true) => "unknown browser error".to_owned(),
    }
}

/// Ask for notification permission and create a browser push subscription for
/// the server's VAPID public key. Returns `(endpoint, p256dh, auth)`.
pub async fn subscribe_push(vapid_public_key: &str) -> Result<(String, String, String), String> {
    let window = web_sys::window().ok_or_else(|| "No browser window is available.".to_owned())?;
    if !window.is_secure_context() {
        return Err(
            "Push needs HTTPS or localhost. Open the app on a secure address to enable push."
                .to_owned(),
        );
    }
    if Notification::permission() != NotificationPermission::Granted {
        let permission = Notification::request_permission()
            .map_err(|_| "Notification permission could not be requested.".to_owned())?;
        let _ = JsFuture::from(permission).await;
    }
    if Notification::permission() != NotificationPermission::Granted {
        return Err("Notification permission was not granted.".to_owned());
    }

    let container = window.navigator().service_worker();
    let ready = ServiceWorkerContainer::ready(&container)
        .map_err(|_| "Service workers are not available.".to_owned())?;
    let registration = JsFuture::from(ready)
        .await
        .map_err(|_| "The service worker is not ready.".to_owned())?
        .dyn_into::<ServiceWorkerRegistration>()
        .map_err(|_| "The service worker registration is invalid.".to_owned())?;
    let manager = registration
        .push_manager()
        .map_err(|_| "This browser does not support Web Push.".to_owned())?;

    let key_bytes = decode_base64url(vapid_public_key.trim())?;
    let key_array = js_sys::Uint8Array::from(key_bytes.as_slice());
    let options = PushSubscriptionOptionsInit::new();
    options.set_user_visible_only(true);
    options.set_application_server_key_opt_u8_array(Some(&key_array));
    let subscription = JsFuture::from(
        manager
            .subscribe_with_options(&options)
            .map_err(|_| "Push subscription could not be started.".to_owned())?,
    )
    .await
    .map_err(|error| {
        format!(
            "The browser refused the push subscription ({}).",
            describe_js_error(error)
        )
    })?
    .dyn_into::<PushSubscription>()
    .map_err(|_| "The browser returned an invalid push subscription.".to_owned())?;
    let json = PushSubscription::to_json(&subscription)
        .map_err(|_| "The push subscription could not be read.".to_owned())?;
    let endpoint = json
        .get_endpoint()
        .ok_or_else(|| "The push subscription has no endpoint.".to_owned())?;
    let keys = json
        .get_keys()
        .ok_or_else(|| "The push subscription has no encryption keys.".to_owned())?;
    let p256dh = keys
        .get_p256dh()
        .ok_or_else(|| "The push subscription has no p256dh key.".to_owned())?;
    let auth = keys
        .get_auth()
        .ok_or_else(|| "The push subscription has no auth secret.".to_owned())?;
    Ok((endpoint, p256dh, auth))
}

/// Remove this browser's push subscription, if one exists.
pub async fn unsubscribe_push() -> Result<Option<String>, String> {
    let window = web_sys::window().ok_or_else(|| "No browser window is available.".to_owned())?;
    let container = window.navigator().service_worker();
    let ready = ServiceWorkerContainer::ready(&container)
        .map_err(|_| "Service workers are not available.".to_owned())?;
    let registration = JsFuture::from(ready)
        .await
        .map_err(|_| "The service worker is not ready.".to_owned())?
        .dyn_into::<ServiceWorkerRegistration>()
        .map_err(|_| "The service worker registration is invalid.".to_owned())?;
    let Ok(manager) = registration.push_manager() else {
        return Ok(None);
    };
    let existing = JsFuture::from(
        manager
            .get_subscription()
            .map_err(|_| "Could not read the push subscription.".to_owned())?,
    )
    .await
    .map_err(|_| "Could not read the push subscription.".to_owned())?
    .dyn_into::<PushSubscription>()
    .ok();
    let Some(subscription) = existing else {
        return Ok(None);
    };
    let endpoint = PushSubscription::to_json(&subscription)
        .ok()
        .and_then(|json| json.get_endpoint());
    let _ = JsFuture::from(
        subscription
            .unsubscribe()
            .map_err(|_| "Could not remove the push subscription.".to_owned())?,
    )
    .await;
    Ok(endpoint)
}

/// Current browser notification permission as a short string for the UI.
pub fn notification_permission() -> String {
    match Notification::permission() {
        NotificationPermission::Granted => "granted".to_owned(),
        NotificationPermission::Denied => "denied".to_owned(),
        _ => "default".to_owned(),
    }
}

/// Ask the browser for notification permission. This must be called from a
/// click handler so the browser allows the permission prompt.
pub async fn request_notification_permission() -> Result<(), String> {
    if Notification::permission() == NotificationPermission::Granted {
        return Ok(());
    }
    if Notification::permission() == NotificationPermission::Denied {
        return Err("Notifications are blocked in this browser's site settings.".to_owned());
    }
    let promise = Notification::request_permission()
        .map_err(|_| "Notification permission could not be requested.".to_owned())?;
    let _ = JsFuture::from(promise).await;
    if Notification::permission() == NotificationPermission::Granted {
        Ok(())
    } else {
        Err("Notification permission was not granted.".to_owned())
    }
}

/// Show a notification from the open page. Used as a fallback when Web Push is
/// not available, for example on a plain HTTP LAN address.
pub fn show_local_notification(title: &str, body: &str) -> Result<(), String> {
    if Notification::permission() != NotificationPermission::Granted {
        return Err("Notification permission is not granted.".to_owned());
    }
    let options = web_sys::NotificationOptions::new();
    options.set_body(body);
    let _notification = Notification::new_with_options(title, &options)
        .map_err(|_| "The browser could not create a notification.".to_owned())?;
    Ok(())
}
