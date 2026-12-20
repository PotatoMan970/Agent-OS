//! Home screen: a Grok-bot style roster of agents with generated cartoon icons.
//! Clicking an icon opens a persistent chat with that agent. Pinned agents sit
//! at the top and the grid shows at most three agents per row.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::api;
use crate::live;
use crate::markdown;
use crate::pwa;
use crate::robot;
use crate::views::text;

const LONG_TASK_NOTIFY_MS: f64 = 300_000.0;

fn list_of(data: &Option<Result<Value, String>>) -> Vec<Value> {
    data.as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|value| value["items"].as_array().cloned())
        .unwrap_or_default()
}

fn find_agent(data: &Option<Result<Value, String>>, id: &str) -> Option<Value> {
    list_of(data)
        .into_iter()
        .find(|agent| text(agent, "id") == id)
}

fn agent_title(description: &str, is_main: bool) -> String {
    if is_main {
        return "Main orchestrator".to_owned();
    }
    let trimmed = description.trim();
    if trimmed.is_empty() {
        return "Specialist agent".to_owned();
    }
    trimmed.chars().take(74).collect()
}

/// Draw the agent's mouse position over the live browser image.
fn agent_cursor_overlay(value: &Value, width: f64, height: f64) -> AnyView {
    let cursor = value.get("cursor");
    let x = cursor
        .and_then(|cursor| cursor.get("x"))
        .and_then(Value::as_f64);
    let y = cursor
        .and_then(|cursor| cursor.get("y"))
        .and_then(Value::as_f64);
    match (x, y) {
        (Some(cx), Some(cy)) => {
            let view_box = format!("0 0 {width} {height}");
            let transform = format!("translate({cx:.1} {cy:.1})");
            view! {
                <svg
                    class="browser-live-cursor"
                    viewBox=view_box
                    preserveAspectRatio="xMidYMid meet"
                    aria-hidden="true"
                >
                    <g transform=transform>
                        <circle cx="0" cy="0" r="15" fill="none" stroke="rgba(4,10,18,0.75)" stroke-width="7" />
                        <circle cx="0" cy="0" r="15" fill="none" stroke="#2de2c5" stroke-width="3" />
                        <circle cx="0" cy="0" r="4.5" fill="#2de2c5" stroke="#04101a" stroke-width="2" />
                    </g>
                </svg>
            }
            .into_any()
        }
        _ => view! { <span></span> }.into_any(),
    }
}

pub fn home() -> AnyView {
    let agents: RwSignal<Option<Result<Value, String>>> = RwSignal::new(None);
    let agents_tick = RwSignal::new(0u32);
    let templates: RwSignal<Option<Result<Value, String>>> = RwSignal::new(None);
    let templates_tick = RwSignal::new(0u32);
    let selected_id: RwSignal<Option<String>> = RwSignal::new(None);
    let tasks: RwSignal<Option<Result<Value, String>>> = RwSignal::new(None);
    let tasks_tick = RwSignal::new(0u32);
    let draft = RwSignal::new(String::new());
    let self_edit = RwSignal::new(false);
    let full_autonomous = RwSignal::new(false);
    let chat_msg = RwSignal::new(String::new());
    let name_draft = RwSignal::new(String::new());
    let icon_draft: RwSignal<Value> = RwSignal::new(Value::Null);
    let show_new = RwSignal::new(false);
    let new_template = RwSignal::new("assistant".to_owned());
    let new_name = RwSignal::new(String::new());
    let new_msg = RwSignal::new(String::new());
    let notifications = RwSignal::new(pwa::notification_permission());
    let notify_msg = RwSignal::new(String::new());
    let notify_dismissed = RwSignal::new(false);
    let known_done: RwSignal<HashSet<String>> = RwSignal::new(HashSet::new());
    let suppress_notify = RwSignal::new(false);
    let chats: RwSignal<Option<Result<Value, String>>> = RwSignal::new(None);
    let chats_tick = RwSignal::new(0u32);
    let selected_chat: RwSignal<Option<String>> = RwSignal::new(None);
    let rename_chat_id: RwSignal<Option<String>> = RwSignal::new(None);
    let rename_draft = RwSignal::new(String::new());
    let live_agent: RwSignal<Option<String>> = RwSignal::new(None);
    let live_snapshot: RwSignal<Option<Result<Value, String>>> = RwSignal::new(None);
    let live_frame: RwSignal<String> = RwSignal::new(String::new());
    let live_connected: RwSignal<bool> = RwSignal::new(false);
    let live_input = RwSignal::new(String::new());
    let live_drag = RwSignal::new(None::<(f64, f64, f64, f64)>);
    let live_conn: RwSignal<Option<(String, live::LiveClient)>> = RwSignal::new(None);
    let live_conn_id: RwSignal<Option<u64>> = RwSignal::new(None);
    let tasks_busy = Rc::new(Cell::new(false));

    Effect::new(move |_| {
        let _ = agents_tick.get();
        spawn_local(async move {
            agents.set(Some(api::get("/api/v1/agents").await));
        });
    });
    Effect::new(move |_| {
        let _ = templates_tick.get();
        spawn_local(async move {
            templates.set(Some(api::get("/api/v1/agents/templates").await));
        });
    });
    Effect::new(move |_| {
        spawn_local(async move {
            if let Ok(value) = api::get("/api/v1/settings").await {
                full_autonomous.set(
                    value["settings"]["risk"]["full_autonomous"]
                        .as_bool()
                        .unwrap_or(false),
                );
            }
        });
    });
    Effect::new(move |_| {
        let _ = chats_tick.get();
        let Some(id) = selected_id.get() else {
            chats.set(None);
            return;
        };
        let encoded = String::from(js_sys::encode_uri_component(&id));
        spawn_local(async move {
            let result = api::get(&format!("/api/v1/agents/{encoded}/chats")).await;
            if let Ok(value) = &result {
                let items = value["items"].as_array().cloned().unwrap_or_default();
                let current = selected_chat.get_untracked();
                let still_exists = current
                    .as_deref()
                    .is_some_and(|cid| items.iter().any(|chat| text(chat, "id") == cid));
                if !still_exists {
                    let first = items
                        .first()
                        .map(|chat| text(chat, "id"))
                        .filter(|cid| !cid.is_empty());
                    selected_chat.set(first);
                }
            }
            chats.set(Some(result));
        });
    });
    Effect::new(move |_| {
        let next = live_agent.get();
        let same = live_conn
            .get_untracked()
            .is_some_and(|(id, _)| Some(id.as_str()) == next.as_deref());
        if same {
            return;
        }
        if let Some((_, old)) = live_conn.get_untracked() {
            old.close();
        }
        live_conn_id.set(None);
        live_frame.set(String::new());
        live_connected.set(false);
        live_snapshot.set(None);
        if let Some(agent_id) = next {
            let (client, id) =
                live::connect_live(agent_id.clone(), live_snapshot, live_frame, live_connected);
            live_conn_id.set(Some(id));
            live_conn.set(Some((agent_id, client)));
        } else {
            live_conn.set(None);
        }
    });
    Effect::new(move |_| {
        let _ = tasks_tick.get();
        let Some(id) = selected_id.get() else {
            tasks.set(None);
            return;
        };
        if tasks_busy.get() {
            return;
        }
        tasks_busy.set(true);
        let busy = tasks_busy.clone();
        let encoded = String::from(js_sys::encode_uri_component(&id));
        let chat_id = selected_chat.get();
        spawn_local(async move {
            let path = match chat_id {
                Some(cid) => format!(
                    "/api/v1/agents/{encoded}/conversation?limit=120&chat_id={}",
                    js_sys::encode_uri_component(&cid)
                ),
                None => format!("/api/v1/agents/{encoded}/conversation?limit=120"),
            };
            let result = api::get(&path).await;
            busy.set(false);
            if let Ok(value) = &result {
                let suppress = suppress_notify.get_untracked();
                let permitted = notifications.get_untracked() == "granted";
                let mut pending = Vec::new();
                if let Some(items) = value["items"].as_array() {
                    for task in items {
                        let status = text(task, "status");
                        if status != "completed" && status != "failed" {
                            continue;
                        }
                        let task_id = text(task, "id");
                        let already_seen = known_done.get_untracked().contains(&task_id);
                        if already_seen {
                            continue;
                        }
                        known_done.update(|seen| {
                            seen.insert(task_id);
                        });
                        if suppress || !permitted || status != "completed" {
                            continue;
                        }
                        let created = js_sys::Date::parse(&text(task, "created_at"));
                        let completed = js_sys::Date::parse(&text(task, "completed_at"));
                        if (completed - created) > LONG_TASK_NOTIFY_MS {
                            let agent = text(task, "agent_name");
                            let title = if agent.is_empty() {
                                "Agent replied".to_owned()
                            } else {
                                format!("{agent} replied")
                            };
                            let result_text = text(task, "result");
                            let body: String = if result_text.trim().is_empty() {
                                text(task, "title")
                            } else {
                                result_text.chars().take(160).collect()
                            };
                            pending.push((title, body));
                        }
                    }
                }
                if suppress {
                    suppress_notify.set(false);
                }
                tasks.set(Some(result));
                for (title, body) in pending {
                    let _ = pwa::show_local_notification(&title, &body);
                }
            } else {
                tasks.set(Some(result));
            }
        });
    });

    // While a chat is open, poll the task list so running replies appear.
    // Stop the timer when the Home view is disposed so it never touches
    // disposed reactive signals after navigating to another screen.
    if let Some(window) = web_sys::window() {
        let poll = Closure::<dyn FnMut()>::new(move || {
            if selected_id.get_untracked().is_some() {
                tasks_tick.update(|n| *n = n.wrapping_add(1));
            }
        });
        if let Ok(handle) = window.set_interval_with_callback_and_timeout_and_arguments_0(
            poll.as_ref().unchecked_ref(),
            300,
        ) {
            poll.forget();
            on_cleanup(move || {
                if let Some(window) = web_sys::window() {
                    window.clear_interval_with_handle(handle);
                }
            });
        }
    }
    on_cleanup(move || {
        if let Some(id) = live_conn_id.get_untracked() {
            live::close_live(id);
        }
    });

    let open_agent = move |agent: Value| {
        let id = text(&agent, "id");
        name_draft.set(text(&agent, "name"));
        icon_draft.set(agent.get("icon").cloned().unwrap_or(Value::Null));
        chat_msg.set(String::new());
        draft.set(String::new());
        self_edit.set(false);
        tasks.set(None);
        chats.set(None);
        selected_chat.set(None);
        rename_chat_id.set(None);
        live_agent.set(None);
        live_snapshot.set(None);
        suppress_notify.set(true);
        selected_id.set(Some(id));
    };

    let enable_notifications = move |_: web_sys::MouseEvent| {
        notify_msg.set(String::new());
        spawn_local(async move {
            match pwa::request_notification_permission().await {
                Ok(()) => {
                    notifications.set("granted".to_owned());
                    let mut push_ok = false;
                    if pwa::push_supported()
                        && let Ok(key) = api::get("/api/v1/push/key").await
                    {
                        let public_key = text(&key, "public_key");
                        if !public_key.is_empty()
                            && let Ok((endpoint, p256dh, auth)) =
                                pwa::subscribe_push(&public_key).await
                            && api::post(
                                "/api/v1/push/subscribe",
                                json!({"endpoint": endpoint, "keys": {"p256dh": p256dh, "auth": auth}}),
                            )
                            .await
                            .is_ok()
                        {
                            push_ok = true;
                        }
                    }
                    notify_msg.set(if push_ok {
                        "Notifications are on. This device gets background alerts too.".to_owned()
                    } else {
                        "Notifications are on for this browser. Background alerts need HTTPS or localhost.".to_owned()
                    });
                }
                Err(message) => {
                    notifications.set(pwa::notification_permission());
                    notify_msg.set(message);
                }
            }
        });
    };
    let dismiss_notifications = move |_: web_sys::MouseEvent| {
        notify_dismissed.set(true);
    };

    let notification_banner = move || -> AnyView {
        view! {
            <div class="notify-area">
                {move || {
                    let current = notifications.get();
                    if notify_dismissed.get() || current == "granted" {
                        view! { <span></span> }.into_any()
                    } else if current == "denied" {
                        view! {
                            <div class="notify-card is-blocked">
                                <span class="notify-icon" aria-hidden="true">"🔕"</span>
                                <div class="notify-copy">
                                    <strong>"Notifications are blocked"</strong>
                                    <p class="muted">"Allow notifications for this site in your browser settings to get alerts for long replies."</p>
                                </div>
                            </div>
                        }.into_any()
                    } else {
                        view! {
                            <div class="notify-card" role="region" aria-label="Notification permission">
                                <span class="notify-icon" aria-hidden="true">"🔔"</span>
                                <div class="notify-copy">
                                    <strong>"Get notified when a reply takes over 5 minutes"</strong>
                                    <p class="muted">"Allow notifications on this device. The agent reply arrives even if you leave the chat open."</p>
                                </div>
                                <div class="notify-actions">
                                    <button type="button" class="primary-button" on:click=enable_notifications>"Enable notifications"</button>
                                    <button type="button" class="ghost-button" on:click=dismiss_notifications>"Not now"</button>
                                </div>
                            </div>
                        }.into_any()
                    }
                }}
                {move || (!notify_msg.get().is_empty()).then(|| view! {
                    <p class="form-notice" role="status">{move || notify_msg.get()}</p>
                })}
            </div>
        }
        .into_any()
    };

    let close_agent = move |_| {
        selected_id.set(None);
        selected_chat.set(None);
        live_agent.set(None);
        live_snapshot.set(None);
        chat_msg.set(String::new());
        draft.set(String::new());
        self_edit.set(false);
    };

    let create_agent = move |_| {
        let template_key = new_template.get_untracked();
        let template_input = templates
            .get_untracked()
            .and_then(|result| result.ok())
            .and_then(|value| {
                value["items"]
                    .as_array()
                    .and_then(|items| items.iter().find(|item| text(item, "key") == template_key))
                    .and_then(|item| item.get("input").cloned())
            });
        let Some(mut body) = template_input else {
            new_msg.set("Choose a template first.".to_owned());
            return;
        };
        let name = new_name.get_untracked();
        if !name.trim().is_empty() {
            body["name"] = json!(name.trim());
        }
        body["status"] = json!("active");
        new_msg.set(String::new());
        spawn_local(async move {
            match api::post("/api/v1/agents", body).await {
                Ok(value) => {
                    let agent = value["agent"].clone();
                    new_name.set(String::new());
                    show_new.set(false);
                    agents_tick.update(|n| *n = n.wrapping_add(1));
                    open_agent(agent);
                }
                Err(message) => new_msg.set(message),
            }
        });
    };

    let send_message = move || {
        let Some(id) = selected_id.get_untracked() else {
            return;
        };
        let content = draft.get_untracked().trim().to_owned();
        if content.is_empty() {
            return;
        }
        let title: String = content.chars().take(72).collect();
        draft.set(String::new());
        chat_msg.set(String::new());
        let edit_code = self_edit.get_untracked();
        let chat_id = selected_chat.get_untracked();
        spawn_local(async move {
            let body = json!({
                "agent_id": id,
                "title": title,
                "description": content,
                "self_edit": edit_code,
                "chat_id": chat_id,
            });
            match api::post("/api/v1/tasks", body).await {
                Ok(value) => {
                    tasks_tick.update(|n| *n = n.wrapping_add(1));
                    chats_tick.update(|n| *n = n.wrapping_add(1));
                    if let Some(new_chat) = value["task"]["chat_id"].as_str()
                        && selected_chat.get_untracked().is_none()
                    {
                        selected_chat.set(Some(new_chat.to_owned()));
                    }
                }
                Err(message) => chat_msg.set(message),
            }
        });
    };

    let save_name = move |_| {
        let Some(id) = selected_id.get_untracked() else {
            return;
        };
        let name = name_draft.get_untracked().trim().to_owned();
        if name.is_empty() {
            chat_msg.set("A name is required.".to_owned());
            return;
        }
        chat_msg.set(String::new());
        spawn_local(async move {
            match api::patch(
                &format!("/api/v1/agents/{id}/appearance"),
                json!({"name": name}),
            )
            .await
            {
                Ok(value) => {
                    name_draft.set(text(&value["agent"], "name"));
                    agents_tick.update(|n| *n = n.wrapping_add(1));
                    chat_msg.set("Name saved.".to_owned());
                }
                Err(message) => chat_msg.set(message),
            }
        });
    };

    let save_look = move |_| {
        let Some(id) = selected_id.get_untracked() else {
            return;
        };
        let icon = icon_draft.get_untracked();
        chat_msg.set(String::new());
        spawn_local(async move {
            match api::patch(
                &format!("/api/v1/agents/{id}/appearance"),
                json!({"icon": icon}),
            )
            .await
            {
                Ok(_) => {
                    agents_tick.update(|n| *n = n.wrapping_add(1));
                    chat_msg.set("Look saved.".to_owned());
                }
                Err(message) => chat_msg.set(message),
            }
        });
    };

    let toggle_pin = move |_| {
        let Some(id) = selected_id.get_untracked() else {
            return;
        };
        let pinned = find_agent(&agents.get_untracked(), &id)
            .map(|agent| agent["pinned"] == true)
            .unwrap_or(false);
        chat_msg.set(String::new());
        spawn_local(async move {
            match api::patch(
                &format!("/api/v1/agents/{id}/appearance"),
                json!({"pinned": !pinned}),
            )
            .await
            {
                Ok(_) => {
                    agents_tick.update(|n| *n = n.wrapping_add(1));
                }
                Err(message) => chat_msg.set(message),
            }
        });
    };

    let delete_agent = move |_| {
        let Some(id) = selected_id.get_untracked() else {
            return;
        };
        let name = find_agent(&agents.get_untracked(), &id)
            .map(|agent| text(&agent, "name"))
            .unwrap_or_else(|| "this agent".to_owned());
        let confirmed = web_sys::window()
            .and_then(|window| {
                window
                    .confirm_with_message(&format!(
                        "Delete {name}? It leaves your roster. Old tasks and chat history stay in Tasks."
                    ))
                    .ok()
            })
            .unwrap_or(false);
        if !confirmed {
            return;
        }
        chat_msg.set(String::new());
        spawn_local(async move {
            match api::del(&format!("/api/v1/agents/{id}")).await {
                Ok(_) => {
                    selected_id.set(None);
                    agents_tick.update(|n| *n = n.wrapping_add(1));
                }
                Err(message) => chat_msg.set(message),
            }
        });
    };

    let new_chat = move |_| {
        let Some(id) = selected_id.get_untracked() else {
            return;
        };
        chat_msg.set(String::new());
        spawn_local(async move {
            match api::post(
                &format!("/api/v1/agents/{id}/chats"),
                json!({"title": "New chat"}),
            )
            .await
            {
                Ok(value) => {
                    let cid = text(&value["chat"], "id");
                    rename_chat_id.set(None);
                    selected_chat.set(Some(cid));
                    tasks.set(Some(Ok(json!({"items": []}))));
                    chats_tick.update(|n| *n = n.wrapping_add(1));
                }
                Err(message) => chat_msg.set(message),
            }
        });
    };

    let grid_card = move |agent: Value| {
        let name = text(&agent, "name");
        let description = text(&agent, "description");
        let status = text(&agent, "status");
        let is_main = agent["is_main"] == true;
        let is_pinned = agent["pinned"] == true;
        let icon = agent.get("icon").cloned().unwrap_or(Value::Null);
        let open_value = agent.clone();
        let aria = format!("Chat with {name}");
        let status_class = format!("bot-status is-{status}");
        let status_label = status.clone();
        view! {
            <button
                type="button"
                class=if is_pinned { "bot-card is-pinned" } else { "bot-card" }
                on:click=move |_| open_agent(open_value.clone())
                aria-label=aria
            >
                {is_pinned.then(|| view! { <span class="pin-badge" title="Pinned" aria-label="Pinned">"★"</span> })}
                <span class="bot-avatar-wrap">{robot::robot_svg(&icon, "bot-avatar")}</span>
                <span class="bot-name">{name}</span>
                <span class="bot-role">{agent_title(&description, is_main)}</span>
                <span class=status_class>{status_label}</span>
            </button>
        }
        .into_any()
    };

    view! {
        <div class="page home-page">
            {move || {
                let selected = selected_id.get();
                if let Some(id) = selected {
                    let agent = find_agent(&agents.get(), &id);
                    if let Some(agent) = agent {
                        let agent_name = text(&agent, "name");
                        let agent_name_header = agent_name.clone();
                        let agent_name_empty = agent_name.clone();
                        let description = text(&agent, "description");
                        let status = text(&agent, "status");
                        let pinned = agent["pinned"] == true;
                        let is_main = agent["is_main"] == true;
                        let reply_icon = agent.get("icon").cloned().unwrap_or(Value::Null);
                        let is_active = status == "active";
                        let status_class = format!("bot-status is-{status}");
                        let status_label = status.clone();
                        let pin_label = if pinned { "Unpin" } else { "Pin to top" };
                        let disabled = !is_active;
                        view! {
                            <div class="chat-shell">
                                <header class="chat-head">
                                    <button type="button" class="ghost-button chat-back" on:click=close_agent>
                                        "← All agents"
                                    </button>
                                    <div class="chat-identity">
                                        <span class="chat-avatar-wrap">
                                            {move || robot::robot_svg(&icon_draft.get(), "bot-avatar chat-avatar")}
                                        </span>
                                        <div class="chat-titles">
                                            <h1 class="chat-title">
                                                {move || {
                                                    let current = selected_id
                                                        .get()
                                                        .and_then(|current| find_agent(&agents.get(), &current));
                                                    current
                                                        .map(|value| text(&value, "name"))
                                                        .filter(|value| !value.is_empty())
                                                        .unwrap_or_else(|| agent_name_header.clone())
                                                }}
                                            </h1>
                                            <p class="chat-sub">
                                                {if description.is_empty() { "Specialist agent".to_owned() } else { description.clone() }}
                                            </p>
                                        </div>
                                    </div>
                                    <div class="chat-actions">
                                        <span class=status_class>{status_label}</span>
                                        <button type="button" class="ghost-button" on:click=toggle_pin>
                                            {pin_label}
                                        </button>
                                        <button type="button" class="ghost-button" on:click=new_chat title="Start a fresh chat with this agent">
                                            "New chat"
                                        </button>
                                        {(!is_main).then(|| view! {
                                            <button type="button" class="ghost-button danger-button" on:click=delete_agent>
                                                "Delete"
                                            </button>
                                        })}
                                    </div>
                                </header>

                                {notification_banner()}

                                <details class="chat-history">
                                    <summary class="chat-history-head">
                                        <strong>"Previous chats"</strong>
                                        <span class="muted">{move || match chats.get() {
                                            Some(Ok(value)) => format!("{} chats", value["items"].as_array().map(Vec::len).unwrap_or(0)),
                                            _ => String::new(),
                                        }}</span>
                                    </summary>
                                    {move || match chats.get() {
                                        None => view! { <p class="muted">"Loading chats…"</p> }.into_any(),
                                        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                                        Some(Ok(value)) => {
                                            let items = value["items"].as_array().cloned().unwrap_or_default();
                                            view! {
                                                <div class="chat-history-list">
                                                    {items.into_iter().map(|chat| {
                                                        let cid = text(&chat, "id");
                                                        let title = text(&chat, "title");
                                                        let active = selected_chat.get().as_deref() == Some(cid.as_str());
                                                        let renaming = rename_chat_id.get().as_deref() == Some(cid.as_str());
                                                        let cid_select = cid.clone();
                                                        let cid_rename = cid.clone();
                                                        let cid_delete = cid.clone();
                                                        let cid_save = cid.clone();
                                                        let title_for_button = title.clone();
                                                        let title_for_rename = title.clone();
                                                        view! {
                                                            <div class=if active { "chat-history-row is-active" } else { "chat-history-row" }>
                                                                {if renaming {
                                                                    view! {
                                                                        <input
                                                                            type="text"
                                                                            class="chat-rename-input"
                                                                            autocomplete="off"
                                                                            prop:value=move || rename_draft.get()
                                                                            on:input=move |event| rename_draft.set(event_target_value(&event))
                                                                        />
                                                                        <button type="button" class="ghost-button" on:click=move |_| {
                                                                            let target = cid_save.clone();
                                                                            let new_title = rename_draft.get_untracked().trim().to_owned();
                                                                            if new_title.is_empty() {
                                                                                chat_msg.set("A chat name is required.".to_owned());
                                                                                return;
                                                                            }
                                                                            chat_msg.set(String::new());
                                                                            spawn_local(async move {
                                                                                match api::patch(&format!("/api/v1/chats/{target}"), json!({"title": new_title})).await {
                                                                                    Ok(_) => {
                                                                                        rename_chat_id.set(None);
                                                                                        rename_draft.set(String::new());
                                                                                        chats_tick.update(|n| *n = n.wrapping_add(1));
                                                                                    }
                                                                                    Err(message) => chat_msg.set(message),
                                                                                }
                                                                            });
                                                                        }>"Save"</button>
                                                                        <button type="button" class="ghost-button" on:click=move |_| {
                                                                            rename_chat_id.set(None);
                                                                            rename_draft.set(String::new());
                                                                        }>"Cancel"</button>
                                                                    }.into_any()
                                                                } else {
                                                                    view! {
                                                                        <button type="button" class="chat-history-title" on:click=move |_| {
                                                                            let target = cid_select.clone();
                                                                            rename_chat_id.set(None);
                                                                            selected_chat.set(Some(target));
                                                                        }>{title_for_button}</button>
                                                                        <button type="button" class="ghost-button" on:click=move |_| {
                                                                            rename_chat_id.set(Some(cid_rename.clone()));
                                                                            rename_draft.set(title_for_rename.clone());
                                                                        }>"Rename"</button>
                                                                        <button type="button" class="ghost-button danger-button" on:click=move |_| {
                                                                            let target = cid_delete.clone();
                                                                            let confirmed = web_sys::window()
                                                                                .and_then(|window| window.confirm_with_message("Delete this chat? Task history stays in Tasks.").ok())
                                                                                .unwrap_or(false);
                                                                            if !confirmed {
                                                                                return;
                                                                            }
                                                                            spawn_local(async move {
                                                                                match api::del(&format!("/api/v1/chats/{target}")).await {
                                                                                    Ok(_) => {
                                                                                        if selected_chat.get_untracked().as_deref() == Some(target.as_str()) {
                                                                                            selected_chat.set(None);
                                                                                        }
                                                                                        chats_tick.update(|n| *n = n.wrapping_add(1));
                                                                                    }
                                                                                    Err(message) => chat_msg.set(message),
                                                                                }
                                                                            });
                                                                        }>"Delete"</button>
                                                                    }.into_any()
                                                                }}
                                                            </div>
                                                        }
                                                    }).collect_view()}
                                                </div>
                                            }.into_any()
                                        }
                                    }}
                                </details>

                                <details class="customize-panel">
                                    <summary>"Customize name, icon and sliders"</summary>
                                    <div class="customize-body">
                                        <div class="customize-preview">
                                            {move || robot::robot_svg(&icon_draft.get(), "bot-avatar customize-avatar")}
                                        </div>
                                        <div class="customize-controls">
                                            <label class="field">
                                                <span>"Agent name"</span>
                                                <input
                                                    type="text"
                                                    autocomplete="off"
                                                    prop:value=move || name_draft.get()
                                                    on:input=move |event| name_draft.set(event_target_value(&event))
                                                />
                                            </label>
                                            <div class="form-actions">
                                                <button type="button" class="primary-button" on:click=save_name>"Save name"</button>
                                                <button
                                                    type="button"
                                                    class="ghost-button"
                                                    on:click=move |_| icon_draft.set(robot::random_icon())
                                                >
                                                    "🎲 Randomize"
                                                </button>
                                                <button type="button" class="ghost-button" on:click=save_look>"Save look"</button>
                                            </div>
                                            <div class="slider-grid">
                                                {robot::SLIDERS
                                                    .iter()
                                                    .map(|(key, label, min, max)| robot::icon_slider(label, key, *min, *max, icon_draft))
                                                    .collect_view()}
                                            </div>
                                        </div>
                                    </div>
                                </details>

                                {move || (!chat_msg.get().is_empty()).then(|| view! {
                                    <p class="form-notice" role="status">{move || chat_msg.get()}</p>
                                })}

                                <section class="chat-transcript" aria-label="Conversation">
                                    {move || match tasks.get() {
                                        None => view! { <p class="muted">"Loading conversation…"</p> }.into_any(),
                                        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                                        Some(Ok(value)) => {
                                            let mut items = value["items"].as_array().cloned().unwrap_or_default();
                                            items.reverse();
                                            let mut grouped: Vec<Value> = Vec::with_capacity(items.len());
                                            let mut g = 0;
                                            while g < items.len() {
                                                let is_tool = text(&items[g], "item_type") == "event" && text(&items[g], "kind") == "tool_used";
                                                if !is_tool {
                                                    grouped.push(items[g].clone());
                                                    g += 1;
                                                    continue;
                                                }
                                                let mut tools: Vec<String> = Vec::new();
                                                let mut last = items[g].clone();
                                                while g < items.len()
                                                    && text(&items[g], "item_type") == "event"
                                                    && text(&items[g], "kind") == "tool_used"
                                                {
                                                    tools.push(text(&items[g]["data"], "tool_id"));
                                                    last = items[g].clone();
                                                    g += 1;
                                                }
                                                let mut merged = last;
                                                merged["kind"] = json!("tool_run");
                                                merged["data"]["tools"] = json!(tools);
                                                grouped.push(merged);
                                            }
                                            let items = grouped;
                                            if items.is_empty() {
                                                view! {
                                                    <div class="chat-empty">
                                                        <span class="chat-wave" aria-hidden="true">"👋"</span>
                                                        <p class="chat-empty-title">"Say hello to "{agent_name_empty.clone()}</p>
                                                        <p class="muted">"Talk naturally. This agent remembers earlier messages in this chat."</p>
                                                    </div>
                                                }.into_any()
                                            } else {
                                                let mut browser_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
                                                let mut browser_last: std::collections::HashMap<String, String> = std::collections::HashMap::new();
                                                for item in &items {
                                                    if text(item, "item_type") == "event" && text(item, "kind") == "browser_opened" {
                                                        let agent_key = text(&item["data"], "agent_id");
                                                        *browser_counts.entry(agent_key.clone()).or_insert(0) += 1;
                                                        browser_last.insert(agent_key, text(item, "id"));
                                                    }
                                                }
                                                view! {
                                                    <div class="chat-messages">
                                                        {items.into_iter().map(|task| {
                                                            if text(&task, "item_type") == "event" {
                                                                let kind = text(&task, "kind");
                                                                let content = text(&task, "content");
                                                                let created = text(&task, "created_at");
                                                                if kind == "tool_run" {
                                                                    let mut chips: Vec<(String, usize)> = Vec::new();
                                                                    for tool in task["data"]["tools"].as_array().cloned().unwrap_or_default() {
                                                                        let name = tool.as_str().unwrap_or("").to_owned();
                                                                        if let Some(entry) = chips.iter_mut().find(|(existing, _)| *existing == name) {
                                                                            entry.1 += 1;
                                                                        } else {
                                                                            chips.push((name, 1));
                                                                        }
                                                                    }
                                                                    let chips = chips.into_iter().map(|(name, count)| {
                                                                        if count > 1 {
                                                                            view! { <span class="chat-tool-chip">{name}" x"{count}</span> }.into_any()
                                                                        } else {
                                                                            view! { <span class="chat-tool-chip">{name}</span> }.into_any()
                                                                        }
                                                                    }).collect_view();
                                                                    return view! {
                                                                        <div class="chat-tool-row">
                                                                            <span class="chat-tool-label">"Used tools"</span>
                                                                            <div class="chat-tool-chips">{chips}</div>
                                                                            <span class="bubble-meta">{created}</span>
                                                                        </div>
                                                                    }.into_any();
                                                                }
                                                                if kind == "browser_handover" {
                                                                    let open_agent = text(&task["data"], "agent_id");
                                                                    return view! {
                                                                        <div class="chat-event is-handover">
                                                                            <span class="chat-event-icon" aria-hidden="true">"🙋"</span>
                                                                            <div class="chat-event-copy">
                                                                                <span class="chat-event-text">{content}</span>
                                                                                <span class="bubble-meta">{created}</span>
                                                                            </div>
                                                                            <button
                                                                                type="button"
                                                                                class="primary-button chat-event-open"
                                                                                on:click=move |_| {
                                                                                    live_snapshot.set(None);
                                                                                    live_input.set(String::new());
                                                                                    live_agent.set(Some(open_agent.clone()));
                                                                                }
                                                                            >"Open browser"</button>
                                                                        </div>
                                                                    }.into_any();
                                                                }
                                                                if kind != "browser_opened" {
                                                                    let class = if kind == "delegated" { "chat-notice is-delegated" } else { "chat-notice" };
                                                                    return view! {
                                                                        <div class=class>
                                                                            <span class="chat-notice-text">{content}</span>
                                                                            <span class="bubble-meta">{created}</span>
                                                                        </div>
                                                                    }.into_any();
                                                                }
                                                                let open_agent = text(&task["data"], "agent_id");
                                                                let count = *browser_counts.get(&open_agent).unwrap_or(&1);
                                                                if browser_last.get(&open_agent).map(|id| id.as_str()) != Some(text(&task, "id").as_str()) {
                                                                    return view! { <span></span> }.into_any();
                                                                }
                                                                return view! {
                                                                    <div class="chat-event">
                                                                        <span class="chat-event-icon" aria-hidden="true">"🌐"</span>
                                                                        <div class="chat-event-copy">
                                                                            <span class="chat-event-text">
                                                                                {content}
                                                                                {(count > 1).then(|| view! { <sub class="chat-event-count">{format!("x{count}")}</sub> })}
                                                                            </span>
                                                                            <span class="bubble-meta">{created}</span>
                                                                        </div>
                                                                        <button
                                                                            type="button"
                                                                            class="ghost-button chat-event-open"
                                                                            on:click=move |_| {
                                                                                live_snapshot.set(None);
                                                                                live_agent.set(Some(open_agent.clone()));
                                                                            }
                                                                        >"Open"</button>
                                                                    </div>
                                                                }.into_any();
                                                            }
                                                            let user_text = text(&task, "description");
                                                            let sender_name = {
                                                                let value = text(&task, "sender_name");
                                                                if value.is_empty() { "You".to_owned() } else { value }
                                                            };
                                                            let created_by = text(&task, "created_by");
                                                            let delegated = created_by != "owner";
                                                            let task_status = text(&task, "status");
                                                            let result = text(&task, "result");
                                                            let error = text(&task, "error");
                                                            let created = text(&task, "created_at");
                                                            let live_content = text(&task, "live_content");
                                                            let live_thinking = text(&task, "live_thinking");
                                                            let saved_thinking = text(&task, "thinking");
                                                            let thinking_text = if live_thinking.trim().is_empty() {
                                                                saved_thinking.clone()
                                                            } else if saved_thinking.trim().is_empty() {
                                                                live_thinking.clone()
                                                            } else {
                                                                format!("{saved_thinking}\n\n{live_thinking}")
                                                            };
                                                            let live = matches!(task_status.as_str(), "queued" | "running" | "waiting_children");
                                                            let streaming = live && !live_content.trim().is_empty();
                                                            let thinking_streaming = live && !live_thinking.trim().is_empty();
                                                            let thinking_open = live && !thinking_text.trim().is_empty();
                                                            let thinking = live;
                                                            let thinking_block = if !thinking_text.trim().is_empty() {
                                                                let thinking_label = if thinking_streaming {
                                                                    "Thinking…"
                                                                } else if live {
                                                                    "Thinking"
                                                                } else {
                                                                    "Show thinking"
                                                                };
                                                                view! {
                                                                    <details class="thinking-block" open=thinking_open>
                                                                        <summary>{thinking_label}</summary>
                                                                        <div class="thinking-body" inner_html=markdown::render(&thinking_text)></div>
                                                                    </details>
                                                                }.into_any()
                                                            } else {
                                                                view! { <span class="thinking-empty"></span> }.into_any()
                                                            };
                                                            let body = match task_status.as_str() {
                                                                "completed" => if result.is_empty() {
                                                                    view! { <p>"Done."</p> }.into_any()
                                                                } else {
                                                                    view! { <div class="markdown-body" inner_html=markdown::render(&result)></div> }.into_any()
                                                                },
                                                                "failed" => view! { <p class="bubble-error">"Could not complete this: "{error}</p> }.into_any(),
                                                                "waiting_approval" => view! { <p>"Waiting for your approval. Open Approvals to continue."</p> }.into_any(),
                                                                "waiting_user" => view! { <p>"Waiting for you to help in the browser. Open the browser view, finish the human step, then return control."</p> }.into_any(),
                                                                "cancelled" => view! { <p>"Cancelled."</p> }.into_any(),
                                                                "queued" | "running" | "waiting_children" => if streaming {
                                                                    view! {
                                                                        <div class="markdown-body is-streaming" inner_html=markdown::render(&live_content)></div>
                                                                        <span class="stream-cursor" aria-hidden="true"></span>
                                                                    }.into_any()
                                                                } else {
                                                                    view! {
                                                                        <p class="thinking-line">
                                                                            "Thinking"
                                                                            <span class="typing-dots" aria-hidden="true"><span></span><span></span><span></span></span>
                                                                        </p>
                                                                    }.into_any()
                                                                },
                                                                _ => view! { <p>"Thinking…"</p> }.into_any(),
                                                            };
                                                            let status_label = if streaming { "streaming".to_owned() } else { task_status.clone() };
                                                            let task_id = text(&task, "id");
                                                            let can_stop = matches!(task_status.as_str(), "queued" | "running" | "waiting_approval" | "waiting_children" | "waiting_user");
                                                            view! {
                                                                <div class="chat-turn">
                                                                    <div class=if delegated { "bubble bubble-owner bubble-delegated" } else { "bubble bubble-owner" }>
                                                                        <span class="bubble-sender">{sender_name}</span>
                                                                        <p>{user_text}</p>
                                                                        <span class="bubble-meta">{created}</span>
                                                                    </div>
                                                                    <div class="agent-reply">
                                                                        <span class="reply-avatar" aria-hidden="true">
                                                                            {robot::robot_svg(&reply_icon, "reply-avatar-svg")}
                                                                        </span>
                                                                        <div class="bubble bubble-agent" class:is-thinking=thinking>
                                                                            {thinking_block}
                                                                            {body}
                                                                            <div class="bubble-footer">
                                                                                <span class="bubble-meta">{status_label}</span>
                                                                                {can_stop.then(|| {
                                                                                    let stop_id = task_id.clone();
                                                                                    view! {
                                                                                        <button
                                                                                            type="button"
                                                                                            class="ghost-button stop-task"
                                                                                            title="Stop this task"
                                                                                            on:click=move |_| {
                                                                                                let target = stop_id.clone();
                                                                                                spawn_local(async move {
                                                                                                    match api::post(&format!("/api/v1/tasks/{target}/cancel"), json!({})).await {
                                                                                                        Ok(_) => {
                                                                                                            tasks_tick.update(|n| *n = n.wrapping_add(1));
                                                                                                            chats_tick.update(|n| *n = n.wrapping_add(1));
                                                                                                        }
                                                                                                        Err(message) => chat_msg.set(message),
                                                                                                    }
                                                                                                });
                                                                                            }
                                                                                        >"Stop"</button>
                                                                                    }
                                                                                })}
                                                                            </div>
                                                                        </div>
                                                                    </div>
                                                                </div>
                                                            }.into_any()
                                                        }).collect_view()}
                                                    </div>
                                                }.into_any()
                                            }
                                        }
                                    }}
                                </section>

                                <div class="chat-composer">
                                    <textarea
                                        rows="2"
                                        placeholder=if disabled {
                                            "This agent is paused. Activate it on the Agents screen to chat."
                                        } else {
                                            "Message this agent…"
                                        }
                                        aria-label="Message this agent"
                                        disabled=disabled
                                        prop:value=move || draft.get()
                                        on:input=move |event| draft.set(event_target_value(&event))
                                        on:keydown=move |event: web_sys::KeyboardEvent| {
                                            if event.key() == "Enter" && !event.shift_key() && !event.is_composing() {
                                                event.prevent_default();
                                                send_message();
                                            }
                                        }
                                    ></textarea>
                                    <button
                                        type="button"
                                        class="primary-button chat-send"
                                        disabled=disabled
                                        on:click=move |_| send_message()
                                    >
                                        "Send"
                                    </button>
                                </div>
                                <button
                                    type="button"
                                    class="self-edit-toggle"
                                    class:is-on=move || self_edit.get()
                                    aria-pressed=move || if self_edit.get() { "true" } else { "false" }
                                    on:click=move |_| self_edit.update(|value| *value = !*value)
                                >
                                    <span class="self-edit-switch" aria-hidden="true">
                                        <span class="self-edit-knob"></span>
                                    </span>
                                    <span class="self-edit-copy">
                                        <strong>"Self-edit mode"</strong>
                                        <small>{move || if full_autonomous.get() {
                                            "Work on the Agent OS source code. Full autonomous mode is ON: file writes and shell commands run without approval.".to_owned()
                                        } else {
                                            "Work on the Agent OS source code. File writes and shell commands wait for your approval unless Full autonomous mode is on.".to_owned()
                                        }}</small>
                                    </span>
                                </button>
                                <p class="hint chat-footnote">
                                    "Signed in to the same agent with version v"
                                    {text(&agent, "version")}
                                    ". Each message is durable and goes through the policy gateway."
                                </p>

                                {move || {
                                    let Some(open_id) = live_agent.get() else {
                                        return view! { <span></span> }.into_any();
                                    };
                                    let agent_name = find_agent(&agents.get(), &open_id)
                                        .map(|value| text(&value, "name"))
                                        .unwrap_or_else(|| "Agent".to_owned());
                                    let modal_agent_id = open_id.clone();
                                    let full_tab_agent = open_id.clone();
                                    let live_link = live_conn.get().map(|(_, client)| client);
                                    view! {
                                        <div class="browser-modal-backdrop">
                                            <div class="browser-modal" role="dialog" aria-label="Live agent browser">
                                                <header class="browser-modal-head">
                                                    <div class="browser-modal-titles">
                                                        <strong>{format!("{agent_name} opened a browser")}</strong>
                                                        {move || match live_snapshot.get() {
                                                            Some(Ok(value)) if value["open"] == true => {
                                                                let title = text(&value, "title");
                                                                let url = text(&value, "url");
                                                                if title.is_empty() {
                                                                    view! { <span class="muted">{url}</span> }.into_any()
                                                                } else {
                                                                    view! { <span class="muted">{format!("{title} · {url}")}</span> }.into_any()
                                                                }
                                                            }
                                                            _ => view! { <span class="muted">"Live view"</span> }.into_any(),
                                                        }}
                                                    </div>
                                                    <div class="browser-modal-actions">
                                                        <button
                                                            type="button"
                                                            class="ghost-button"
                                                            on:click=move |_| {
                                                                let url = format!("/live-browser?agent={}", js_sys::encode_uri_component(&full_tab_agent));
                                                                if let Some(window) = web_sys::window() {
                                                                    let _ = window.open_with_url_and_target(&url, "_blank");
                                                                }
                                                            }
                                                        >"Open full tab"</button>
                                                        <button type="button" class="ghost-button" on:click=move |_| {
                                                            live_agent.set(None);
                                                            live_snapshot.set(None);
                                                        }>"Close"</button>
                                                    </div>
                                                </header>
                                                <div class="browser-modal-body">
                                                    {move || match live_snapshot.get() {
                                                        None => view! { <p class="muted">"Connecting to the agent's browser…"</p> }.into_any(),
                                                        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                                                        Some(Ok(value)) => {
                                                            if value["open"] == true {
                                                                let width = value["width"].as_f64().unwrap_or(1280.0);
                                                                let height = value["height"].as_f64().unwrap_or(900.0);
                                                                let awaiting = value["awaiting_user"].as_bool().unwrap_or(false);
                                                                let cursor_overlay = agent_cursor_overlay(&value, width, height);
                                                                let move_client = live_link;
                                                                let on_move = move |ev: web_sys::MouseEvent| {
                                                                    let Some(target) = ev.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok()) else { return; };
                                                                    let rect = target.get_bounding_client_rect();
                                                                    if rect.width() <= 0.0 || rect.height() <= 0.0 { return; }
                                                                    let x = ((ev.client_x() as f64 - rect.left()) / rect.width() * width).clamp(0.0, width);
                                                                    let y = ((ev.client_y() as f64 - rect.top()) / rect.height() * height).clamp(0.0, height);
                                                                    if let Some(client) = move_client {
                                                                        client.send_input(json!({"action": "move", "x": x, "y": y}));
                                                                    }
                                                                };
                                                                let on_leave = move |_: web_sys::MouseEvent| {};
                                                                let down = move |ev: web_sys::MouseEvent| {
                                                                    let Some(target) = ev.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok()) else { return; };
                                                                    let rect = target.get_bounding_client_rect();
                                                                    if rect.width() <= 0.0 || rect.height() <= 0.0 { return; }
                                                                    let x = ((ev.client_x() as f64 - rect.left()) / rect.width() * width).clamp(0.0, width);
                                                                    let y = ((ev.client_y() as f64 - rect.top()) / rect.height() * height).clamp(0.0, height);
                                                                    live_drag.set(Some((ev.client_x() as f64, ev.client_y() as f64, x, y)));
                                                                };
                                                                let up_client = live_link;
                                                                let up = move |ev: web_sys::MouseEvent| {
                                                                    let Some((start_cx, start_cy, start_x, start_y)) = live_drag.get_untracked() else { return; };
                                                                    live_drag.set(None);
                                                                    let Some(target) = ev.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok()) else { return; };
                                                                    let rect = target.get_bounding_client_rect();
                                                                    if rect.width() <= 0.0 || rect.height() <= 0.0 { return; }
                                                                    let end_x = (ev.client_x() as f64 - rect.left()) / rect.width() * width;
                                                                    let end_y = (ev.client_y() as f64 - rect.top()) / rect.height() * height;
                                                                    let moved = ((ev.client_x() as f64 - start_cx).powi(2) + (ev.client_y() as f64 - start_cy).powi(2)).sqrt();
                                                                    let body = if moved > 5.0 {
                                                                        json!({"action":"drag","from_x":start_x,"from_y":start_y,"to_x":end_x,"to_y":end_y})
                                                                    } else {
                                                                        json!({"action":"click","x":start_x,"y":start_y})
                                                                    };
                                                                    if let Some(client) = up_client {
                                                                        client.send_input(body);
                                                                    }
                                                                };
                                                                let type_client = live_link;
                                                                let send_type = move |_| {
                                                                    let value = live_input.get();
                                                                    if value.is_empty() { return; }
                                                                    live_input.set(String::new());
                                                                    if let Some(client) = type_client {
                                                                        client.send_input(json!({"action":"type","text": value}));
                                                                    }
                                                                };
                                                                let keys = ["Enter", "Tab", "Backspace"].into_iter().map(|key| {
                                                                    let client = live_link;
                                                                    view! {
                                                                        <button
                                                                            type="button"
                                                                            class="ghost-button browser-key"
                                                                            on:click=move |_| {
                                                                                let key = key.to_owned();
                                                                                if let Some(client) = client {
                                                                                    client.send_input(json!({"action":"press","key": key}));
                                                                                }
                                                                            }
                                                                        >{key}</button>
                                                                    }
                                                                }).collect_view();
                                                                let return_agent = modal_agent_id.clone();
                                                                let return_control = move |_| {
                                                                    let encoded = String::from(js_sys::encode_uri_component(&return_agent));
                                                                    spawn_local(async move {
                                                                        match api::post(&format!("/api/v1/agents/{encoded}/browser/handover/complete"), json!({})).await {
                                                                            Ok(_) => {
                                                                                live_agent.set(None);
                                                                                live_snapshot.set(None);
                                                                                tasks_tick.update(|n| *n = n.wrapping_add(1));
                                                                                chats_tick.update(|n| *n = n.wrapping_add(1));
                                                                            }
                                                                            Err(message) => live_snapshot.set(Some(Err(message))),
                                                                        }
                                                                    });
                                                                };
                                                                view! {
                                                                    <div class="browser-handover-area">
                                                                        {(awaiting).then(|| view! {
                                                                            <div class="browser-handover-bar">
                                                                                <span>"You have control. Finish the human step, then return control."</span>
                                                                                <button type="button" class="primary-button" on:click=return_control>"Return control to agent"</button>
                                                                            </div>
                                                                        })}
                                                                        <div class="browser-live-stage">
                                                                            <img
                                                                                class="browser-live-image is-interactive"
                                                                                src=move || {
                                                                                    let frame = live_frame.get();
                                                                                    if frame.is_empty() {
                                                                                        "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7".to_owned()
                                                                                    } else {
                                                                                        frame
                                                                                    }
                                                                                }
                                                                                alt="Live view of the agent browser"
                                                                                draggable="false"
                                                                                on:mousedown=down
                                                                                on:mouseup=up
                                                                                on:mousemove=on_move
                                                                                on:mouseleave=on_leave
                                                                            />
                                                                            {cursor_overlay}
                                                                        </div>
                                                                        <div class="browser-controls">
                                                                            <input
                                                                                type="text"
                                                                                placeholder="Type into the page…"
                                                                                prop:value=move || live_input.get()
                                                                                on:input=move |event| live_input.set(event_target_value(&event))
                                                                            />
                                                                            <button type="button" class="primary-button" on:click=send_type>"Type"</button>
                                                                            {keys}
                                                                        </div>
                                                                    </div>
                                                                }.into_any()
                                                            } else {
                                                                let error = text(&value, "error");
                                                                let message = if error.is_empty() {
                                                                    "The agent's browser is closed.".to_owned()
                                                                } else {
                                                                    format!("The agent's browser is not available: {error}")
                                                                };
                                                                view! { <p class="muted">{message}</p> }.into_any()
                                                            }
                                                        }
                                                    }}
                                                </div>
                                            </div>
                                        </div>
                                    }.into_any()
                                }}
                            </div>
                        }
                        .into_any()
                    } else {
                        view! {
                            <div class="home-shell">
                                <p class="muted">"Select an agent again."</p>
                                <button type="button" class="ghost-button" on:click=close_agent>"Back to agents"</button>
                            </div>
                        }.into_any()
                    }
                } else {
                    view! {
                        <div class="home-shell">
                            {notification_banner()}
                            <header class="home-head">
                                <div>
                                    <p class="eyebrow">"Your team"</p>
                                    <h1 class="home-title">"Choose an agent to chat"</h1>
                                    <p class="lede">"Each agent keeps its own chats, memory, and working style."</p>
                                </div>
                                <button
                                    type="button"
                                    class="primary-button"
                                    on:click=move |_| show_new.update(|open| *open = !*open)
                                >
                                    {move || if show_new.get() { "Close" } else { "+ New agent" }}
                                </button>
                            </header>

                            {move || show_new.get().then(|| view! {
                                <section class="panel new-agent-panel">
                                    <h2 class="panel-title">"Create a specialist agent"</h2>
                                    <div class="form-grid">
                                        <label class="field">
                                            <span>"Template"</span>
                                            <select
                                                prop:value=move || new_template.get()
                                                on:change=move |event| new_template.set(event_target_value(&event))
                                            >
                                                {move || {
                                                    let items = templates
                                                        .get()
                                                        .and_then(|result| result.ok())
                                                        .and_then(|value| value["items"].as_array().cloned())
                                                        .unwrap_or_default();
                                                    items.into_iter().map(|item| {
                                                        let key = text(&item, "key");
                                                        let name = text(&item, "name");
                                                        view! { <option value=key>{name}</option> }.into_any()
                                                    }).collect_view()
                                                }}
                                            </select>
                                        </label>
                                        <label class="field">
                                            <span>"Optional name"</span>
                                            <input
                                                type="text"
                                                autocomplete="off"
                                                placeholder="Leave blank for the template name"
                                                prop:value=move || new_name.get()
                                                on:input=move |event| new_name.set(event_target_value(&event))
                                            />
                                        </label>
                                    </div>
                                    <div class="form-actions">
                                        <button type="button" class="primary-button" on:click=create_agent>"Create agent"</button>
                                    </div>
                                    {move || (!new_msg.get().is_empty()).then(|| view! {
                                        <p class="form-error" role="alert">{move || new_msg.get()}</p>
                                    })}
                                </section>
                            })}

                            {move || match agents.get() {
                                None => view! { <p class="muted">"Loading agents…"</p> }.into_any(),
                                Some(Err(message)) => view! { <p class="form-error" role="alert">{message}</p> }.into_any(),
                                Some(Ok(_)) => {
                                    let all = list_of(&agents.get());
                                    let pinned: Vec<Value> = all.iter().filter(|agent| agent["pinned"] == true).cloned().collect();
                                    let others: Vec<Value> = all.iter().filter(|agent| agent["pinned"] != true).cloned().collect();
                                    view! {
                                        <div class="bot-sections">
                                            {(!pinned.is_empty()).then(|| view! {
                                                <section class="bot-section" aria-label="Pinned agents">
                                                    <div class="bot-section-head">
                                                        <h2 class="bot-section-title">"Pinned"</h2>
                                                        <span class="muted">{format!("{} pinned", pinned.len())}</span>
                                                    </div>
                                                    <div class="bot-grid">
                                                        {pinned.into_iter().map(&grid_card).collect_view()}
                                                    </div>
                                                </section>
                                            })}
                                            <section class="bot-section" aria-label="All agents">
                                                <div class="bot-section-head">
                                                    <h2 class="bot-section-title">{if others.is_empty() { "All agents" } else { "Your agents" }}</h2>
                                                    <span class="muted">{format!("{} agents", all.len())}</span>
                                                </div>
                                                <div class="bot-grid">
                                                    {others.into_iter().map(&grid_card).collect_view()}
                                                    <button type="button" class="bot-card bot-add" on:click=move |_| show_new.update(|open| *open = !*open)>
                                                        <span class="bot-add-plus" aria-hidden="true">"+"</span>
                                                        <span class="bot-name">"New agent"</span>
                                                        <span class="bot-role">"Pick a specialist template"</span>
                                                    </button>
                                                </div>
                                            </section>
                                        </div>
                                    }.into_any()
                                }
                            }}
                        </div>
                    }.into_any()
                }
            }}
        </div>
    }
    .into_any()
}

/// Standalone full-tab live view of an agent's browser.
pub fn live_browser_page(agent_id: String) -> AnyView {
    let snapshot: RwSignal<Option<Result<Value, String>>> = RwSignal::new(None);
    let frame: RwSignal<String> = RwSignal::new(String::new());
    let connected: RwSignal<bool> = RwSignal::new(false);
    let input = RwSignal::new(String::new());
    let drag = RwSignal::new(None::<(f64, f64, f64, f64)>);
    let encoded = String::from(js_sys::encode_uri_component(&agent_id));
    let (client, client_id) = live::connect_live(agent_id.clone(), snapshot, frame, connected);
    on_cleanup(move || live::close_live(client_id));

    if let Some(document) = web_sys::window().and_then(|window| window.document()) {
        document.set_title("Live browser · Agent OS");
    }

    let submit = {
        let client = client.clone();
        move || {
            let value = input.get_untracked();
            if value.is_empty() {
                return;
            }
            input.set(String::new());
            client.send_input(json!({"action": "type", "text": value}));
        }
    };
    let submit_button = {
        let submit = submit.clone();
        move |_: web_sys::MouseEvent| submit()
    };
    let submit_enter = {
        let submit = submit.clone();
        move |event: web_sys::KeyboardEvent| {
            if event.key() == "Enter" {
                event.prevent_default();
                submit();
            }
        }
    };
    let press = {
        let client = client.clone();
        move |key: &'static str| {
            client.send_input(json!({"action": "press", "key": key}));
        }
    };
    let scroll = {
        let client = client.clone();
        move |direction: &'static str| {
            client.send_input(json!({"action": "scroll", "direction": direction, "delta_y": 700}));
        }
    };
    let return_control = {
        let encoded = encoded.clone();
        move |_: web_sys::MouseEvent| {
            let encoded = encoded.clone();
            spawn_local(async move {
                match api::post(
                    &format!("/api/v1/agents/{encoded}/browser/handover/complete"),
                    json!({}),
                )
                .await
                {
                    Ok(_) => {}
                    Err(message) => snapshot.set(Some(Err(message))),
                }
            });
        }
    };
    let keys: Vec<AnyView> = [
        "Enter",
        "Tab",
        "Backspace",
        "Escape",
        "ArrowUp",
        "ArrowDown",
    ]
    .into_iter()
    .map(|key| {
        let press = press.clone();
        let label = match key {
            "ArrowUp" => "↑",
            "ArrowDown" => "↓",
            other => other,
        };
        view! {
            <button
                type="button"
                class="ghost-button browser-key"
                title=key
                on:click=move |_| press(key)
            >{label}</button>
        }
        .into_any()
    })
    .collect();
    let scroll_up = {
        let scroll = scroll.clone();
        move |_: web_sys::MouseEvent| scroll("up")
    };
    let scroll_down = {
        let scroll = scroll.clone();
        move |_: web_sys::MouseEvent| scroll("down")
    };

    view! {
        <div class="live-browser-page">
            <header class="live-browser-top">
                <div class="live-browser-titles">
                    <strong>"Live agent browser"</strong>
                    {move || match snapshot.get() {
                        Some(Ok(value)) if value["open"] == true => {
                            let title = text(&value, "title");
                            let url = text(&value, "url");
                            if title.is_empty() {
                                view! { <span class="muted">{url}</span> }.into_any()
                            } else {
                                view! { <span class="muted">{format!("{title} · {url}")}</span> }.into_any()
                            }
                        }
                        _ => view! { <span class="muted">"Live view"</span> }.into_any(),
                    }}
                </div>
                <div class="live-browser-actions">
                    <span class="muted">
                        {move || if connected.get() { "Live" } else { "Reconnecting…" }}
                    </span>
                    {move || match snapshot.get() {
                        Some(Ok(value)) if value["awaiting_user"] == true => {
                            let back = return_control.clone();
                            view! {
                                <button type="button" class="primary-button" on:click=back>"Return control to agent"</button>
                            }.into_any()
                        }
                        _ => view! { <span></span> }.into_any(),
                    }}
                </div>
            </header>
            <div class="live-browser-stage">
                {move || match snapshot.get() {
                    None => view! { <p class="muted">"Connecting to the agent's browser…"</p> }.into_any(),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        if value["open"] == true {
                            let width = value["width"].as_f64().unwrap_or(1280.0);
                            let height = value["height"].as_f64().unwrap_or(900.0);
                            let cursor_overlay = agent_cursor_overlay(&value, width, height);
                            let move_client = client.clone();
                            let on_move = move |ev: web_sys::MouseEvent| {
                                let Some(target) = ev.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok()) else { return; };
                                let rect = target.get_bounding_client_rect();
                                if rect.width() <= 0.0 || rect.height() <= 0.0 { return; }
                                let x = ((ev.client_x() as f64 - rect.left()) / rect.width() * width).clamp(0.0, width);
                                let y = ((ev.client_y() as f64 - rect.top()) / rect.height() * height).clamp(0.0, height);
                                move_client.send_input(json!({"action": "move", "x": x, "y": y}));
                            };
                            let on_leave = move |_: web_sys::MouseEvent| {};
                            let down = move |ev: web_sys::MouseEvent| {
                                let Some(target) = ev.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok()) else { return; };
                                let rect = target.get_bounding_client_rect();
                                if rect.width() <= 0.0 || rect.height() <= 0.0 { return; }
                                let x = ((ev.client_x() as f64 - rect.left()) / rect.width() * width).clamp(0.0, width);
                                let y = ((ev.client_y() as f64 - rect.top()) / rect.height() * height).clamp(0.0, height);
                                drag.set(Some((ev.client_x() as f64, ev.client_y() as f64, x, y)));
                            };
                            let up_client = client.clone();
                            let up = move |ev: web_sys::MouseEvent| {
                                let Some((start_cx, start_cy, start_x, start_y)) = drag.get_untracked() else { return; };
                                drag.set(None);
                                let Some(target) = ev.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok()) else { return; };
                                let rect = target.get_bounding_client_rect();
                                if rect.width() <= 0.0 || rect.height() <= 0.0 { return; }
                                let end_x = (ev.client_x() as f64 - rect.left()) / rect.width() * width;
                                let end_y = (ev.client_y() as f64 - rect.top()) / rect.height() * height;
                                let moved = ((ev.client_x() as f64 - start_cx).powi(2) + (ev.client_y() as f64 - start_cy).powi(2)).sqrt();
                                let body = if moved > 5.0 {
                                    json!({"action": "drag", "from_x": start_x, "from_y": start_y, "to_x": end_x, "to_y": end_y})
                                } else {
                                    json!({"action": "click", "x": start_x, "y": start_y})
                                };
                                up_client.send_input(body);
                            };
                            view! {
                                <img
                                    class="browser-live-image is-interactive"
                                    src=move || {
                                        let current = frame.get();
                                        if current.is_empty() {
                                            "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7".to_owned()
                                        } else {
                                            current
                                        }
                                    }
                                    alt="Live view of the agent browser"
                                    draggable="false"
                                    on:mousedown=down
                                    on:mouseup=up
                                    on:mousemove=on_move
                                    on:mouseleave=on_leave
                                />
                                {cursor_overlay}
                            }.into_any()
                        } else {
                            let error = text(&value, "error");
                            let message = if error.is_empty() {
                                "The agent's browser is closed.".to_owned()
                            } else {
                                format!("The agent's browser is not available: {error}")
                            };
                            view! { <p class="muted">{message}</p> }.into_any()
                        }
                    }
                }}
            </div>
            <footer class="live-browser-foot">
                {move || match snapshot.get() {
                    Some(Ok(value)) if value["open"] == true && value["awaiting_user"] == true => {
                        view! {
                            <div class="browser-handover-bar">
                                <span>"You have control. Finish the human step, then return control."</span>
                            </div>
                        }.into_any()
                    }
                    _ => view! { <span></span> }.into_any(),
                }}
                <div class="browser-controls">
                    <input
                        type="text"
                        placeholder="Type into the page…"
                        aria-label="Type into the page"
                        prop:value=move || input.get()
                        on:input=move |event| input.set(event_target_value(&event))
                        on:keydown=submit_enter
                    />
                    <button type="button" class="primary-button" on:click=submit_button>"Type"</button>
                    {keys}
                    <button type="button" class="ghost-button browser-key" on:click=scroll_up>"Scroll ↑"</button>
                    <button type="button" class="ghost-button browser-key" on:click=scroll_down>"Scroll ↓"</button>
                </div>
            </footer>
        </div>
    }
    .into_any()
}
