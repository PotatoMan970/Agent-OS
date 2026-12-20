//! Live browser stream client.
//!
//! One WebSocket carries low-latency JPEG frames from the server's CDP
//! screencast as binary messages, small state updates as JSON text, and human
//! input as JSON text in the other direction. The socket reconnects by itself.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{Blob, Event, MessageEvent, Url, WebSocket};

use crate::api;

type Shared = Rc<RefCell<LiveInner>>;

struct LiveInner {
    socket: Option<WebSocket>,
    listeners: Vec<Box<dyn Any>>,
    disposed: Rc<Cell<bool>>,
    agent_id: String,
}

/// A plain id so the handle is `Send + Sync` and safe inside view closures.
#[derive(Clone, Copy)]
pub struct LiveClient {
    id: u64,
}

#[derive(Clone)]
struct Target {
    agent_id: String,
    snapshot: RwSignal<Option<Result<Value, String>>>,
    frame: RwSignal<String>,
    connected: RwSignal<bool>,
}

thread_local! {
    static REGISTRY: RefCell<HashMap<u64, Shared>> = RefCell::new(HashMap::new());
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

/// Close a live stream from a cleanup hook.
pub fn close_live(id: u64) {
    let inner = REGISTRY.with(|registry| registry.borrow_mut().remove(&id));
    if let Some(inner) = inner {
        let mut inner = inner.borrow_mut();
        inner.disposed.set(true);
        if let Some(socket) = inner.socket.take() {
            let _ = socket.close();
        }
        inner.listeners.clear();
    }
}

/// Open a live stream for one agent. The returned id closes the stream from a
/// cleanup hook; the client sends input actions for the stream.
pub fn connect_live(
    agent_id: String,
    snapshot: RwSignal<Option<Result<Value, String>>>,
    frame: RwSignal<String>,
    connected: RwSignal<bool>,
) -> (LiveClient, u64) {
    let disposed = Rc::new(Cell::new(false));
    let inner: Shared = Rc::new(RefCell::new(LiveInner {
        socket: None,
        listeners: Vec::new(),
        disposed,
        agent_id: agent_id.clone(),
    }));
    let id = NEXT_ID.with(|next| {
        let id = next.get();
        next.set(id.wrapping_add(1));
        id
    });
    REGISTRY.with(|registry| {
        registry.borrow_mut().insert(id, inner.clone());
    });
    let target = Target {
        agent_id,
        snapshot,
        frame,
        connected,
    };
    attach(&inner, &target);
    (LiveClient { id }, id)
}

impl LiveClient {
    pub fn close(&self) {
        close_live(self.id);
    }

    /// Send a browser input action over the stream. Falls back to the HTTP
    /// endpoint when the socket is not open yet.
    pub fn send_input(&self, body: Value) {
        let id = self.id;
        let inner = REGISTRY.with(|registry| registry.borrow().get(&id).cloned());
        let Some(inner) = inner else {
            return;
        };
        let open = inner
            .borrow()
            .socket
            .as_ref()
            .is_some_and(|socket| socket.ready_state() == WebSocket::OPEN);
        if open {
            if let Some(socket) = inner.borrow().socket.as_ref() {
                let _ = socket.send_with_str(&body.to_string());
            }
            return;
        }
        let agent_id = inner.borrow().agent_id.clone();
        let encoded = String::from(js_sys::encode_uri_component(&agent_id));
        spawn_local(async move {
            let _ = api::post(
                &format!("/api/v1/agents/{encoded}/browser/live/input"),
                body,
            )
            .await;
        });
    }
}

fn attach(inner: &Shared, target: &Target) {
    if inner.borrow().disposed.get() {
        return;
    }
    let Some(window) = web_sys::window() else {
        return;
    };
    let location = window.location();
    let proto = location.protocol().unwrap_or_else(|_| "http:".to_owned());
    let scheme = if proto == "https:" { "wss" } else { "ws" };
    let host = location.host().unwrap_or_default();
    let encoded = String::from(js_sys::encode_uri_component(&target.agent_id));
    let url = format!("{scheme}://{host}/api/v1/agents/{encoded}/browser/stream");
    let Ok(socket) = WebSocket::new(&url) else {
        schedule_reconnect(inner, target);
        return;
    };

    let mut listeners: Vec<Box<dyn Any>> = Vec::new();
    let previous_url: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let last_frame: Rc<Cell<f64>> = Rc::new(Cell::new(0.0));

    let on_open = Closure::<dyn FnMut()>::new({
        let connected = target.connected;
        move || {
            connected.set(true);
        }
    });
    let _ = socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    listeners.push(Box::new(on_open));

    let on_message = Closure::<dyn FnMut(MessageEvent)>::new({
        let target = target.clone();
        let previous_url = previous_url.clone();
        let last_frame = last_frame.clone();
        move |event: MessageEvent| {
            let data = event.data();
            if let Some(blob) = data.dyn_ref::<Blob>() {
                let now = js_sys::Date::now();
                if now - last_frame.get() < 50.0 {
                    return;
                }
                last_frame.set(now);
                if let Ok(url) = Url::create_object_url_with_blob(blob) {
                    target.frame.set(url.clone());
                    if let Some(old) = previous_url.borrow_mut().replace(url)
                        && let Some(window) = web_sys::window()
                    {
                        let revoke = Closure::<dyn FnMut()>::new(move || {
                            let _ = Url::revoke_object_url(&old);
                        });
                        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                            revoke.as_ref().unchecked_ref(),
                            2000,
                        );
                        revoke.forget();
                    }
                }
                return;
            }
            if let Some(text) = data.as_string()
                && let Ok(value) = serde_json::from_str::<Value>(&text)
            {
                target.snapshot.set(Some(Ok(value)));
            }
        }
    });
    let _ = socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    listeners.push(Box::new(on_message));

    let on_error = Closure::<dyn FnMut(Event)>::new({
        let connected = target.connected;
        move |_| {
            connected.set(false);
        }
    });
    let _ = socket.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    listeners.push(Box::new(on_error));

    let on_close = Closure::<dyn FnMut(Event)>::new({
        let target = target.clone();
        let inner = inner.clone();
        move |_| {
            target.connected.set(false);
            schedule_reconnect(&inner, &target);
        }
    });
    let _ = socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    listeners.push(Box::new(on_close));

    let mut state = inner.borrow_mut();
    if state.disposed.get() {
        let _ = socket.close();
        return;
    }
    state.socket = Some(socket);
    state.listeners = listeners;
}

fn schedule_reconnect(inner: &Shared, target: &Target) {
    if inner.borrow().disposed.get() {
        return;
    }
    let Some(window) = web_sys::window() else {
        return;
    };
    let inner = inner.clone();
    let target = target.clone();
    let timer = Closure::<dyn FnMut()>::new(move || {
        if !inner.borrow().disposed.get() {
            attach(&inner, &target);
        }
    });
    let _ = window
        .set_timeout_with_callback_and_timeout_and_arguments_0(timer.as_ref().unchecked_ref(), 800);
    timer.forget();
}
