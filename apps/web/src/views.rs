//! Working module views for Agent OS. Every view reads and writes the live
//! API; there are no mock rows.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};

use crate::api;
use crate::pwa;
use crate::robot;

pub fn text(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn reloader(path: &'static str) -> (RwSignal<Option<Result<Value, String>>>, RwSignal<u32>) {
    let data = RwSignal::new(None);
    let tick = RwSignal::new(0);
    Effect::new(move |_| {
        let _ = tick.get();
        spawn_local(async move {
            let result = api::get(path).await;
            data.set(Some(result));
        });
    });
    (data, tick)
}

fn input_field(
    label: &str,
    value: RwSignal<String>,
    kind: &'static str,
    placeholder: &'static str,
) -> AnyView {
    view! {
        <label class="field">
            <span>{label}</span>
            <input
                type=kind
                placeholder=placeholder
                prop:value=move || value.get()
                on:input=move |ev| value.set(event_target_value(&ev))
            />
        </label>
    }
    .into_any()
}

fn text_area(
    label: &str,
    value: RwSignal<String>,
    rows: u32,
    placeholder: &'static str,
) -> AnyView {
    view! {
        <label class="field">
            <span>{label}</span>
            <textarea
                rows=rows
                placeholder=placeholder
                prop:value=move || value.get()
                on:input=move |ev| value.set(event_target_value(&ev))
            ></textarea>
        </label>
    }
    .into_any()
}

fn select_field(label: &str, value: RwSignal<String>, options: &'static [&'static str]) -> AnyView {
    view! {
        <label class="field">
            <span>{label}</span>
            <select
                prop:value=move || value.get()
                on:change=move |ev| value.set(event_target_value(&ev))
            >
                {options.iter().map(|option| view! { <option value=*option>{*option}</option> }).collect_view()}
            </select>
        </label>
    }
    .into_any()
}

fn loading(data: &Option<Result<Value, String>>) -> AnyView {
    match data {
        None => view! { <p class="muted">"Loading…"</p> }.into_any(),
        Some(Err(message)) => {
            view! { <p class="form-error" role="alert">{message.clone()}</p> }.into_any()
        }
        Some(Ok(_)) => view! { <span></span> }.into_any(),
    }
}

fn page_head(eyebrow: &'static str, title: &'static str, lede: &'static str) -> AnyView {
    view! {
        <header class="page-head">
            <p class="eyebrow">{eyebrow}</p>
            <h1 class="page-title">{title}</h1>
            <p class="lede">{lede}</p>
        </header>
    }
    .into_any()
}

fn raw_details(value: &Value) -> AnyView {
    view! {
        <details class="raw-details">
            <summary>"Details"</summary>
            <pre class="json-block">{pretty(value)}</pre>
        </details>
    }
    .into_any()
}

fn notice(msg: RwSignal<String>) -> AnyView {
    view! {
        {move || (!msg.get().is_empty()).then(|| view! {
            <p class="form-notice" role="status">{move || msg.get()}</p>
        })}
    }
    .into_any()
}

fn tone_for(status: &str) -> &'static str {
    match status {
        "completed" | "active" | "ready" | "verified" | "validated" | "accepted" | "ok"
        | "enabled" => "ok",
        "running" | "queued" | "delegated" => "info",
        "waiting_approval" | "waiting_children" | "waiting_user" | "pending" | "paused"
        | "quarantine" | "open" | "scheduled" => "warn",
        "failed" | "cancelled" | "revoked" | "denied" | "error" | "blocked" => "bad",
        _ => "muted",
    }
}

fn status_badge(status: &str) -> AnyView {
    let tone = tone_for(status);
    let label = status.replace('_', " ");
    view! { <span class=format!("badge is-{tone}")>{label}</span> }.into_any()
}

fn empty_state(title: &'static str, detail: &'static str) -> AnyView {
    view! {
        <div class="chat-empty">
            <p class="chat-empty-title">{title}</p>
            <p class="muted">{detail}</p>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Overview
// ---------------------------------------------------------------------------

pub fn overview() -> AnyView {
    let (data, tick) = reloader("/api/v1/dashboard");
    view! {
        <div class="page">
            {page_head("Mission control", "Your agent workforce", "Live counts, recent tasks, upcoming jobs, and the latest activity from this server.")}
            <div class="form-actions">
                <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh dashboard"</button>
            </div>
            {move || match data.get() {
                None => loading(&None),
                Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                Some(Ok(d)) => {
                    let stats = [
                        ("Tasks completed", text(&d["tasks"], "completed")),
                        ("Tasks active", text(&d["tasks"], "active")),
                        ("Pending approvals", text(&d, "pending_approvals")),
                        ("Unread notifications", text(&d, "unread_notifications")),
                        ("Active agents", format!("{} / {}", text(&d["agents"], "active"), text(&d["agents"], "total"))),
                        ("Jobs enabled", format!("{} / {}", text(&d["jobs"], "enabled"), text(&d["jobs"], "total"))),
                        ("Memories", text(&d, "memories")),
                        ("Artifacts", text(&d, "artifacts")),
                        ("Projects", text(&d, "projects")),
                        ("Local runners online", text(&d, "runners_online")),
                        ("Providers ready", text(&d, "providers_ready")),
                        ("Audit chain", if d["audit"]["chain_ok"] == true { "Verified".to_owned() } else { "Check failed".to_owned() }),
                    ];
                    let recent_tasks = d["recent_tasks"].as_array().cloned().unwrap_or_default();
                    let upcoming = d["upcoming_jobs"].as_array().cloned().unwrap_or_default();
                    let activity = d["recent_activity"].as_array().cloned().unwrap_or_default();
                    view! {
                        <section class="status-grid" aria-label="Live counts">
                            {stats.into_iter().map(|(label, value)| view! {
                                <article class="status-card">
                                    <span class="card-label">{label}</span>
                                    <p class="card-value">{value}</p>
                                </article>
                            }).collect_view()}
                        </section>
                        <div class="two-col">
                            <section class="panel">
                                <div class="panel-head"><h2 class="panel-title">"Recent tasks"</h2></div>
                                {(recent_tasks.is_empty()).then(|| empty_state("No tasks yet", "Start a task from Tasks or chat with an agent on Home."))}
                                <div class="list">
                                    {recent_tasks.into_iter().map(|task| {
                                        let title = text(&task, "title");
                                        let status = text(&task, "status");
                                        let agent = text(&task, "agent_name");
                                        let when = text(&task, "updated_at");
                                        view! {
                                            <div class="list-row">
                                                <strong>{title}</strong>
                                                <span class="form-actions">{status_badge(&status)}<span class="muted">{agent}" · "{when}</span></span>
                                            </div>
                                        }
                                    }).collect_view()}
                                </div>
                            </section>
                            <section class="panel">
                                <div class="panel-head"><h2 class="panel-title">"Upcoming jobs"</h2></div>
                                {(upcoming.is_empty()).then(|| empty_state("No scheduled jobs", "Create a job on the Jobs screen to run work on a schedule or trigger."))}
                                <div class="list">
                                    {upcoming.into_iter().map(|job| {
                                        let name = text(&job, "name");
                                        let trigger = text(&job, "trigger_type");
                                        let next = text(&job, "next_run_at");
                                        view! {
                                            <div class="list-row">
                                                <strong>{name}</strong>
                                                <span class="muted">{trigger}" · next: "{if next.is_empty() { "not scheduled".to_owned() } else { next }}</span>
                                            </div>
                                        }
                                    }).collect_view()}
                                </div>
                            </section>
                        </div>
                        <section class="panel">
                            <div class="panel-head"><h2 class="panel-title">"Recent activity"</h2></div>
                            {(activity.is_empty()).then(|| empty_state("No activity yet", "Actions agents take will appear here."))}
                            <div class="list">
                                {activity.into_iter().map(|event| {
                                    let summary = text(&event, "summary");
                                    let actor = text(&event, "actor_name");
                                    let when = text(&event, "created_at");
                                    view! {
                                        <div class="list-row">
                                            <span>{summary}</span>
                                            <span class="muted">{actor}" · "{when}</span>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        </section>
                    }.into_any()
                }
            }}
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Agent network
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct NetNode {
    id: String,
    name: String,
    icon: Value,
    is_main: bool,
}

#[derive(Clone, PartialEq)]
struct NetEdge {
    source: String,
    target: String,
    count: i64,
    last_at: String,
}

#[derive(Clone)]
enum NetDrag {
    Pan {
        last_x: f64,
        last_y: f64,
    },
    Node {
        root: String,
        ids: Vec<String>,
        last_x: f64,
        last_y: f64,
    },
}

fn canvas_size() -> (f64, f64) {
    web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("network-canvas"))
        .map(|element| {
            let rect = element.get_bounding_client_rect();
            (rect.width().max(1.0), rect.height().max(1.0))
        })
        .unwrap_or((900.0, 600.0))
}

fn collision_radius(canvas_width: f64) -> f64 {
    (42.0 / canvas_width.max(1.0) * 900.0).clamp(24.0, 120.0)
}

fn settle_positions(map: &mut HashMap<String, (f64, f64)>, pinned: &HashSet<String>, radius: f64) {
    let mut ids: Vec<String> = map.keys().cloned().collect();
    ids.sort();
    let min_distance = radius * 2.0;
    for _ in 0..48 {
        let mut moved = false;
        for id in &ids {
            if let Some(position) = map.get_mut(id) {
                let nx = position.0.clamp(radius, 900.0 - radius);
                let ny = position.1.clamp(radius, 600.0 - radius);
                if (nx - position.0).abs() > 0.01 || (ny - position.1).abs() > 0.01 {
                    position.0 = nx;
                    position.1 = ny;
                    moved = true;
                }
            }
        }
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                let Some(a) = map.get(&ids[i]).copied() else {
                    continue;
                };
                let Some(b) = map.get(&ids[j]).copied() else {
                    continue;
                };
                let dx = b.0 - a.0;
                let dy = b.1 - a.1;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist >= min_distance {
                    continue;
                }
                let (ux, uy) = if dist < 0.001 {
                    let angle = ((i * 31 + j * 17) % 360) as f64 * std::f64::consts::PI / 180.0;
                    (angle.cos(), angle.sin())
                } else {
                    (dx / dist, dy / dist)
                };
                let overlap = min_distance - dist;
                let pin_i = pinned.contains(&ids[i]);
                let pin_j = pinned.contains(&ids[j]);
                let (weight_i, weight_j) = match (pin_i, pin_j) {
                    (true, false) => (0.0, 1.0),
                    (false, true) => (1.0, 0.0),
                    _ => (0.5, 0.5),
                };
                if let Some(a) = map.get_mut(&ids[i]) {
                    a.0 -= ux * overlap * weight_i;
                    a.1 -= uy * overlap * weight_i;
                }
                if let Some(b) = map.get_mut(&ids[j]) {
                    b.0 += ux * overlap * weight_j;
                    b.1 += uy * overlap * weight_j;
                }
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
}

fn apply_bounce(
    map: &mut HashMap<String, (f64, f64)>,
    vel: &mut HashMap<String, (f64, f64)>,
    pinned: &HashSet<String>,
    edges: &[NetEdge],
    radius: f64,
    bounce: f64,
    rope: f64,
) -> bool {
    let stiffness = (0.010 + 0.040 * bounce) * (0.2 + 0.8 * rope);
    let damping = 0.985 - 0.075 * bounce;
    let restitution = 0.25 + 0.55 * bounce;
    let rest = 185.0_f64;
    let mut ids: Vec<String> = map.keys().cloned().collect();
    ids.sort();
    vel.retain(|id, _| map.contains_key(id));
    for id in &ids {
        vel.entry(id.clone()).or_insert((0.0, 0.0));
    }
    for edge in edges {
        let (Some(&a), Some(&b)) = (map.get(&edge.source), map.get(&edge.target)) else {
            continue;
        };
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let dist = (dx * dx + dy * dy).sqrt().max(0.01);
        let force = (dist - rest) * stiffness;
        let fx = dx / dist * force;
        let fy = dy / dist * force;
        if !pinned.contains(&edge.source)
            && let Some(v) = vel.get_mut(&edge.source)
        {
            v.0 += fx;
            v.1 += fy;
        }
        if !pinned.contains(&edge.target)
            && let Some(v) = vel.get_mut(&edge.target)
        {
            v.0 -= fx;
            v.1 -= fy;
        }
    }
    let min_distance = radius * 2.0;
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            let (Some(&a), Some(&b)) = (map.get(&ids[i]), map.get(&ids[j])) else {
                continue;
            };
            let dx = b.0 - a.0;
            let dy = b.1 - a.1;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist >= min_distance {
                continue;
            }
            let (ux, uy) = if dist < 0.001 {
                let angle = ((i * 31 + j * 17) % 360) as f64 * std::f64::consts::PI / 180.0;
                (angle.cos(), angle.sin())
            } else {
                (dx / dist, dy / dist)
            };
            let overlap = min_distance - dist;
            let push = overlap * (0.06 + 0.10 * bounce);
            let pin_i = pinned.contains(&ids[i]);
            let pin_j = pinned.contains(&ids[j]);
            if !pin_j && let Some(v) = vel.get_mut(&ids[j]) {
                v.0 += ux * push;
                v.1 += uy * push;
            }
            if !pin_i && let Some(v) = vel.get_mut(&ids[i]) {
                v.0 -= ux * push;
                v.1 -= uy * push;
            }
            let sep = overlap * 0.5;
            if !pin_i && let Some(p) = map.get_mut(&ids[i]) {
                p.0 -= ux * sep;
                p.1 -= uy * sep;
            }
            if !pin_j && let Some(p) = map.get_mut(&ids[j]) {
                p.0 += ux * sep;
                p.1 += uy * sep;
            }
        }
    }
    let max_speed = 42.0;
    let mut active = false;
    for id in &ids {
        let Some(p) = map.get_mut(id) else {
            continue;
        };
        let Some(v) = vel.get_mut(id) else {
            continue;
        };
        if pinned.contains(id) {
            v.0 *= 0.86;
            v.1 *= 0.86;
            p.0 = p.0.clamp(radius, 900.0 - radius);
            p.1 = p.1.clamp(radius, 600.0 - radius);
            active = true;
            continue;
        }
        v.0 = (v.0 * damping).clamp(-max_speed, max_speed);
        v.1 = (v.1 * damping).clamp(-max_speed, max_speed);
        if v.0.abs() < 0.02 {
            v.0 = 0.0;
        }
        if v.1.abs() < 0.02 {
            v.1 = 0.0;
        }
        if v.0 == 0.0 && v.1 == 0.0 {
            continue;
        }
        active = true;
        p.0 += v.0;
        p.1 += v.1;
        if p.0 < radius {
            p.0 = radius;
            v.0 = -v.0 * restitution;
        }
        if p.0 > 900.0 - radius {
            p.0 = 900.0 - radius;
            v.0 = -v.0 * restitution;
        }
        if p.1 < radius {
            p.1 = radius;
            v.1 = -v.1 * restitution;
        }
        if p.1 > 600.0 - radius {
            p.1 = 600.0 - radius;
            v.1 = -v.1 * restitution;
        }
    }
    active
}

fn default_layout(nodes: &[NetNode]) -> HashMap<String, (f64, f64)> {
    let mut map = HashMap::new();
    let mut center_taken = false;
    let mut ring: Vec<&NetNode> = Vec::new();
    for node in nodes {
        if node.is_main && !center_taken {
            center_taken = true;
            map.insert(node.id.clone(), (450.0, 300.0));
        } else {
            ring.push(node);
        }
    }
    let count = ring.len() as f64;
    for (index, node) in ring.iter().enumerate() {
        let angle = if count <= 1.0 {
            -std::f64::consts::FRAC_PI_2
        } else {
            -std::f64::consts::FRAC_PI_2 + (index as f64) * std::f64::consts::TAU / count
        };
        let x = 450.0 + angle.cos() * 320.0;
        let y = 300.0 + angle.sin() * 205.0;
        map.insert(node.id.clone(), (x, y));
    }
    map
}

fn capture_pointer(ev: &web_sys::PointerEvent) {
    if let Some(canvas) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("network-canvas"))
    {
        let _ = canvas.set_pointer_capture(ev.pointer_id());
    }
}

fn network_pointer_move(
    ev: &web_sys::PointerEvent,
    drag: RwSignal<Option<NetDrag>>,
    cam: RwSignal<(f64, f64)>,
    positions: RwSignal<HashMap<String, (f64, f64)>>,
    vel: Rc<RefCell<HashMap<String, (f64, f64)>>>,
    tie: RwSignal<f64>,
) {
    let Some(state) = drag.get_untracked() else {
        return;
    };
    let (cx, cy) = (ev.client_x() as f64, ev.client_y() as f64);
    let (width, height) = canvas_size();
    match state {
        NetDrag::Pan { last_x, last_y } => {
            cam.update(|c| {
                c.0 += (cx - last_x) / width;
                c.1 += (cy - last_y) / height;
            });
        }
        NetDrag::Node {
            root,
            ids,
            last_x,
            last_y,
        } => {
            let wx = (cx - last_x) / width * 900.0;
            let wy = (cy - last_y) / height * 600.0;
            let pull = tie.get_untracked();
            let radius = collision_radius(canvas_size().0);
            positions.update(|map| {
                for id in &ids {
                    let factor = if *id == root { 1.0 } else { pull };
                    if let Some(position) = map.get_mut(id) {
                        position.0 += wx * factor;
                        position.1 += wy * factor;
                        position.0 = position.0.clamp(radius, 900.0 - radius);
                        position.1 = position.1.clamp(radius, 600.0 - radius);
                    }
                }
            });
            let mut velocities = vel.borrow_mut();
            for id in &ids {
                let factor = if *id == root { 1.0 } else { pull };
                velocities.insert(
                    id.clone(),
                    (
                        (wx * factor * 0.55).clamp(-28.0, 28.0),
                        (wy * factor * 0.55).clamp(-28.0, 28.0),
                    ),
                );
            }
        }
    }
    drag.update(|current| {
        if let Some(state) = current {
            match state {
                NetDrag::Pan { last_x, last_y } | NetDrag::Node { last_x, last_y, .. } => {
                    *last_x = cx;
                    *last_y = cy;
                }
            }
        }
    });
}

pub fn network() -> AnyView {
    let (data, tick) = reloader("/api/v1/agents/network");
    let positions = RwSignal::new(HashMap::<String, (f64, f64)>::new());
    let cam = RwSignal::new((0.0_f64, 0.0_f64));
    let drag = RwSignal::new(None::<NetDrag>);
    let strength = RwSignal::new(2.2_f64);
    let stretch = RwSignal::new(26.0_f64);
    let speed = RwSignal::new(1.5_f64);
    let tie = RwSignal::new(1.0_f64);
    let bounce = RwSignal::new(0.55_f64);
    let canvas_w = RwSignal::new(900.0_f64);
    let vel = Rc::new(RefCell::new(HashMap::<String, (f64, f64)>::new()));

    let graph = Memo::new(move |_| -> Option<(Vec<NetNode>, Vec<NetEdge>)> {
        let current = data.get()?;
        let value = current.ok()?;
        let nodes = value["nodes"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|node| NetNode {
                        id: text(node, "id"),
                        name: text(node, "name"),
                        icon: node.get("icon").cloned().unwrap_or(Value::Null),
                        is_main: node["is_main"] == true,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let edges = value["edges"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|edge| NetEdge {
                        source: text(edge, "source"),
                        target: text(edge, "target"),
                        count: edge["count"].as_i64().unwrap_or(1),
                        last_at: text(edge, "last_at"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some((nodes, edges))
    });

    if let Some(window) = web_sys::window() {
        let callback = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            tick.update(|n| *n = n.wrapping_add(1));
            let width = canvas_size().0;
            if (canvas_w.get_untracked() - width).abs() > 0.5 {
                canvas_w.set(width);
            }
        });
        if let Ok(handle) = window.set_interval_with_callback_and_timeout_and_arguments_0(
            wasm_bindgen::JsCast::unchecked_ref(callback.as_ref()),
            1500,
        ) {
            callback.forget();
            on_cleanup(move || {
                if let Some(window) = web_sys::window() {
                    window.clear_interval_with_handle(handle);
                }
            });
        }

        let vel_loop = vel.clone();
        let physics_callback = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            let Some((_, edges)) = graph.get_untracked() else {
                return;
            };
            let dragging = drag.get_untracked();
            let pinned: HashSet<String> = match &dragging {
                Some(NetDrag::Node { ids, .. }) => ids.iter().cloned().collect(),
                _ => HashSet::new(),
            };
            let idle = vel_loop
                .borrow()
                .values()
                .all(|(x, y)| x.abs() < 0.03 && y.abs() < 0.03);
            if pinned.is_empty() && idle {
                return;
            }
            let radius = collision_radius(canvas_size().0);
            let bounce_value = bounce.get_untracked();
            let mut map = positions.get_untracked();
            let changed = {
                let mut velocities = vel_loop.borrow_mut();
                apply_bounce(
                    &mut map,
                    &mut velocities,
                    &pinned,
                    &edges,
                    radius,
                    bounce_value,
                    tie.get_untracked(),
                )
            };
            if changed {
                positions.set(map);
            }
        });
        if let Ok(handle) = window.set_interval_with_callback_and_timeout_and_arguments_0(
            wasm_bindgen::JsCast::unchecked_ref(physics_callback.as_ref()),
            16,
        ) {
            physics_callback.forget();
            on_cleanup(move || {
                if let Some(window) = web_sys::window() {
                    window.clear_interval_with_handle(handle);
                }
            });
        }
    }

    Effect::new(move |_| {
        let Some((nodes, _)) = graph.get() else {
            return;
        };
        let radius = collision_radius(canvas_w.get());
        positions.update(|map| {
            let ids: HashSet<String> = nodes.iter().map(|node| node.id.clone()).collect();
            map.retain(|id, _| ids.contains(id));
            let layout = default_layout(&nodes);
            for node in &nodes {
                if !map.contains_key(&node.id)
                    && let Some(position) = layout.get(&node.id)
                {
                    map.insert(node.id.clone(), *position);
                }
            }
            settle_positions(map, &HashSet::new(), radius);
        });
    });

    let vel_drag = vel.clone();
    let vel_reset = vel.clone();
    view! {
        <div class="page network-page">
            {page_head("Constellation", "Agent network", "Every line is a delegation. Drag an agent and linked agents follow on their lines. Drag empty space to move the camera.")}
            <div class="form-actions">
                <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh map"</button>
            </div>
            <section class="panel network-panel">
                <div class="panel-head">
                    <h2 class="panel-title">"Delegation map"</h2>
                    <div class="network-legend" aria-label="Map legend">
                        <span class="network-legend-item"><span class="legend-node is-main"></span>"Main agent"</span>
                        <span class="network-legend-item"><span class="legend-node"></span>"Specialist"</span>
                        <span class="network-legend-item"><span class="legend-line"></span>"Active delegation"</span>
                    </div>
                </div>
                <div class="network-layout">
                    <div
                        id="network-canvas"
                        class=move || if matches!(drag.get(), Some(NetDrag::Pan { .. })) { "network-canvas is-panning" } else { "network-canvas" }
                        on:pointerdown=move |ev: web_sys::PointerEvent| {
                            if ev.button() != 0 {
                                return;
                            }
                            capture_pointer(&ev);
                            drag.set(Some(NetDrag::Pan {
                                last_x: ev.client_x() as f64,
                                last_y: ev.client_y() as f64,
                            }));
                        }
                        on:pointermove=move |ev: web_sys::PointerEvent| {
                            network_pointer_move(&ev, drag, cam, positions, vel_drag.clone(), tie);
                        }
                        on:pointerup=move |_: web_sys::PointerEvent| {
                            drag.set(None);
                        }
                        on:pointercancel=move |_: web_sys::PointerEvent| {
                            drag.set(None);
                        }
                    >
                        <div
                            class="network-world"
                            style=("transform", move || {
                                let (x, y) = cam.get();
                                format!("translate({:.3}%,{:.3}%)", x * 100.0, y * 100.0)
                            })
                        >
                            <svg class="network-links" viewBox="0 0 900 600" preserveAspectRatio="none" aria-hidden="true">
                                <defs>
                                    <marker id="network-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                                        <path d="M 0 0 L 10 5 L 0 10 z" class="network-arrow" />
                                    </marker>
                                </defs>
                                {move || {
                                    let _ = tick.get();
                                    let Some((_, edges)) = graph.get() else {
                                        return Vec::new();
                                    };
                                    let current = positions.get();
                                    let stroke = strength.get();
                                    let bend = stretch.get();
                                    let flow = speed.get();
                                    edges
                                        .iter()
                                        .filter_map(|edge| {
                                            let (x1, y1) = current.get(&edge.source).copied()?;
                                            let (x2, y2) = current.get(&edge.target).copied()?;
                                            let dx = x2 - x1;
                                            let dy = y2 - y1;
                                            let len = (dx * dx + dy * dy).sqrt().max(1.0);
                                            let flip = if edge.source < edge.target { 1.0 } else { -1.0 };
                                            let cx = (x1 + x2) / 2.0 - dy / len * bend * flip;
                                            let cy = (y1 + y2) / 2.0 + dx / len * bend * flip;
                                            let parsed = js_sys::Date::parse(&edge.last_at);
                                            let fresh = !edge.last_at.is_empty()
                                                && parsed.is_finite()
                                                && js_sys::Date::now() - parsed < 6000.0;
                                            let label_x = 0.25 * x1 + 0.5 * cx + 0.25 * x2;
                                            let label_y = 0.25 * y1 + 0.5 * cy + 0.25 * y2;
                                            let class = if fresh {
                                                "network-edge is-fresh"
                                            } else {
                                                "network-edge"
                                            };
                                            let width = if fresh { stroke * 1.6 } else { stroke };
                                            Some(view! {
                                                <g class=class>
                                                    <path
                                                        class="network-edge-line"
                                                        d=format!("M {x1:.1} {y1:.1} Q {cx:.1} {cy:.1} {x2:.1} {y2:.1}")
                                                        fill="none"
                                                        style=("stroke-width", format!("{width:.2}px"))
                                                        style=("animation-duration", format!("{flow:.2}s"))
                                                        marker-end="url(#network-arrow)"
                                                    />
                                                    {(edge.count > 1).then(|| view! {
                                                        <text class="network-edge-label" x=format!("{label_x:.1}") y=format!("{label_y:.1}")>{format!("×{}", edge.count)}</text>
                                                    })}
                                                </g>
                                            }.into_any())
                                        })
                                        .collect_view()
                                }}
                            </svg>
                            {move || {
                                let Some((nodes, _)) = graph.get() else {
                                    return Vec::new();
                                };
                                let current = positions.get();
                                let active = drag.get();
                                nodes
                                    .iter()
                                    .filter_map(|node| {
                                        let &(x, y) = current.get(&node.id)?;
                                        let left = x / 900.0 * 100.0;
                                        let top = y / 600.0 * 100.0;
                                        let mut class = String::from("network-node");
                                        if node.is_main {
                                            class.push_str(" is-main");
                                        }
                                        if matches!(&active, Some(NetDrag::Node { ids, .. }) if ids.contains(&node.id)) {
                                            class.push_str(" is-dragging");
                                        }
                                        let root = node.id.clone();
                                        let start_drag = move |ev: web_sys::PointerEvent| {
                                            ev.stop_propagation();
                                            ev.prevent_default();
                                            capture_pointer(&ev);
                                            drag.set(Some(NetDrag::Node {
                                                root: root.clone(),
                                                ids: vec![root.clone()],
                                                last_x: ev.client_x() as f64,
                                                last_y: ev.client_y() as f64,
                                            }));
                                        };
                                        Some(view! {
                                            <div
                                                class=class
                                                style:left=format!("{left:.2}%")
                                                style:top=format!("{top:.2}%")
                                                title=node.name.clone()
                                                on:pointerdown=start_drag
                                            >
                                                <span class="network-avatar" aria-hidden="true">
                                                    {robot::robot_svg(&node.icon, "network-avatar-svg")}
                                                </span>
                                                <span class="network-node-name">{node.name.clone()}</span>
                                            </div>
                                        }.into_any())
                                    })
                                    .collect_view()
                            }}
                        </div>
                    </div>
                    <aside class="network-settings">
                        <h2 class="panel-title">"Line settings"</h2>
                        <label class="network-setting">
                            <span>"Strength"</span>
                            <input
                                type="range"
                                min="0.5"
                                max="6"
                                step="0.1"
                                prop:value=move || format!("{:.1}", strength.get())
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse::<f64>() {
                                        strength.set(value);
                                    }
                                }
                            />
                            <em>{move || format!("{:.1}", strength.get())}</em>
                        </label>
                        <label class="network-setting">
                            <span>"Stretchiness"</span>
                            <input
                                type="range"
                                min="0"
                                max="120"
                                step="2"
                                prop:value=move || format!("{:.0}", stretch.get())
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse::<f64>() {
                                        stretch.set(value);
                                    }
                                }
                            />
                            <em>{move || format!("{:.0}", stretch.get())}</em>
                        </label>
                        <label class="network-setting">
                            <span>"Flow speed"</span>
                            <input
                                type="range"
                                min="0.3"
                                max="4"
                                step="0.1"
                                prop:value=move || format!("{:.1}", speed.get())
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse::<f64>() {
                                        speed.set(value);
                                    }
                                }
                            />
                            <em>{move || format!("{:.1}s", speed.get())}</em>
                        </label>
                        <label class="network-setting">
                            <span>"Rope pull"</span>
                            <input
                                type="range"
                                min="0"
                                max="100"
                                step="5"
                                prop:value=move || format!("{:.0}", tie.get() * 100.0)
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse::<f64>() {
                                        tie.set((value / 100.0).clamp(0.0, 1.0));
                                    }
                                }
                            />
                            <em>{move || format!("{:.0}%", tie.get() * 100.0)}</em>
                        </label>
                        <label class="network-setting">
                            <span>"Bounce"</span>
                            <input
                                type="range"
                                min="0"
                                max="100"
                                step="5"
                                prop:value=move || format!("{:.0}", bounce.get() * 100.0)
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse::<f64>() {
                                        bounce.set((value / 100.0).clamp(0.0, 1.0));
                                    }
                                }
                            />
                            <em>{move || format!("{:.0}%", bounce.get() * 100.0)}</em>
                        </label>
                        <p class="muted network-setting-hint">"Rope pull is how hard a link pulls a linked agent when you drag one of them. Bounce sets how springy the links and icons feel."</p>
                        <button
                            type="button"
                            class="ghost-button"
                            on:click=move |_| {
                                cam.set((0.0, 0.0));
                                vel_reset.borrow_mut().clear();
                                if let Some((nodes, _)) = graph.get_untracked() {
                                    let mut fresh = default_layout(&nodes);
                                    let radius = collision_radius(canvas_size().0);
                                    settle_positions(&mut fresh, &HashSet::new(), radius);
                                    positions.set(fresh);
                                }
                            }
                        >"Reset layout"</button>
                    </aside>
                </div>
                <p class="muted network-hint">
                    {move || match data.get() {
                        None => "Loading…".to_owned(),
                        Some(Err(message)) => message,
                        Some(Ok(_)) => match graph.get() {
                            Some((nodes, _)) if nodes.is_empty() => "No agents yet.".to_owned(),
                            Some((nodes, edges)) => format!("{} agents · {} links · drag an agent and linked agents follow on their lines, drag empty space to move the camera", nodes.len(), edges.len()),
                            None => String::new(),
                        },
                    }}
                </p>
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

pub fn tasks() -> AnyView {
    let (data, tick) = reloader("/api/v1/tasks?limit=60");
    let title = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());
    let selected = RwSignal::new(None::<String>);
    let detail = RwSignal::new(None::<Result<Value, String>>);
    let room = RwSignal::new(None::<Result<Value, String>>);
    let inspector = RwSignal::new(None::<Result<Value, String>>);
    let room_text = RwSignal::new(String::new());
    let filter = RwSignal::new(String::new());
    let status_filter = RwSignal::new("all".to_owned());

    let load_detail = move |id: String| {
        selected.set(Some(id.clone()));
        detail.set(None);
        room.set(None);
        inspector.set(None);
        let first = id.clone();
        spawn_local(async move {
            detail.set(Some(api::get(&format!("/api/v1/tasks/{first}")).await));
        });
        let second = id.clone();
        spawn_local(async move {
            room.set(Some(
                api::get(&format!("/api/v1/tasks/{second}/room")).await,
            ));
        });
    };

    let create = move |_| {
        if title.get_untracked().trim().is_empty() || description.get_untracked().trim().is_empty()
        {
            msg.set("A title and description are required.".to_owned());
            return;
        }
        let body =
            json!({"title": title.get_untracked(), "description": description.get_untracked()});
        spawn_local(async move {
            match api::post("/api/v1/tasks", body).await {
                Ok(value) => {
                    title.set(String::new());
                    description.set(String::new());
                    msg.set(format!("Created task {}.", text(&value, "task_id")));
                    tick.update(|n| *n += 1);
                    let id = value["task_id"].as_str().unwrap_or_default().to_owned();
                    load_detail(id);
                }
                Err(message) => msg.set(message),
            }
        });
    };

    view! {
        <div class="page">
            {page_head("Work", "Tasks", "Ask the main orchestrator to do something. Every task is durable and has its own run history and room.")}
            <section class="panel">
                <h2 class="panel-title">"New task"</h2>
                {input_field("Title", title, "text", "Short task title")}
                {text_area("What should the agent do?", description, 4, "Describe the outcome, constraints, and what good looks like.")}
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Start task"</button>
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh list"</button>
                </div>
                {notice(msg)}
            </section>
            <div class="two-col two-col-wide">
                <section class="panel">
                    <div class="panel-head">
                        <h2 class="panel-title">"All tasks"</h2>
                        <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                    </div>
                    <div class="form-grid">
                        <label class="field">
                            <span>"Filter tasks"</span>
                            <input
                                type="search"
                                placeholder="Search by title or agent"
                                prop:value=move || filter.get()
                                on:input=move |ev| filter.set(event_target_value(&ev))
                            />
                        </label>
                        <label class="field">
                            <span>"Status"</span>
                            <select
                                prop:value=move || status_filter.get()
                                on:change=move |ev| status_filter.set(event_target_value(&ev))
                            >
                                <option value="all">"All statuses"</option>
                                <option value="queued">"Queued"</option>
                                <option value="running">"Running"</option>
                                <option value="waiting_approval">"Waiting for approval"</option>
                                <option value="waiting_user">"Waiting for you"</option>
                                <option value="waiting_children">"Waiting for children"</option>
                                <option value="completed">"Completed"</option>
                                <option value="failed">"Failed"</option>
                                <option value="cancelled">"Cancelled"</option>
                            </select>
                        </label>
                    </div>
                    {move || match data.get() {
                        None => loading(&None),
                        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                        Some(Ok(value)) => {
                            let all_items = value["items"].as_array().cloned().unwrap_or_default();
                            if all_items.is_empty() { return empty_state("No tasks yet", "Create a task above to get started."); }
                            let query = filter.get().trim().to_lowercase();
                            let wanted = status_filter.get();
                            let items: Vec<Value> = all_items.into_iter().filter(|task| {
                                let status = text(task, "status");
                                let haystack = format!("{} {} {}", text(task, "title"), text(task, "agent_name"), status).to_lowercase();
                                (wanted == "all" || status == wanted) && (query.is_empty() || haystack.contains(&query))
                            }).collect();
                            if items.is_empty() { return view! { <p class="muted">"No tasks match this filter."</p> }.into_any(); }
                            view! {
                                <div class="list">
                                    {items.into_iter().map(|task| {
                                        let id = text(&task, "id");
                                        let title = text(&task, "title");
                                        let status = text(&task, "status");
                                        let agent = text(&task, "agent_name");
                                        let click_id = id.clone();
                                        view! {
                                            <button type="button" class="list-row list-button" on:click=move |_| load_detail(click_id.clone())>
                                                <strong>{title}</strong>
                                                <span class="form-actions">{status_badge(&status)}<span class="muted">{agent}</span></span>
                                            </button>
                                        }
                                    }).collect_view()}
                                </div>
                            }.into_any()
                        }
                    }}
                </section>
                <section class="panel">
                    <div class="panel-head"><h2 class="panel-title">"Task inspector"</h2></div>
                    {move || match detail.get() {
                        None => view! { <p class="muted">"Select a task to see its result, runs, and room."</p> }.into_any(),
                        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                        Some(Ok(task)) => {
                            let id = text(&task, "id");
                            let title = text(&task, "title");
                            let status = text(&task, "status");
                            let result = text(&task, "result");
                            let error = text(&task, "error");
                            let active_run = text(&task, "active_run_id");
                            let runs = task["runs"].as_array().cloned().unwrap_or_default();
                            let cancel_id = id.clone();
                            let retry_id = id.clone();
                            let refresh_id = id.clone();
                            let room_id = id.clone();
                            let inspect_id = runs.last().and_then(|run| run["id"].as_str()).map(str::to_owned).unwrap_or_default();
                            view! {
                                <h3>{title}</h3>
                                <div class="form-actions">{status_badge(&status)}{(!active_run.is_empty()).then(|| view! { <span class="muted">"Active run: "{active_run}</span> })}</div>
                                {(!error.is_empty()).then(|| view! { <p class="form-error">{error}</p> })}
                                {(!result.is_empty()).then(|| view! { <pre class="json-block">{result}</pre> })}
                                <div class="form-actions">
                                    <button type="button" class="ghost-button" on:click=move |_| {
                                        let target = cancel_id.clone();
                                        spawn_local(async move {
                                            match api::post(&format!("/api/v1/tasks/{target}/cancel"), json!({})).await {
                                                Ok(_) => { msg.set("Task cancel requested.".to_owned()); tick.update(|n| *n += 1); load_detail(target); }
                                                Err(error) => msg.set(error),
                                            }
                                        });
                                    }>"Cancel task"</button>
                                    <button type="button" class="ghost-button" on:click=move |_| {
                                        let target = retry_id.clone();
                                        spawn_local(async move {
                                            match api::post(&format!("/api/v1/tasks/{target}/retry"), json!({})).await {
                                                Ok(_) => { msg.set("Task queued again.".to_owned()); tick.update(|n| *n += 1); load_detail(target); }
                                                Err(error) => msg.set(error),
                                            }
                                        });
                                    }>"Retry task"</button>
                                    <button type="button" class="ghost-button" on:click=move |_| {
                                        let target = inspect_id.clone();
                                        if target.is_empty() { return; }
                                        spawn_local(async move {
                                            inspector.set(Some(api::get(&format!("/api/v1/runs/{target}")).await));
                                        });
                                    }>"Inspect latest run"</button>
                                    <button type="button" class="ghost-button" on:click=move |_| {
                                        let target = refresh_id.clone();
                                        spawn_local(async move {
                                            detail.set(Some(api::get(&format!("/api/v1/tasks/{target}")).await));
                                        });
                                    }>"Refresh task"</button>
                                </div>
                                <h3>"Runs"</h3>
                                <div class="list">
                                    {runs.into_iter().map(|run| {
                                        let run_status = text(&run, "status");
                                        let run_id = text(&run, "id");
                                        let agent = text(&run, "agent_name");
                                        view! { <div class="list-row"><span class="form-actions">{status_badge(&run_status)}<span class="muted">{agent}</span></span><span class="muted mono">{run_id}</span></div> }
                                    }).collect_view()}
                                </div>
                                {move || match inspector.get() {
                                    None => view! { <span></span> }.into_any(),
                                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                                    Some(Ok(value)) => view! {
                                        <h3>"Run transcript and tool calls"</h3>
                                        <pre class="json-block">{pretty(&value)}</pre>
                                    }.into_any(),
                                }}
                                <h3>"Task room"</h3>
                                {move || match room.get() {
                                    None => view! { <span class="muted">"Loading room…"</span> }.into_any(),
                                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                                    Some(Ok(value)) => {
                                        let messages = value["messages"].as_array().cloned().unwrap_or_default();
                                        view! {
                                            <div class="list">
                                                {messages.into_iter().map(|message| {
                                                    let sender = text(&message, "sender_name");
                                                    let content = text(&message, "content");
                                                    view! { <div class="list-row"><strong>{sender}</strong><p>{content}</p></div> }
                                                }).collect_view()}
                                            </div>
                                        }.into_any()
                                    }
                                }}
                                {text_area("Add an owner message", room_text, 2, "Visible in this task room.")}
                                <div class="form-actions">
                                    <button type="button" class="ghost-button" on:click=move |_| {
                                        let target = room_id.clone();
                                        let content = room_text.get_untracked();
                                        if content.trim().is_empty() { return; }
                                        spawn_local(async move {
                                            match api::post(&format!("/api/v1/tasks/{target}/room"), json!({"content": content})).await {
                                                Ok(_) => { room_text.set(String::new()); load_detail(target); }
                                                Err(error) => msg.set(error),
                                            }
                                        });
                                    }>"Post to room"</button>
                                </div>
                            }.into_any()
                        }
                    }}
                </section>
            </div>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Agents
// ---------------------------------------------------------------------------

pub fn agents() -> AnyView {
    let (data, tick) = reloader("/api/v1/agents");
    let (templates, _template_tick) = reloader("/api/v1/agents/templates");
    let template = RwSignal::new("research".to_owned());
    let name = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());
    let filter = RwSignal::new(String::new());

    let create = move |_| {
        let template_key = template.get_untracked();
        let name_value = name.get_untracked();
        let templates_value = templates.get_untracked();
        let template_input = templates_value
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(|value| value["items"].as_array())
            .and_then(|items| items.iter().find(|item| text(item, "key") == template_key))
            .and_then(|item| item.get("input").cloned());
        let Some(mut body) = template_input else {
            msg.set("Choose a template first.".to_owned());
            return;
        };
        if !name_value.trim().is_empty() {
            body["name"] = json!(name_value.trim());
        }
        body["status"] = json!("active");
        spawn_local(async move {
            match api::post("/api/v1/agents", body).await {
                Ok(value) => {
                    name.set(String::new());
                    msg.set(format!("Created agent {}.", text(&value["agent"], "name")));
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };

    view! {
        <div class="page">
            {page_head("Identity", "Agents", "The main orchestrator delegates to active specialists. Every edit creates a new immutable version.")}
            <section class="panel">
                <h2 class="panel-title">"Create a specialist from a template"</h2>
                <div class="form-grid">
                    {select_field("Template", template, &["research", "developer", "browser", "data", "assistant", "document", "monitor"])}
                    {input_field("Optional name override", name, "text", "Leave blank to use the template name")}
                </div>
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Create agent"</button>
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                </div>
                {notice(msg)}
            </section>
            <section class="panel">
                <div class="panel-head">
                    <h2 class="panel-title">"Agent registry"</h2>
                    <input
                        type="search"
                        class="search-input"
                        placeholder="Filter agents by name"
                        aria-label="Filter agents"
                        prop:value=move || filter.get()
                        on:input=move |ev| filter.set(event_target_value(&ev))
                    />
                </div>
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let all_items = value["items"].as_array().cloned().unwrap_or_default();
                        let query = filter.get().trim().to_lowercase();
                        let items: Vec<Value> = all_items.into_iter().filter(|agent| {
                            query.is_empty()
                                || format!("{} {} {}", text(agent, "name"), text(agent, "status"), text(agent, "description")).to_lowercase().contains(&query)
                        }).collect();
                        if items.is_empty() { return view! { <p class="muted">"No agents match this filter."</p> }.into_any(); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|agent| {
                                    let id = text(&agent, "id");
                                    let agent_name = text(&agent, "name");
                                    let status = text(&agent, "status");
                                    let version = text(&agent, "version");
                                    let is_main = agent["is_main"] == true;
                                    let pause_id = id.clone();
                                    let activate_id = id.clone();
                                    let delete_id = id.clone();
                                    let delete_name = agent_name.clone();
                                    let icon = agent.get("icon").cloned().unwrap_or(Value::Null);
                                    let pause_status = status.clone();
                                    let pause_label = if status == "active" { "Pause" } else { "Activate" };
                                    view! {
                                        <div class="list-row registry-row">
                                            <div class="registry-identity">
                                                <span class="registry-avatar" aria-hidden="true">{robot::robot_svg(&icon, "registry-avatar-svg")}</span>
                                                <div>
                                                    <strong>{agent_name}</strong>
                                                    <span class="form-actions">{status_badge(&status)}<span class="muted">{if is_main { "main orchestrator" } else { "specialist" }}" · v"{version}</span></span>
                                                </div>
                                            </div>
                                            <div class="form-actions">
                                                {(!is_main).then(|| view! {
                                                    <button type="button" class="ghost-button" on:click=move |_| {
                                                        let target = pause_id.clone();
                                                        let next = if pause_status == "active" { "paused" } else { "active" };
                                                        spawn_local(async move {
                                                            match api::post(&format!("/api/v1/agents/{target}/status"), json!({"status": next})).await {
                                                                Ok(_) => tick.update(|n| *n += 1),
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>{pause_label}</button>
                                                })}
                                                {(!is_main).then(|| view! {
                                                    <button type="button" class="ghost-button" on:click=move |_| {
                                                        let target = activate_id.clone();
                                                        spawn_local(async move {
                                                            match api::post(&format!("/api/v1/agents/{target}/clone"), json!({})).await {
                                                                Ok(_) => { msg.set("Agent cloned.".to_owned()); tick.update(|n| *n += 1); }
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Clone"</button>
                                                })}
                                                {(!is_main).then(|| view! {
                                                    <button type="button" class="ghost-button danger-button" on:click=move |_| {
                                                        let target = delete_id.clone();
                                                        let confirmed = web_sys::window()
                                                            .and_then(|window| window.confirm_with_message(&format!("Delete {delete_name}? Old tasks and chat history stay in Tasks.")).ok())
                                                            .unwrap_or(false);
                                                        if !confirmed { return; }
                                                        spawn_local(async move {
                                                            match api::del(&format!("/api/v1/agents/{target}")).await {
                                                                Ok(_) => { msg.set("Agent deleted.".to_owned()); tick.update(|n| *n += 1); }
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Delete"</button>
                                                })}
                                            </div>
                                            {raw_details(&agent)}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

pub fn jobs() -> AnyView {
    let (data, tick) = reloader("/api/v1/jobs");
    let (runs, runs_tick) = reloader("/api/v1/job-runs?limit=30");
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("agent".to_owned());
    let trigger_type = RwSignal::new("manual".to_owned());
    let prompt = RwSignal::new(String::new());
    let workflow = RwSignal::new(String::new());
    let schedule = RwSignal::new(String::new());
    let timezone = RwSignal::new("UTC".to_owned());
    let event_source = RwSignal::new("owner".to_owned());
    let event_type = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());
    let secret = RwSignal::new(String::new());

    let create = move |_| {
        let kind_value = kind.get_untracked();
        let definition = if kind_value == "workflow" {
            match serde_json::from_str::<Value>(&workflow.get_untracked()) {
                Ok(value) => value,
                Err(_) => {
                    msg.set(
                        "Workflow definition must be valid JSON with a steps array.".to_owned(),
                    );
                    return;
                }
            }
        } else {
            json!({"prompt": prompt.get_untracked()})
        };
        let trigger = trigger_type.get_untracked();
        let trigger_config = if trigger == "event" {
            json!({"source": event_source.get_untracked(), "event_type": event_type.get_untracked()})
        } else {
            json!({})
        };
        let mut body = json!({
            "name": name.get_untracked(),
            "kind": kind_value,
            "definition": definition,
            "trigger_type": trigger,
            "trigger_config": trigger_config,
            "enabled": true,
        });
        if trigger == "schedule" {
            body["schedule"] = json!(schedule.get_untracked());
            body["timezone"] = json!(timezone.get_untracked());
        }
        spawn_local(async move {
            match api::post("/api/v1/jobs", body).await {
                Ok(value) => {
                    name.set(String::new());
                    prompt.set(String::new());
                    workflow.set(String::new());
                    secret.set(text(&value, "webhook_secret"));
                    msg.set("Job created. Copy the webhook secret now if this is a webhook job; it is not shown again.".to_owned());
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };

    view! {
        <div class="page">
            {page_head("Automation", "Jobs", "Durable jobs run an agent prompt or a dependency-checked workflow from a manual trigger, cron schedule, signed webhook, or event match.")}
            <section class="panel">
                <h2 class="panel-title">"New job"</h2>
                <div class="form-grid">
                    {input_field("Name", name, "text", "Daily research brief")}
                    {select_field("Kind", kind, &["agent", "workflow"])}
                    {select_field("Trigger", trigger_type, &["manual", "schedule", "webhook", "event"])}
                </div>
                {move || (trigger_type.get() == "schedule").then(|| view! {
                    <div class="form-grid">
                        {input_field("Schedule (cron)", schedule, "text", "0 9 * * 1-5")}
                        {input_field("Timezone (IANA)", timezone, "text", "UTC")}
                    </div>
                })}
                {move || (trigger_type.get() == "event").then(|| view! {
                    <div class="form-grid">
                        {input_field("Event source", event_source, "text", "owner")}
                        {input_field("Event type", event_type, "text", "build.completed")}
                    </div>
                })}
                {move || if kind.get() == "workflow" {
                    text_area("Workflow steps JSON", workflow, 4, "{\"steps\":[{\"id\":\"first\",\"title\":\"First\",\"description\":\"Do the first thing\"}]}")
                } else {
                    text_area("Agent prompt", prompt, 3, "What should the agent do on each run?")
                }}
                <p class="hint">"Webhook jobs show a one-time secret after you create them. Event jobs match on source and event type."</p>
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Create job"</button>
                    <button type="button" class="ghost-button" on:click=move |_| { tick.update(|n| *n += 1); runs_tick.update(|n| *n += 1); }>"Refresh"</button>
                </div>
                {notice(msg)}
                {move || (!secret.get().is_empty()).then(|| view! {
                    <div class="banner banner-update" role="status">
                        <div class="banner-copy"><strong>"Webhook secret (one-time display)"</strong><code class="wrap">{move || secret.get()}</code></div>
                        <button type="button" class="banner-action" on:click=move |_| secret.set(String::new())>"Hide"</button>
                    </div>
                })}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Jobs"</h2></div>
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No jobs yet", "Create a job above to run work manually, on a schedule, by webhook, or on an event."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|job| {
                                    let id = text(&job, "id");
                                    let job_name = text(&job, "name");
                                    let kind_value = text(&job, "kind");
                                    let trigger = text(&job, "trigger_type");
                                    let enabled = job["enabled"] == true;
                                    let next = text(&job, "next_run_at");
                                    let run_id = id.clone();
                                    let toggle_id = id.clone();
                                    let delete_id = id.clone();
                                    let rotate_id = id.clone();
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{job_name}</strong>
                                                <span class="form-actions">
                                                    <span class=if enabled { "badge is-ok" } else { "badge is-muted" }>{if enabled { "enabled" } else { "disabled" }}</span>
                                                    <span class="muted">{kind_value}" · "{trigger}" · next: "{if next.is_empty() { "—".to_owned() } else { next }}</span>
                                                </span>
                                            </div>
                                            <div class="form-actions">
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = run_id.clone();
                                                    spawn_local(async move {
                                                        match api::post(&format!("/api/v1/jobs/{target}/run"), json!({})).await {
                                                            Ok(_) => { msg.set("Job run queued.".to_owned()); runs_tick.update(|n| *n += 1); }
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>"Run now"</button>
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = toggle_id.clone();
                                                    spawn_local(async move {
                                                        match api::patch(&format!("/api/v1/jobs/{target}"), json!({"enabled": !enabled})).await {
                                                            Ok(_) => tick.update(|n| *n += 1),
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>{if enabled { "Disable" } else { "Enable" }}</button>
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = rotate_id.clone();
                                                    spawn_local(async move {
                                                        match api::post(&format!("/api/v1/jobs/{target}/rotate-secret"), json!({})).await {
                                                            Ok(value) => { secret.set(text(&value, "webhook_secret")); msg.set("Webhook secret rotated. Copy it now.".to_owned()); tick.update(|n| *n += 1); }
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>"Rotate secret"</button>
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = delete_id.clone();
                                                    spawn_local(async move {
                                                        match api::del(&format!("/api/v1/jobs/{target}")).await {
                                                            Ok(_) => tick.update(|n| *n += 1),
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>"Delete"</button>
                                            </div>
                                            {raw_details(&job)}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Recent job runs"</h2></div>
                {move || match runs.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No job runs yet", "Manual, scheduled, webhook, and event runs will appear here."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|run| {
                                    let job = text(&run, "job_name");
                                    let status = text(&run, "status");
                                    let trigger = text(&run, "trigger_kind");
                                    let when = text(&run, "created_at");
                                    let error = text(&run, "error");
                                    view! {
                                        <div class="list-row">
                                            <strong>{job}</strong>
                                            <span class="form-actions">{status_badge(&status)}<span class="muted">{trigger}" · "{when}" "{error}</span></span>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Approvals
// ---------------------------------------------------------------------------

pub fn approvals() -> AnyView {
    let (data, tick) = reloader("/api/v1/approvals?limit=100");
    let msg = RwSignal::new(String::new());
    let note = RwSignal::new(String::new());
    view! {
        <div class="page">
            {page_head("Policy", "Approvals", "Every high or critical action waits here. The approval is bound to the exact action hash, expires, and can be used once.")}
            <section class="panel">
                <div class="form-actions">
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh approvals"</button>
                </div>
                {input_field("Optional decision note", note, "text", "Why you approved or rejected")}
                {notice(msg)}
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let pending = text(&value, "pending");
                        let mut items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No approvals", "High and critical actions will wait here for your decision."); }
                        items.sort_by_key(|approval| if text(approval, "status") == "pending" { 0 } else { 1 });
                        view! {
                            <p class="muted">"Pending: "{pending}</p>
                            <div class="list">
                                {items.into_iter().map(|approval| {
                                    let id = text(&approval, "id");
                                    let status = text(&approval, "status");
                                    let summary = text(&approval, "summary");
                                    let score = text(&approval, "risk_score");
                                    let expires = text(&approval, "expires_at");
                                    let approve_id = id.clone();
                                    let reject_id = id.clone();
                                    let is_pending = status == "pending";
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{summary}</strong>
                                                <span class="form-actions">{status_badge(&status)}<span class="muted">"risk "{score}" · expires "{expires}</span></span>
                                            </div>
                                            {is_pending.then(|| view! {
                                                <div class="form-actions">
                                                    <button type="button" class="primary-button" on:click=move |_| {
                                                        let target = approve_id.clone();
                                                        let note_value = note.get_untracked();
                                                        spawn_local(async move {
                                                            match api::post(&format!("/api/v1/approvals/{target}/approve"), json!({"note": note_value})).await {
                                                                Ok(_) => { msg.set("Approved. The waiting run resumes.".to_owned()); tick.update(|n| *n += 1); }
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Approve"</button>
                                                    <button type="button" class="ghost-button" on:click=move |_| {
                                                        let target = reject_id.clone();
                                                        let note_value = note.get_untracked();
                                                        spawn_local(async move {
                                                            match api::post(&format!("/api/v1/approvals/{target}/reject"), json!({"note": note_value})).await {
                                                                Ok(_) => { msg.set("Rejected.".to_owned()); tick.update(|n| *n += 1); }
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Reject"</button>
                                                </div>
                                            })}
                                            {raw_details(&approval)}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

pub fn projects() -> AnyView {
    let (data, tick) = reloader("/api/v1/projects");
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let instructions = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());
    let create = move |_| {
        let body = json!({
            "name": name.get_untracked(),
            "description": description.get_untracked(),
            "instructions": instructions.get_untracked(),
        });
        spawn_local(async move {
            match api::post("/api/v1/projects", body).await {
                Ok(_) => {
                    name.set(String::new());
                    description.set(String::new());
                    instructions.set(String::new());
                    msg.set("Project created.".to_owned());
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };
    view! {
        <div class="page">
            {page_head("Context", "Projects", "Projects hold shared instructions, workspaces, objectives, milestones, and the specialists linked to them.")}
            <section class="panel">
                <h2 class="panel-title">"New project"</h2>
                <div class="form-grid">
                    {input_field("Name", name, "text", "Website relaunch")}
                    {input_field("Description", description, "text", "What this project covers")}
                </div>
                {text_area("Project instructions", instructions, 3, "Guidance every linked agent should follow.")}
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Create project"</button>
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                </div>
                {notice(msg)}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Projects"</h2></div>
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No projects yet", "Create a project to share instructions, objectives, and specialists."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|project| {
                                    let project_name = text(&project, "name");
                                    let desc = text(&project, "description");
                                    let status = text(&project, "status");
                                    let objectives = project["objectives"].as_array().map(Vec::len).unwrap_or(0);
                                    let milestones = project["milestones"].as_array().map(Vec::len).unwrap_or(0);
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{project_name}</strong>
                                                <span class="form-actions">{status_badge(&status)}<span class="muted">{if desc.is_empty() { "No description".to_owned() } else { desc }}" · "{objectives}" objectives · "{milestones}" milestones"</span></span>
                                            </div>
                                            {raw_details(&project)}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

pub fn skills() -> AnyView {
    let (data, tick) = reloader("/api/v1/skills");
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let instructions = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());
    let create = move |_| {
        let body = json!({
            "name": name.get_untracked(),
            "description": description.get_untracked(),
            "instructions": instructions.get_untracked(),
        });
        spawn_local(async move {
            match api::post("/api/v1/skills", body).await {
                Ok(_) => {
                    name.set(String::new());
                    description.set(String::new());
                    instructions.set(String::new());
                    msg.set(
                        "Skill saved in quarantine. Validate it before an agent can use it."
                            .to_owned(),
                    );
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };
    view! {
        <div class="page">
            {page_head("Procedures", "Skills", "Skills are versioned instructions. New and changed skills stay quarantined until the owner validates them.")}
            <section class="panel">
                <h2 class="panel-title">"New skill"</h2>
                <div class="form-grid">
                    {input_field("Name", name, "text", "Release checklist")}
                    {input_field("Description", description, "text", "When to use this skill")}
                </div>
                {text_area("Instructions", instructions, 4, "Step-by-step procedure the agent should follow.")}
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Save skill"</button>
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                </div>
                {notice(msg)}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Skill registry"</h2></div>
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No skills yet", "Save a skill above. New skills stay in quarantine until you validate them."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|skill| {
                                    let id = text(&skill, "id");
                                    let skill_name = text(&skill, "name");
                                    let trust = text(&skill, "trust_status");
                                    let desc = text(&skill, "description");
                                    let validate_id = id.clone();
                                    let revoke_id = id.clone();
                                    let is_quarantine = trust == "quarantine";
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{skill_name}</strong>
                                                <span class="form-actions">{status_badge(&trust)}<span class="muted">{desc}</span></span>
                                            </div>
                                            <div class="form-actions">
                                                {is_quarantine.then(|| view! {
                                                    <button type="button" class="primary-button" on:click=move |_| {
                                                        let target = validate_id.clone();
                                                        spawn_local(async move {
                                                            match api::post(&format!("/api/v1/skills/{target}/validate"), json!({})).await {
                                                                Ok(_) => { msg.set("Skill validated and active.".to_owned()); tick.update(|n| *n += 1); }
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Validate"</button>
                                                })}
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = revoke_id.clone();
                                                    spawn_local(async move {
                                                        match api::post(&format!("/api/v1/skills/{target}/revoke"), json!({})).await {
                                                            Ok(_) => tick.update(|n| *n += 1),
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>"Revoke"</button>
                                            </div>
                                            {raw_details(&skill)}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

pub fn memory() -> AnyView {
    let (data, tick) = reloader("/api/v1/memory?limit=100");
    let title = RwSignal::new(String::new());
    let content = RwSignal::new(String::new());
    let scope = RwSignal::new("shared".to_owned());
    let query = RwSignal::new(String::new());
    let results = RwSignal::new(None::<Result<Value, String>>);
    let msg = RwSignal::new(String::new());

    let create = move |_| {
        let body = json!({
            "title": title.get_untracked(),
            "content": content.get_untracked(),
            "scope_type": scope.get_untracked(),
        });
        spawn_local(async move {
            match api::post("/api/v1/memory", body).await {
                Ok(_) => {
                    title.set(String::new());
                    content.set(String::new());
                    msg.set("Memory saved.".to_owned());
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };
    let search = move |_| {
        let q = query.get_untracked();
        let encoded = String::from(js_sys::encode_uri_component(&q));
        results.set(None);
        spawn_local(async move {
            results.set(Some(
                api::get(&format!("/api/v1/memory/search?q={encoded}&limit=20")).await,
            ));
        });
    };

    view! {
        <div class="page">
            {page_head("Knowledge", "Memory", "Scoped memories with full-text search. Agents see only scopes their version allows; owner corrections are immediate.")}
            <section class="panel">
                <h2 class="panel-title">"Save a memory"</h2>
                <div class="form-grid">
                    {input_field("Title", title, "text", "Preference or fact")}
                    {select_field("Scope", scope, &["shared", "owner", "global"])}
                </div>
                {text_area("Content", content, 3, "What should be remembered?")}
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Save memory"</button>
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                </div>
                {notice(msg)}
            </section>
            <section class="panel">
                <h2 class="panel-title">"Full-text search"</h2>
                <div class="form-actions">
                    <input type="search" class="search-input" placeholder="Search memories" prop:value=move || query.get() on:input=move |ev| query.set(event_target_value(&ev)) />
                    <button type="button" class="ghost-button" on:click=search>"Search"</button>
                </div>
                {move || match results.get() {
                    None => view! { <span></span> }.into_any(),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return view! { <p class="muted">"No matching memories."</p> }.into_any(); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|item| view! {
                                    <div class="list-row"><strong>{text(&item, "title")}</strong><span class="muted">{text(&item, "content")}</span></div>
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Memories"</h2></div>
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No memories yet", "Save a preference or fact above so agents can reuse it."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|item| {
                                    let id = text(&item, "id");
                                    let item_title = text(&item, "title");
                                    let item_content = text(&item, "content");
                                    let scope_text = format!("{} {}", text(&item, "scope_type"), text(&item, "scope_id"));
                                    let status = text(&item, "status");
                                    let verify_id = id.clone();
                                    let forget_id = id.clone();
                                    let is_active = status == "active";
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{item_title}</strong>
                                                <span class="form-actions">{status_badge(&status)}<span class="muted">{scope_text}</span></span>
                                                <p>{item_content}</p>
                                            </div>
                                            {is_active.then(|| view! {
                                                <div class="form-actions">
                                                    <button type="button" class="ghost-button" on:click=move |_| {
                                                        let target = verify_id.clone();
                                                        spawn_local(async move {
                                                            match api::post(&format!("/api/v1/memory/{target}/verify"), json!({})).await {
                                                                Ok(_) => tick.update(|n| *n += 1),
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Verify"</button>
                                                    <button type="button" class="ghost-button" on:click=move |_| {
                                                        let target = forget_id.clone();
                                                        spawn_local(async move {
                                                            match api::del(&format!("/api/v1/memory/{target}")).await {
                                                                Ok(_) => tick.update(|n| *n += 1),
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Forget"</button>
                                                </div>
                                            })}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Providers and models
// ---------------------------------------------------------------------------

pub fn providers() -> AnyView {
    let (data, tick) = reloader("/api/v1/providers");
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("ollama".to_owned());
    let locality = RwSignal::new("local".to_owned());
    let base_url = RwSignal::new(String::new());
    let api_key = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());

    let create = move |_| {
        let mut body = json!({
            "name": name.get_untracked(),
            "kind": kind.get_untracked(),
            "locality": locality.get_untracked(),
            "base_url": base_url.get_untracked(),
            "enabled": true,
        });
        let key = api_key.get_untracked();
        if !key.trim().is_empty() {
            body["api_key"] = json!(key.trim());
        }
        spawn_local(async move {
            match api::post("/api/v1/providers", body).await {
                Ok(_) => {
                    name.set(String::new());
                    base_url.set(String::new());
                    api_key.set(String::new());
                    msg.set("Provider saved. Refresh its catalog, then run a task.".to_owned());
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };

    view! {
        <div class="page">
            {page_head("Models", "Models & providers", "Five providers are built in. Keys are encrypted at rest; local providers need no key. Models are discovered from the provider's real catalog.")}
            <section class="panel">
                <h2 class="panel-title">"Add a provider"</h2>
                <div class="form-grid">
                    {input_field("Name", name, "text", "My Ollama")}
                    {select_field("Kind", kind, &["ollama", "llama_cpp", "openai", "anthropic", "openrouter", "openai_compatible"])}
                    {select_field("Locality", locality, &["local", "cloud"])}
                    {input_field("Base URL", base_url, "text", "http://127.0.0.1:11434/v1")}
                    {input_field("API key (cloud only)", api_key, "password", "Stored encrypted; never shown again")}
                </div>
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Save provider"</button>
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                </div>
                {notice(msg)}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Provider catalog"</h2></div>
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No providers yet", "Add a local or cloud provider above to connect models."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|provider| {
                                    let id = text(&provider, "id");
                                    let provider_name = text(&provider, "name");
                                    let kind_value = text(&provider, "kind");
                                    let locality_value = text(&provider, "locality");
                                    let status = text(&provider, "status");
                                    let base = text(&provider, "base_url");
                                    let models = provider["models"].as_array().cloned().unwrap_or_default();
                                    let model_names = models.iter().map(|model| text(model, "model_name")).collect::<Vec<_>>().join(", ");
                                    let refresh_id = id.clone();
                                    let delete_id = id.clone();
                                    let new_base = base.clone();
                                    let kind_for_edit = kind_value.clone();
                                    let locality_for_edit = locality_value.clone();
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{provider_name}</strong>
                                                <span class="form-actions">{status_badge(&status)}<span class="muted">{kind_value}" · "{locality_value}" · "{base}</span></span>
                                                <p class="muted">{if model_names.is_empty() { "No models loaded yet.".to_owned() } else { format!("Models: {model_names}") }}</p>
                                            </div>
                                            <div class="form-actions">
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = refresh_id.clone();
                                                    spawn_local(async move {
                                                        msg.set("Testing provider and loading models…".to_owned());
                                                        match api::post(&format!("/api/v1/providers/{target}/refresh"), json!({})).await {
                                                            Ok(value) => {
                                                                if value["ok"] == true {
                                                                    msg.set(format!("Provider ready: {} model(s).", text(&value, "model_count")));
                                                                } else {
                                                                    msg.set(format!("Provider test failed: {}", text(&value, "error")));
                                                                }
                                                                tick.update(|n| *n += 1);
                                                            }
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>"Test & refresh models"</button>
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = delete_id.clone();
                                                    spawn_local(async move {
                                                        match api::del(&format!("/api/v1/providers/{target}")).await {
                                                            Ok(_) => tick.update(|n| *n += 1),
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>"Delete"</button>
                                            </div>
                                            <details class="raw-details">
                                                <summary>"Edit connection or add a model manually"</summary>
                                                <p class="muted">"Base URL: "{new_base}" · "{kind_for_edit}" · "{locality_for_edit}</p>
                                                {raw_details(&provider)}
                                            </details>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Artifacts
// ---------------------------------------------------------------------------

pub fn artifacts() -> AnyView {
    let (data, tick) = reloader("/api/v1/artifacts?limit=100");
    let name = RwSignal::new(String::new());
    let mime = RwSignal::new("text/plain".to_owned());
    let content = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());
    let create = move |_| {
        let body = json!({"name": name.get_untracked(), "mime_type": mime.get_untracked(), "content": content.get_untracked()});
        spawn_local(async move {
            match api::post("/api/v1/artifacts", body).await {
                Ok(_) => {
                    name.set(String::new());
                    content.set(String::new());
                    msg.set("Artifact stored.".to_owned());
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };
    view! {
        <div class="page">
            {page_head("Outputs", "Artifacts", "Versioned files produced by agents or uploaded by the owner. Downloads require your owner session.")}
            <section class="panel">
                <h2 class="panel-title">"Store a text artifact"</h2>
                <div class="form-grid">
                    {input_field("Name", name, "text", "report.md")}
                    {input_field("MIME type", mime, "text", "text/plain")}
                </div>
                {text_area("Content", content, 4, "Artifact content")}
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=create>"Store artifact"</button>
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                </div>
                {notice(msg)}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Artifacts"</h2></div>
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No artifacts yet", "Agents save produced files here. You can also store a text artifact above."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|artifact| {
                                    let id = text(&artifact, "id");
                                    let artifact_name = text(&artifact, "name");
                                    let version = text(&artifact, "version");
                                    let mime_type = text(&artifact, "mime_type");
                                    let size = text(&artifact, "size_bytes");
                                    let href = format!("/api/v1/artifacts/{id}/download");
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{artifact_name}" v"{version}</strong>
                                                <span class="muted">" · "{mime_type}" · "{size}" bytes"</span>
                                            </div>
                                            <a class="ghost-button" href=href download>"Download"</a>
                                            {raw_details(&artifact)}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

pub fn tools() -> AnyView {
    let (data, tick) = reloader("/api/v1/tools");
    let (servers, server_tick) = reloader("/api/v1/mcp-servers");
    let msg = RwSignal::new(String::new());
    let server_name = RwSignal::new(String::new());
    let server_url = RwSignal::new(String::new());
    let server_token = RwSignal::new(String::new());
    let add_server = move |_| {
        let name_value = server_name.get_untracked();
        let url_value = server_url.get_untracked();
        if name_value.trim().is_empty() || url_value.trim().is_empty() {
            msg.set("Enter a server name and URL.".to_owned());
            return;
        }
        let mut body = json!({"name": name_value.trim(), "url": url_value.trim()});
        let token = server_token.get_untracked();
        if !token.trim().is_empty() {
            body["auth_token"] = json!(token.trim());
        }
        spawn_local(async move {
            match api::post("/api/v1/mcp-servers", body).await {
                Ok(value) => {
                    let server = value["server"].clone();
                    let status = text(&server, "status");
                    let tool_count = server["tools"].as_array().map(Vec::len).unwrap_or(0);
                    if status == "ready" {
                        msg.set(format!("MCP server saved. Found {tool_count} tool(s); the main agent can use them."));
                    } else {
                        let error = text(&server, "last_error");
                        msg.set(format!(
                            "MCP server saved, but the connection failed: {error}"
                        ));
                    }
                    server_name.set(String::new());
                    server_url.set(String::new());
                    server_token.set(String::new());
                    server_tick.update(|n| *n += 1);
                    tick.update(|n| *n += 1);
                }
                Err(message) => msg.set(message),
            }
        });
    };
    view! {
        <div class="page">
            {page_head("Gateway", "Tools", "Every computer action passes through the tool gateway. Policy is deterministic and lives outside the model.")}
            <section class="panel">
                <h2 class="panel-title">"MCP servers"</h2>
                <p class="muted">"Connect an MCP server over streamable HTTP. Its tools become available to the main agent and still need approval like other high-risk tools."</p>
                <div class="form-grid">
                    {input_field("Server name", server_name, "text", "My MCP server")}
                    {input_field("Server URL", server_url, "text", "http://127.0.0.1:3001/mcp")}
                    {input_field("Auth token (optional)", server_token, "password", "Stored encrypted; never shown again")}
                </div>
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=add_server>"Add MCP server"</button>
                    <button type="button" class="ghost-button" on:click=move |_| server_tick.update(|n| *n += 1)>"Refresh"</button>
                </div>
                {notice(msg)}
                {move || match servers.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() {
                            return empty_state("No MCP servers yet", "Add a streamable HTTP server above to share its tools with the main agent.");
                        }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|server| {
                                    let id = text(&server, "id");
                                    let name = text(&server, "name");
                                    let url = text(&server, "url");
                                    let status = text(&server, "status");
                                    let last_error = text(&server, "last_error");
                                    let tools = server["tools"].as_array().cloned().unwrap_or_default();
                                    let tool_names = tools.iter().map(|tool| text(tool, "name")).collect::<Vec<_>>().join(", ");
                                    let refresh_id = id.clone();
                                    let delete_id = id.clone();
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{name}</strong>
                                                <span class="form-actions">{status_badge(&status)}<span class="muted">{url}</span></span>
                                                <p class="muted">{if tool_names.is_empty() { "No tools found yet.".to_owned() } else { format!("Tools: {tool_names}") }}</p>
                                                {(!last_error.is_empty()).then(|| view! { <p class="form-error">{last_error}</p> })}
                                            </div>
                                            <div class="form-actions">
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = refresh_id.clone();
                                                    spawn_local(async move {
                                                        match api::post(&format!("/api/v1/mcp-servers/{target}/refresh"), json!({})).await {
                                                            Ok(value) => {
                                                                let count = value["server"]["tools"].as_array().map(Vec::len).unwrap_or(0);
                                                                msg.set(format!("MCP tools refreshed: {count} tool(s)."));
                                                            }
                                                            Err(error) => msg.set(error),
                                                        }
                                                        server_tick.update(|n| *n += 1);
                                                        tick.update(|n| *n += 1);
                                                    });
                                                }>"Refresh tools"</button>
                                                <button type="button" class="ghost-button danger-button" on:click=move |_| {
                                                    let target = delete_id.clone();
                                                    spawn_local(async move {
                                                        match api::del(&format!("/api/v1/mcp-servers/{target}")).await {
                                                            Ok(_) => {
                                                                msg.set("MCP server removed.".to_owned());
                                                                server_tick.update(|n| *n += 1);
                                                                tick.update(|n| *n += 1);
                                                            }
                                                            Err(error) => msg.set(error),
                                                        }
                                                    });
                                                }>"Delete"</button>
                                            </div>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
            <section class="panel">
                <div class="form-actions">
                    <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh tools"</button>
                </div>
                {notice(msg)}
                {move || match data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        view! {
                            <div class="list">
                                {items.into_iter().map(|tool| {
                                    let id = text(&tool, "id");
                                    let description = text(&tool, "description");
                                    let risk = text(&tool, "risk_class");
                                    let enabled = tool["enabled"] == true;
                                    let toggle_id = id.clone();
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{id}</strong>
                                                <span class="form-actions">
                                                    <span class=if enabled { "badge is-ok" } else { "badge is-muted" }>{if enabled { "enabled" } else { "disabled" }}</span>
                                                    <span class=format!("badge is-{}", if risk == "high" || risk == "critical" { "bad" } else if risk == "medium" { "warn" } else { "muted" })>{format!("risk {risk}")}</span>
                                                </span>
                                                <p class="muted">{description}</p>
                                            </div>
                                            <button type="button" class="ghost-button" on:click=move |_| {
                                                let target = toggle_id.clone();
                                                spawn_local(async move {
                                                    match api::patch(&format!("/api/v1/tools/{target}"), json!({"enabled": !enabled})).await {
                                                        Ok(_) => tick.update(|n| *n += 1),
                                                        Err(error) => msg.set(error),
                                                    }
                                                });
                                            }>{if enabled { "Disable" } else { "Enable" }}</button>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Tool runner: run any tool through the agent gateway from slash commands
// ---------------------------------------------------------------------------

/// Part after `/` while the user is still typing the tool name.
fn slash_query(command: &str) -> Option<String> {
    let rest = command.trim_start().strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest.to_ascii_lowercase())
}

fn current_tool_id(command: &str) -> Option<String> {
    let rest = command.trim_start().strip_prefix('/')?;
    let id = rest.split_whitespace().next().unwrap_or("");
    if id.is_empty() {
        None
    } else {
        Some(id.to_owned())
    }
}

fn filtered_tools(data: &Option<Result<Value, String>>, query: &str) -> Vec<Value> {
    let Some(Ok(value)) = data else {
        return Vec::new();
    };
    let query = query.to_ascii_lowercase();
    let mut items = value["items"].as_array().cloned().unwrap_or_default();
    if !query.is_empty() {
        items.retain(|tool| {
            let id = text(tool, "id").to_ascii_lowercase();
            let description = text(tool, "description").to_ascii_lowercase();
            id.contains(&query) || description.contains(&query)
        });
    }
    items
}

fn parse_tool_command(command: &str) -> Result<(String, Value), String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Type / to choose a tool.".to_owned());
    }
    let rest = trimmed
        .strip_prefix('/')
        .ok_or_else(|| "Start with / to choose a tool.".to_owned())?;
    let rest = rest.trim_start();
    if rest.is_empty() {
        return Err("Choose a tool from the list.".to_owned());
    }
    let (tool_id, args_text) = match rest.find(char::is_whitespace) {
        Some(index) => (&rest[..index], rest[index..].trim()),
        None => (rest, ""),
    };
    let args = if args_text.is_empty() {
        json!({})
    } else {
        match serde_json::from_str::<Value>(args_text) {
            Ok(value) if value.is_object() => value,
            Ok(_) => {
                return Err(
                    "Arguments must be a JSON object, for example {\"path\": \".\"}.".to_owned(),
                );
            }
            Err(_) => {
                return Err(
                    "Arguments are not valid JSON. Example: /fs.list {\"path\": \".\"}".to_owned(),
                );
            }
        }
    };
    Ok((tool_id.to_owned(), args))
}

pub fn tool_runner() -> AnyView {
    let (tools_data, tools_tick) = reloader("/api/v1/tools");
    let command = RwSignal::new(String::new());
    let show_menu = RwSignal::new(false);
    let highlight = RwSignal::new(0usize);
    let running = RwSignal::new(false);
    let result = RwSignal::new(None::<Value>);
    let pending = RwSignal::new(None::<Value>);
    let error = RwSignal::new(String::new());
    let history = RwSignal::new(Vec::<Value>::new());

    let send_request =
        move |tool_id: String, args: Value, resume: Option<(String, String, String)>| {
            if running.get_untracked() {
                return;
            }
            running.set(true);
            error.set(String::new());
            let pending_args = args.clone();
            let mut body = json!({"tool_id": tool_id, "arguments": args});
            if let Some((run_id, task_id, call_id)) = resume {
                body["run_id"] = json!(run_id);
                body["task_id"] = json!(task_id);
                body["call_id"] = json!(call_id);
            }
            spawn_local(async move {
                let response = api::post("/api/v1/tools/execute", body).await;
                running.set(false);
                match response {
                    Ok(value) => {
                        let status = text(&value, "status");
                        if status == "pending_approval" {
                            let approval = json!({
                                "approval_id": value["pending"]["approval_id"].clone(),
                                "summary": value["pending"]["summary"].clone(),
                                "risk_score": value["pending"]["risk_score"].clone(),
                                "run_id": value["run_id"].clone(),
                                "task_id": value["task_id"].clone(),
                                "call_id": value["call_id"].clone(),
                                "tool_id": value["tool_id"].clone(),
                                "arguments": pending_args,
                            });
                            pending.set(Some(approval));
                            result.set(Some(value));
                        } else {
                            pending.set(None);
                            let entry = value.clone();
                            history.update(|items| {
                                items.insert(0, entry);
                                if items.len() > 20 {
                                    items.truncate(20);
                                }
                            });
                            result.set(Some(value));
                        }
                    }
                    Err(message) => error.set(message),
                }
            });
        };

    let run_command = move || match parse_tool_command(&command.get_untracked()) {
        Ok((tool_id, args)) => send_request(tool_id, args, None),
        Err(message) => error.set(message),
    };

    let approve_click = move |_| {
        let Some(p) = pending.get_untracked() else {
            return;
        };
        let approval_id = text(&p, "approval_id");
        let tool_id = text(&p, "tool_id");
        let args = p["arguments"].clone();
        let resume = (text(&p, "run_id"), text(&p, "task_id"), text(&p, "call_id"));
        running.set(true);
        error.set(String::new());
        spawn_local(async move {
            match api::post(
                &format!("/api/v1/approvals/{approval_id}/approve"),
                json!({}),
            )
            .await
            {
                Ok(_) => {
                    running.set(false);
                    send_request(tool_id, args, Some(resume));
                }
                Err(message) => {
                    running.set(false);
                    error.set(message);
                }
            }
        });
    };

    let reject_click = move |_| {
        let Some(p) = pending.get_untracked() else {
            return;
        };
        let approval_id = text(&p, "approval_id");
        let tool_id = text(&p, "tool_id");
        let args = p["arguments"].clone();
        let resume = (text(&p, "run_id"), text(&p, "task_id"), text(&p, "call_id"));
        running.set(true);
        error.set(String::new());
        spawn_local(async move {
            match api::post(
                &format!("/api/v1/approvals/{approval_id}/reject"),
                json!({}),
            )
            .await
            {
                Ok(_) => {
                    running.set(false);
                    send_request(tool_id, args, Some(resume));
                }
                Err(message) => {
                    running.set(false);
                    error.set(message);
                }
            }
        });
    };

    let continue_click = move |_| {
        let Some(p) = pending.get_untracked() else {
            return;
        };
        let tool_id = text(&p, "tool_id");
        let args = p["arguments"].clone();
        let resume = (text(&p, "run_id"), text(&p, "task_id"), text(&p, "call_id"));
        send_request(tool_id, args, Some(resume));
    };

    view! {
        <div class="page">
            {page_head("Gateway", "Tool runner", "Run any tool through the same policy, approval, and audit gateway that agents use. Type / to see every tool; keep typing to narrow the list.")}
            <section class="panel">
                <div class="form-actions">
                    <button type="button" class="ghost-button" on:click=move |_| tools_tick.update(|n| *n += 1)>"Refresh tools"</button>
                </div>
                <div class="tool-runner-composer">
                    <div class="tool-runner-row">
                        <textarea
                            rows="3"
                            aria-label="Tool command"
                            placeholder="/fs.list {\"path\": \".\"}"
                            prop:value=move || command.get()
                            on:input=move |ev| {
                                let value = event_target_value(&ev);
                                let open = slash_query(&value).is_some();
                                command.set(value);
                                show_menu.set(open);
                                highlight.set(0);
                            }
                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                let key = ev.key();
                                let query = slash_query(&command.get_untracked());
                                let is_open = show_menu.get_untracked() && query.is_some();
                                if is_open {
                                    let query_text = query.unwrap_or_default();
                                    let items = filtered_tools(
                                        &tools_data.get_untracked(),
                                        &query_text,
                                    );
                                    match key.as_str() {
                                        "ArrowDown" if !items.is_empty() => {
                                            ev.prevent_default();
                                            highlight.update(|index| {
                                                *index = (*index + 1) % items.len();
                                            });
                                            return;
                                        }
                                        "ArrowUp" if !items.is_empty() => {
                                            ev.prevent_default();
                                            highlight.update(|index| {
                                                *index = if *index == 0 {
                                                    items.len() - 1
                                                } else {
                                                    *index - 1
                                                };
                                            });
                                            return;
                                        }
                                        "Enter" if !items.is_empty() => {
                                            ev.prevent_default();
                                            let index = highlight
                                                .get_untracked()
                                                .min(items.len().saturating_sub(1));
                                            if let Some(tool) = items.get(index) {
                                                let id = text(tool, "id");
                                                command.set(format!("/{id} "));
                                                show_menu.set(false);
                                                highlight.set(0);
                                            }
                                            return;
                                        }
                                        "Tab" if !items.is_empty() => {
                                            ev.prevent_default();
                                            let index = highlight
                                                .get_untracked()
                                                .min(items.len().saturating_sub(1));
                                            if let Some(tool) = items.get(index) {
                                                let id = text(tool, "id");
                                                command.set(format!("/{id} "));
                                                show_menu.set(false);
                                                highlight.set(0);
                                            }
                                            return;
                                        }
                                        "Escape" => {
                                            ev.prevent_default();
                                            show_menu.set(false);
                                            return;
                                        }
                                        _ => {}
                                    }
                                }
                                if key == "Enter"
                                    && !ev.shift_key()
                                    && !ev.is_composing()
                                {
                                    ev.prevent_default();
                                    run_command();
                                }
                            }
                        ></textarea>
                        <button
                            type="button"
                            class="primary-button tool-runner-send"
                            disabled=move || running.get()
                            on:click=move |_| run_command()
                        >
                            {move || if running.get() { "Running…" } else { "Run" }}
                        </button>
                    </div>
                    {move || {
                        let query = slash_query(&command.get());
                        let Some(query_text) = query else {
                            return view! { <span></span> }.into_any();
                        };
                        if !show_menu.get() {
                            return view! { <span></span> }.into_any();
                        }
                        let data = tools_data.get();
                        let items = filtered_tools(&data, &query_text);
                        view! {
                            <div class="tool-menu" role="listbox" aria-label="Tools">
                                {match &data {
                                    None => view! { <p class="tool-menu-empty">"Loading tools…"</p> }.into_any(),
                                    Some(Err(message)) => view! { <p class="form-error tool-menu-empty">{message.clone()}</p> }.into_any(),
                                    Some(Ok(_)) if items.is_empty() => view! { <p class="tool-menu-empty">"No tools match that name."</p> }.into_any(),
                                    Some(Ok(_)) => view! {
                                        <div>
                                            {items.into_iter().enumerate().map(|(index, tool)| {
                                                let id = text(&tool, "id");
                                                let description = text(&tool, "description");
                                                let risk = text(&tool, "risk_class");
                                                let enabled = tool["enabled"] == true;
                                                let select_id = id.clone();
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="tool-menu-item"
                                                        class:is-active=move || highlight.get() == index
                                                        role="option"
                                                        on:mouseenter=move |_| highlight.set(index)
                                                        on:mousedown=move |ev| {
                                                            ev.prevent_default();
                                                            command.set(format!("/{select_id} "));
                                                            show_menu.set(false);
                                                            highlight.set(0);
                                                        }
                                                    >
                                                        <span class="tool-menu-id">
                                                            {id.clone()}
                                                            {(!enabled).then(|| view! { <span class="badge is-muted">"disabled"</span> })}
                                                            <span class=format!("badge is-{}", if risk == "high" || risk == "critical" { "bad" } else if risk == "medium" { "warn" } else { "muted" })>{format!("risk {risk}")}</span>
                                                        </span>
                                                        <span class="tool-menu-desc">{description.clone()}</span>
                                                    </button>
                                                }
                                            }).collect_view()}
                                        </div>
                                    }.into_any(),
                                }}
                            </div>
                        }.into_any()
                    }}
                </div>
                <p class="hint tool-runner-hint">"Pick a tool, add JSON arguments, and press Enter. Example: /agent.list then Enter, or /fs.write {\"path\": \"notes/hello.txt\", \"content\": \"Hi\"}."</p>
                {notice(error)}
                {move || {
                    let Some(tool_id) = current_tool_id(&command.get()) else {
                        return view! { <span></span> }.into_any();
                    };
                    let data = tools_data.get();
                    let all = filtered_tools(&data, "");
                    let Some(tool) = all.into_iter().find(|tool| text(tool, "id") == tool_id) else {
                        return view! { <span></span> }.into_any();
                    };
                    let description = text(&tool, "description");
                    let required: Vec<String> = tool["schema"]["required"]
                        .as_array()
                        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                        .unwrap_or_default();
                    let properties = tool["schema"]["properties"]
                        .as_object()
                        .map(|map| {
                            map.iter()
                                .map(|(key, spec)| {
                                    let kind = spec.get("type").and_then(Value::as_str).unwrap_or("any");
                                    let req = if required.iter().any(|item| item == key) { " (required)" } else { "" };
                                    format!("{key}: {kind}{req}")
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    view! {
                        <div class="tool-runner-details">
                            <strong>{text(&tool, "id")}</strong>
                            <p class="muted">{description}</p>
                            <pre class="tool-runner-schema">{if properties.is_empty() { "No arguments needed.".to_owned() } else { properties }}</pre>
                            <details class="raw-details">
                                <summary>"JSON schema"</summary>
                                <pre class="json-block">{pretty(&tool["schema"])}</pre>
                            </details>
                        </div>
                    }.into_any()
                }}
                <div class="tool-runner-result">
                    {move || {
                        if let Some(p) = pending.get() {
                            let summary = text(&p, "summary");
                            let risk = p["risk_score"].to_string();
                            return view! {
                                <div class="tool-runner-pending">
                                    <strong>"Approval needed"</strong>
                                    <p class="muted">{summary}</p>
                                    <p class="muted">"Risk score: " {risk} " · This request also appears on the Approvals screen."</p>
                                    <div class="form-actions">
                                        <button type="button" class="primary-button" disabled=move || running.get() on:click=approve_click>"Approve & run"</button>
                                        <button type="button" class="ghost-button danger-button" disabled=move || running.get() on:click=reject_click>"Reject"</button>
                                        <button type="button" class="ghost-button" disabled=move || running.get() on:click=continue_click>"Continue"</button>
                                    </div>
                                </div>
                            }.into_any();
                        }
                        let Some(value) = result.get() else {
                            return view! { <p class="muted">"No tool has run yet."</p> }.into_any();
                        };
                        let status = text(&value, "status");
                        let tool_id = text(&value, "tool_id");
                        let output_text = match &value["output"] {
                            Value::String(text_value) => text_value.clone(),
                            other => pretty(other),
                        };
                        view! {
                            <div>
                                <div class="form-actions">
                                    <strong>{tool_id}</strong>
                                    {status_badge(&status)}
                                </div>
                                <pre class="json-block">{output_text}</pre>
                            </div>
                        }.into_any()
                    }}
                </div>
            </section>
            <section class="panel">
                <h2 class="panel-title">"Recent runs"</h2>
                {move || {
                    let items = history.get();
                    if items.is_empty() {
                        return empty_state("No runs yet", "Run a tool to see its result here.");
                    }
                    view! {
                        <div class="list">
                            {items.into_iter().map(|entry| {
                                let tool_id = text(&entry, "tool_id");
                                let status = text(&entry, "status");
                                let arguments = pretty(&entry["arguments"]);
                                let output = pretty(&entry["output"]);
                                view! {
                                    <details class="raw-details">
                                        <summary>{format!("{tool_id} · {status}")}</summary>
                                        <pre class="json-block">{arguments}</pre>
                                        <pre class="json-block">{output}</pre>
                                    </details>
                                }.into_any()
                            }).collect_view()}
                        </div>
                    }.into_any()
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Inbox: notifications, Web Push, suggestions
// ---------------------------------------------------------------------------

pub fn inbox(sw_status: RwSignal<String>) -> AnyView {
    let (data, tick) = reloader("/api/v1/notifications?limit=100");
    let (suggestions, suggestion_tick) = reloader("/api/v1/suggestions?limit=50");
    let (subs, _subs_tick) = reloader("/api/v1/push/subscriptions");
    let msg = RwSignal::new(String::new());
    view! {
        <div class="page">
            {page_head("Attention", "Inbox", "Notifications from jobs, approvals, and suggestions. Web Push is the only outbound notification channel.")}
            <section class="panel">
                <h2 class="panel-title">"Web Push on this device"</h2>
                <p class="muted">"Service worker: " {move || sw_status.get()}" · Notifications require HTTPS or localhost and browser permission."</p>
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=move |_| {
                        spawn_local(async move {
                            if !pwa::push_supported() {
                                msg.set("This browser does not support Web Push on this page. Push needs HTTPS or localhost and browser notification permission.".to_owned());
                                return;
                            }
                            if let Err(error) = pwa::request_notification_permission().await {
                                msg.set(error);
                                return;
                            }
                            match api::get("/api/v1/push/key").await {
                                Ok(key) => match pwa::subscribe_push(&text(&key, "public_key")).await {
                                    Ok((endpoint, p256dh, auth)) => {
                                        match api::post("/api/v1/push/subscribe", json!({"endpoint": endpoint, "keys": {"p256dh": p256dh, "auth": auth}})).await {
                                            Ok(_) => msg.set("This device is subscribed to Web Push.".to_owned()),
                                            Err(error) => msg.set(error),
                                        }
                                    }
                                    Err(error) => msg.set(error),
                                },
                                Err(error) => msg.set(error),
                            }
                        });
                    }>"Enable push on this device"</button>
                    <button type="button" class="ghost-button" on:click=move |_| {
                        spawn_local(async move {
                            match pwa::unsubscribe_push().await {
                                Ok(Some(endpoint)) => {
                                    match api::post("/api/v1/push/unsubscribe", json!({"endpoint": endpoint})).await {
                                        Ok(_) => msg.set("This device was unsubscribed.".to_owned()),
                                        Err(error) => msg.set(error),
                                    }
                                }
                                Ok(None) => msg.set("This browser had no push subscription.".to_owned()),
                                Err(error) => msg.set(error),
                            }
                        });
                    }>"Disable push on this device"</button>
                    <button type="button" class="ghost-button" on:click=move |_| {
                        spawn_local(async move {
                            match api::post("/api/v1/notifications/test", json!({})).await {
                                Ok(_) => { msg.set("Test notification created and pushed.".to_owned()); tick.update(|n| *n += 1); }
                                Err(error) => msg.set(error),
                            }
                        });
                    }>"Send test notification"</button>
                </div>
                {notice(msg)}
                {move || match subs.get() {
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        view! { <p class="muted">"Subscribed devices: "{items.len()}</p> }.into_any()
                    }
                    _ => view! { <span></span> }.into_any(),
                }}
            </section>
            <div class="two-col two-col-wide">
                <section class="panel">
                    <div class="panel-head">
                        <h2 class="panel-title">"Notifications"</h2>
                        <div class="form-actions">
                            <button type="button" class="ghost-button" on:click=move |_| {
                                spawn_local(async move {
                                    match api::post("/api/v1/notifications/read-all", json!({})).await {
                                        Ok(_) => tick.update(|n| *n += 1),
                                        Err(error) => msg.set(error),
                                    }
                                });
                            }>"Mark all read"</button>
                            <button type="button" class="ghost-button" on:click=move |_| tick.update(|n| *n += 1)>"Refresh"</button>
                        </div>
                    </div>
                    {move || match data.get() {
                        None => loading(&None),
                        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                        Some(Ok(value)) => {
                            let items = value["items"].as_array().cloned().unwrap_or_default();
                            if items.is_empty() { return empty_state("No notifications", "Approvals, job results, and alerts will arrive here."); }
                            view! {
                                <div class="list">
                                    {items.into_iter().map(|item| {
                                        let id = text(&item, "id");
                                        let item_title = text(&item, "title");
                                        let body = text(&item, "body");
                                        let priority = text(&item, "priority");
                                        let read = item["read"].as_bool().unwrap_or(item["read_at"].is_string());
                                        let read_id = id.clone();
                                        view! {
                                            <div class="list-row" class:is-unread=!read>
                                                <div>
                                                    <strong>{item_title}</strong>
                                                    <span class="form-actions"><span class=if read { "badge is-muted" } else { "badge is-info" }>{if read { "read" } else { "unread" }}</span><span class="muted">{priority}</span></span>
                                                    <p>{body}</p>
                                                </div>
                                                {(!read).then(|| view! {
                                                    <button type="button" class="ghost-button" on:click=move |_| {
                                                        let target = read_id.clone();
                                                        spawn_local(async move {
                                                            match api::post(&format!("/api/v1/notifications/{target}/read"), json!({})).await {
                                                                Ok(_) => tick.update(|n| *n += 1),
                                                                Err(error) => msg.set(error),
                                                            }
                                                        });
                                                    }>"Mark read"</button>
                                                })}
                                            </div>
                                        }
                                    }).collect_view()}
                                </div>
                            }.into_any()
                        }
                    }}
                </section>
                <section class="panel">
                    <div class="panel-head">
                        <h2 class="panel-title">"Proactive suggestions"</h2>
                        <button type="button" class="ghost-button" on:click=move |_| {
                            spawn_local(async move {
                                match api::post("/api/v1/suggestions/scan", json!({})).await {
                                    Ok(value) => msg.set(format!("Scan created {} suggestion(s).", text(&value, "created"))),
                                    Err(error) => msg.set(error),
                                }
                                suggestion_tick.update(|n| *n += 1);
                            });
                        }>"Scan now"</button>
                    </div>
                    {move || match suggestions.get() {
                        None => loading(&None),
                        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                        Some(Ok(value)) => {
                            let items = value["items"].as_array().cloned().unwrap_or_default();
                            if items.is_empty() { return empty_state("No suggestions yet", "Run a scan to review failed jobs, quarantined skills, and repeated denials."); }
                            view! {
                                <div class="list">
                                    {items.into_iter().map(|item| {
                                        let id = text(&item, "id");
                                        let item_title = text(&item, "title");
                                        let body = text(&item, "body");
                                        let status = text(&item, "status");
                                        let accept_id = id.clone();
                                        let dismiss_id = id.clone();
                                        let is_open = status == "open";
                                        view! {
                                            <div class="list-row">
                                                <div>
                                                    <strong>{item_title}</strong>
                                                    <span class="form-actions">{status_badge(&status)}</span>
                                                    <p>{body}</p>
                                                </div>
                                                {is_open.then(|| view! {
                                                    <div class="form-actions">
                                                        <button type="button" class="ghost-button" on:click=move |_| {
                                                            let target = accept_id.clone();
                                                            spawn_local(async move {
                                                                match api::patch(&format!("/api/v1/suggestions/{target}"), json!({"status": "accepted"})).await {
                                                                    Ok(_) => suggestion_tick.update(|n| *n += 1),
                                                                    Err(error) => msg.set(error),
                                                                }
                                                            });
                                                        }>"Accept"</button>
                                                        <button type="button" class="ghost-button" on:click=move |_| {
                                                            let target = dismiss_id.clone();
                                                            spawn_local(async move {
                                                                match api::patch(&format!("/api/v1/suggestions/{target}"), json!({"status": "dismissed"})).await {
                                                                    Ok(_) => suggestion_tick.update(|n| *n += 1),
                                                                    Err(error) => msg.set(error),
                                                                }
                                                            });
                                                        }>"Dismiss"</button>
                                                    </div>
                                                })}
                                            </div>
                                        }
                                    }).collect_view()}
                                </div>
                            }.into_any()
                        }
                    }}
                </section>
            </div>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Activity and audit
// ---------------------------------------------------------------------------

pub fn activity() -> AnyView {
    let (activity_data, activity_tick) = reloader("/api/v1/activity?limit=100");
    let (audit, audit_tick) = reloader("/api/v1/audit?limit=100");
    view! {
        <div class="page">
            {page_head("Transparency", "Activity & audit", "The activity timeline is human-readable. The audit log is hash-chained and verified on every read.")}
            <div class="form-actions">
                <button type="button" class="ghost-button" on:click=move |_| { activity_tick.update(|n| *n += 1); audit_tick.update(|n| *n += 1); }>"Refresh"</button>
            </div>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Audit chain"</h2></div>
                {move || match audit.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let ok = value["chain_ok"] == true;
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        view! {
                            <p class="form-actions"><span class=if ok { "badge is-ok" } else { "badge is-bad" }>{if ok { "Chain verified" } else { "Chain verification failed" }}</span><span class="muted">{text(&value, "total")}" events"</span></p>
                            {(items.is_empty()).then(|| empty_state("No audit events yet", "Every governed action is appended to the hash chain."))}
                            <div class="list">
                                {items.into_iter().map(|event| {
                                    let action = text(&event, "action");
                                    let actor = text(&event, "actor");
                                    let when = text(&event, "created_at");
                                    let decision = text(&event, "policy_decision");
                                    view! {
                                        <div class="list-row">
                                            <strong>{action}" · "{actor}</strong>
                                            <span class="muted">{decision}" · "{when}</span>
                                            {raw_details(&event)}
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
            <section class="panel">
                <div class="panel-head"><h2 class="panel-title">"Activity timeline"</h2></div>
                {move || match activity_data.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No activity yet", "Agent and owner actions will show up on this timeline."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|event| {
                                    let summary = text(&event, "summary");
                                    let actor = text(&event, "actor_name");
                                    let when = text(&event, "created_at");
                                    view! {
                                        <div class="list-row">
                                            <span>{summary}</span>
                                            <span class="muted">{actor}" · "{when}</span>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </section>
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Settings: system status, owner settings, backups, runners
// ---------------------------------------------------------------------------

pub fn settings() -> AnyView {
    let (status, status_tick) = reloader("/api/v1/system");
    let (settings_data, settings_tick) = reloader("/api/v1/settings");
    let (backups, backups_tick) = reloader("/api/v1/backups");
    let (runners, runners_tick) = reloader("/api/v1/runners");
    let settings_text = RwSignal::new(String::new());
    let pairing = RwSignal::new(String::new());
    let msg = RwSignal::new(String::new());
    let backup_msg = RwSignal::new(String::new());
    let risky_msg = RwSignal::new(String::new());
    let full_msg = RwSignal::new(String::new());
    let profile_name = RwSignal::new(String::new());
    let profile_pronouns = RwSignal::new(String::new());
    let profile_notes = RwSignal::new(String::new());
    let profile_msg = RwSignal::new(String::new());
    let profile_loaded = RwSignal::new(false);
    let reset_msg = RwSignal::new(String::new());
    let reset_running = RwSignal::new(false);

    let set_risky = move |enable: bool| {
        if enable {
            let confirmed = web_sys::window()
                .and_then(|window| {
                    window
                        .confirm_with_message(
                            "Turn on risky mode? Every tool call that normally waits for approval will run automatically, including critical actions. Hard-deny rules still block dangerous calls.",
                        )
                        .ok()
                })
                .unwrap_or(false);
            if !confirmed {
                return;
            }
        }
        risky_msg.set(String::new());
        spawn_local(async move {
            let patch = if enable {
                json!({"risk": {"risky_mode": true, "full_autonomous": false}})
            } else {
                json!({"risk": {"risky_mode": false}})
            };
            match api::patch("/api/v1/settings", patch).await {
                Ok(_) => {
                    risky_msg.set(if enable {
                        "Risky mode is ON. New and waiting approvals auto-approve, except self-edit code changes.".to_owned()
                    } else {
                        "Risky mode is OFF. Approvals are required again.".to_owned()
                    });
                    settings_text.set(String::new());
                    settings_tick.update(|n| *n += 1);
                }
                Err(error) => risky_msg.set(error),
            }
        });
    };
    let enable_risky = move |_| set_risky(true);
    let disable_risky = move |_| set_risky(false);

    let set_full_autonomous = move |enable: bool| {
        if enable {
            let confirmed = web_sys::window()
                .and_then(|window| {
                    window
                        .confirm_with_message(
                            "Turn on Full autonomous mode? Every approval gate will run automatically, including self-edit code changes, file writes, shell commands, custom tools and external actions. Hard safety blocks still apply. Only you can turn this off.",
                        )
                        .ok()
                })
                .unwrap_or(false);
            if !confirmed {
                return;
            }
        }
        full_msg.set(String::new());
        spawn_local(async move {
            let patch = if enable {
                json!({"risk": {"full_autonomous": true, "risky_mode": false}})
            } else {
                json!({"risk": {"full_autonomous": false}})
            };
            match api::patch("/api/v1/settings", patch).await {
                Ok(_) => {
                    full_msg.set(if enable {
                        "Full autonomous mode is ON. Every action auto-approves, including self-edit code changes. Hard safety blocks still apply.".to_owned()
                    } else {
                        "Full autonomous mode is OFF. Approvals are required again.".to_owned()
                    });
                    settings_text.set(String::new());
                    settings_tick.update(|n| *n += 1);
                }
                Err(error) => full_msg.set(error),
            }
        });
    };
    let enable_full = move |_| set_full_autonomous(true);
    let disable_full = move |_| set_full_autonomous(false);

    // Load the settings editor when the settings payload arrives.
    Effect::new(move |_| {
        if let Some(Ok(value)) = settings_data.get()
            && let Some(inner) = value.get("settings")
            && settings_text.get_untracked().is_empty()
        {
            settings_text.set(pretty(inner));
        }
    });

    Effect::new(move |_| {
        if let Some(Ok(value)) = settings_data.get()
            && let Some(profile) = value.get("settings").and_then(|inner| inner.get("profile"))
            && !profile_loaded.get_untracked()
        {
            profile_name.set(text(profile, "display_name"));
            profile_pronouns.set(text(profile, "pronouns"));
            profile_notes.set(text(profile, "notes"));
            profile_loaded.set(true);
        }
    });

    let save_profile = move |_| {
        let name = profile_name.get_untracked().trim().to_owned();
        if name.is_empty() {
            profile_msg.set("Your name is required.".to_owned());
            return;
        }
        let body = json!({
            "profile": {
                "display_name": name,
                "pronouns": profile_pronouns.get_untracked().trim(),
                "notes": profile_notes.get_untracked().trim(),
            }
        });
        profile_msg.set(String::new());
        spawn_local(async move {
            match api::patch("/api/v1/settings", body).await {
                Ok(_) => {
                    profile_msg.set("Profile saved. Agents will call you by this name.".to_owned());
                    settings_tick.update(|n| *n += 1);
                }
                Err(error) => profile_msg.set(error),
            }
        });
    };

    let reset_everything = move |_| {
        let confirmed = web_sys::window()
            .and_then(|window| {
                window
                    .confirm_with_message(
                        "Reset everything to defaults? This removes all other agents, and clears all chats, tasks, memory, jobs, projects, skills, artifacts, browser profiles and history. Settings and providers reset to defaults and you stay signed in. Backups are kept. This cannot be undone.",
                    )
                    .ok()
            })
            .unwrap_or(false);
        if !confirmed {
            return;
        }
        reset_msg.set(String::new());
        reset_running.set(true);
        spawn_local(async move {
            match api::post("/api/v1/system/reset", json!({})).await {
                Ok(_) => {
                    reset_msg.set("Everything was reset. Reloading…".to_owned());
                    if let Some(window) = web_sys::window() {
                        let _ = window.location().reload();
                    }
                }
                Err(error) => {
                    reset_running.set(false);
                    reset_msg.set(error);
                }
            }
        });
    };

    let save_settings = move |_| match serde_json::from_str::<Value>(&settings_text.get_untracked())
    {
        Ok(value) => spawn_local(async move {
            match api::patch("/api/v1/settings", value).await {
                Ok(_) => {
                    msg.set("Settings saved and audited.".to_owned());
                    settings_tick.update(|n| *n += 1);
                }
                Err(error) => msg.set(error),
            }
        }),
        Err(_) => msg.set("Settings must be valid JSON.".to_owned()),
    };

    view! {
        <div class="page">
            {page_head("You", "Settings", "Your profile, runtime status, preferences, encrypted secrets, backups, restore instructions, and local runner pairing.")}
            {move || {
                let risky = settings_data
                    .get()
                    .and_then(|result| result.ok())
                    .and_then(|value| value["settings"]["risk"]["risky_mode"].as_bool())
                    .unwrap_or(false);
                let full = settings_data
                    .get()
                    .and_then(|result| result.ok())
                    .and_then(|value| value["settings"]["risk"]["full_autonomous"].as_bool())
                    .unwrap_or(false);
                view! {
                    <section class="panel risky-panel" class:is-on=risky>
                        <div class="risky-copy">
                            <p class="eyebrow">"Your override"</p>
                            <h2 class="panel-title">
                                "Risky mode"
                                {if risky {
                                    view! { <span class="risky-badge is-on">"ON"</span> }.into_any()
                                } else {
                                    view! { <span class="risky-badge">"OFF"</span> }.into_any()
                                }}
                            </h2>
                            <p class="muted">
                                "Auto-approves every approval gate, including high and critical risk tools, with no questions asked. Waiting approvals are approved on the next worker tick. Self-edit code changes still need your approval; use Full autonomous mode for that. Hard-deny rules still block dangerous calls."
                            </p>
                            {notice(risky_msg)}
                        </div>
                        <div class="form-actions risky-action">
                            {if risky {
                                view! {
                                    <button type="button" class="ghost-button" on:click=disable_risky>
                                        "Turn off risky mode"
                                    </button>
                                }.into_any()
                            } else {
                                view! {
                                    <button type="button" class="primary-button danger-button" on:click=enable_risky>
                                        "Turn on risky mode"
                                    </button>
                                }.into_any()
                            }}
                        </div>
                    </section>
                    <section class="panel risky-panel" class:is-on=full>
                        <div class="risky-copy">
                            <p class="eyebrow">"No approval asks"</p>
                            <h2 class="panel-title">
                                "Full autonomous mode"
                                {if full {
                                    view! { <span class="risky-badge is-on">"ON"</span> }.into_any()
                                } else {
                                    view! { <span class="risky-badge">"OFF"</span> }.into_any()
                                }}
                            </h2>
                            <p class="muted">
                                "Auto-approves every approval gate with no questions asked, including the agent changing its own code (self-edit), file writes, shell commands, custom tools and external actions. Waiting approvals are approved on the next worker tick. Hard safety blocks still apply: protected paths, workspace escapes, private network rules and tool allowlists. Only you can turn this off."
                            </p>
                            {notice(full_msg)}
                        </div>
                        <div class="form-actions risky-action">
                            {if full {
                                view! {
                                    <button type="button" class="ghost-button" on:click=disable_full>
                                        "Turn off Full autonomous mode"
                                    </button>
                                }.into_any()
                            } else {
                                view! {
                                    <button type="button" class="primary-button danger-button" on:click=enable_full>
                                        "Turn on Full autonomous mode"
                                    </button>
                                }.into_any()
                            }}
                        </div>
                    </section>
                    <details class="panel danger-zone settings-details">
                        <summary><span class="panel-title">"Reset everything"</span></summary>
                        <div class="settings-body">
                            <p class="hint">"Returns the app to a fresh state. Removes every agent except a new default main agent. Clears all chats, tasks, memory, jobs, projects, skills, artifacts, browser profiles, linked devices and history. Resets settings and providers to defaults. You stay signed in. Backups are kept."</p>
                            <div class="form-actions">
                                <button
                                    type="button"
                                    class="primary-button danger-button"
                                    disabled=move || reset_running.get()
                                    on:click=reset_everything
                                >
                                    {move || if reset_running.get() { "Resetting…" } else { "Reset everything to defaults" }}
                                </button>
                            </div>
                            {notice(reset_msg)}
                        </div>
                    </details>
                }.into_any()
            }}
            <section class="panel" aria-label="Your profile">
                <div class="panel-head">
                    <h2 class="panel-title">"Your profile"</h2>
                </div>
                <p class="muted">"Agents see this name and call you by it instead of \"Owner\". Each agent can also change its own name and look in its chat under Customize."</p>
                <div class="form-grid">
                    <label class="field">
                        <span>"Your name"</span>
                        <input
                            type="text"
                            autocomplete="off"
                            placeholder="What should agents call you?"
                            prop:value=move || profile_name.get()
                            on:input=move |event| profile_name.set(event_target_value(&event))
                        />
                    </label>
                    <label class="field">
                        <span>"Pronouns (optional)"</span>
                        <input
                            type="text"
                            autocomplete="off"
                            placeholder="e.g. she/her, he/him, they/them"
                            prop:value=move || profile_pronouns.get()
                            on:input=move |event| profile_pronouns.set(event_target_value(&event))
                        />
                    </label>
                </div>
                {text_area("Notes about you (optional, shared with agents)", profile_notes, 3, "Preferences, how you like replies, project context…")}
                <div class="form-actions">
                    <button type="button" class="primary-button" on:click=save_profile>"Save profile"</button>
                </div>
                {notice(profile_msg)}
            </section>
            <div class="two-col two-col-wide">
                <details class="panel settings-details">
                    <summary><span class="panel-title">"System status"</span></summary>
                    <div class="settings-body">
                        <div class="form-actions">
                            <button type="button" class="ghost-button" on:click=move |_| status_tick.update(|n| *n += 1)>"Refresh status"</button>
                        </div>
                        {move || match status.get() {
                            None => loading(&None),
                            Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                            Some(Ok(value)) => view! {
                                <pre class="json-block">{pretty(&value)}</pre>
                            }.into_any(),
                        }}
                    </div>
                </details>
                <details class="panel settings-details">
                    <summary><span class="panel-title">"Settings JSON"</span></summary>
                    <div class="settings-body">
                        {text_area("Settings JSON", settings_text, 12, "{}")}
                        <p class="hint">"Includes time zone, quiet hours, notification categories, risk weights and bands, private-network policy, and proactive suggestions. Invalid values are rejected by the server."</p>
                        <div class="form-actions">
                            <button type="button" class="primary-button" on:click=save_settings>"Save settings"</button>
                            <button type="button" class="ghost-button" on:click=move |_| settings_text.set(String::new())>"Reload"</button>
                        </div>
                        {notice(msg)}
                    </div>
                </details>
            </div>
            <section class="panel">
                <div class="panel-head">
                    <h2 class="panel-title">"Backups"</h2>
                    <div class="form-actions">
                        <button type="button" class="primary-button" on:click=move |_| {
                            spawn_local(async move {
                                backup_msg.set("Creating backup…".to_owned());
                                match api::post("/api/v1/backups", json!({})).await {
                                    Ok(value) => {
                                        backup_msg.set(format!("Backup created: {}. Keep it off-device and keep AGENT_OS_MASTER_KEY separately.", text(&value, "filename")));
                                        backups_tick.update(|n| *n += 1);
                                    }
                                    Err(error) => backup_msg.set(error),
                                }
                            });
                        }>"Create backup"</button>
                        <button type="button" class="ghost-button" on:click=move |_| backups_tick.update(|n| *n += 1)>"Refresh"</button>
                    </div>
                </div>
                {notice(backup_msg)}
                {move || match backups.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return empty_state("No backups yet", "Create a backup before big changes. Keep it off-device."); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|backup| {
                                    let filename = text(&backup, "filename");
                                    let size = text(&backup, "size_bytes");
                                    let created = text(&backup, "created_at");
                                    let verify_name = filename.clone();
                                    let href = format!("/api/v1/backups/{filename}/download");
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{filename}</strong>
                                                <span class="muted">" · "{size}" bytes · "{created}</span>
                                            </div>
                                            <div class="form-actions">
                                                <button type="button" class="ghost-button" on:click=move |_| {
                                                    let target = verify_name.clone();
                                                    spawn_local(async move {
                                                        match api::post("/api/v1/backups/verify", json!({"filename": target})).await {
                                                            Ok(value) => backup_msg.set(if value["valid"] == true { "Backup archive and checksum are valid.".to_owned() } else { "Backup verification FAILED. Do not rely on this file.".to_owned() }),
                                                            Err(error) => backup_msg.set(error),
                                                        }
                                                    });
                                                }>"Verify"</button>
                                                <a class="ghost-button" href=href download>"Download"</a>
                                            </div>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
                <div class="boundary-note">
                    <div>
                        <strong>"Offline restore"</strong>
                        <p>"Stop the server, then run: agent-os-server restore /path/to/backup.tar.gz. The command validates the archive, checks the database, keeps a pre-restore copy, and swaps data into place. Secrets are not in backups; keep the master key and .env separately."</p>
                    </div>
                </div>
            </section>
            <details class="panel settings-details">
                <summary><span class="panel-title">"Local runners"</span></summary>
                <div class="settings-body">
                    <div class="form-actions">
                        <button type="button" class="primary-button" on:click=move |_| {
                            spawn_local(async move {
                                match api::post("/api/v1/runners/pairing", json!({})).await {
                                    Ok(value) => {
                                        pairing.set(format!("Pairing code (valid 10 minutes): {}\n\n{}", text(&value, "code"), text(&value, "instructions")));
                                        runners_tick.update(|n| *n += 1);
                                    }
                                    Err(error) => msg.set(error),
                                }
                            });
                        }>"Create pairing code"</button>
                        <button type="button" class="ghost-button" on:click=move |_| runners_tick.update(|n| *n += 1)>"Refresh"</button>
                    </div>
                {move || (!pairing.get().is_empty()).then(|| view! { <pre class="json-block">{move || pairing.get()}</pre> })}
                {move || match runners.get() {
                    None => loading(&None),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(value)) => {
                        let items = value["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() { return view! { <p class="muted">"No local runners paired yet. Create a pairing code, then run: agent-os-local-runner enroll &lt;server-url&gt; --code &lt;code&gt; --name &lt;device&gt; and agent-os-local-runner run on that machine."</p> }.into_any(); }
                        view! {
                            <div class="list">
                                {items.into_iter().map(|runner| {
                                    let id = text(&runner, "id");
                                    let device = text(&runner, "device_name");
                                    let runner_status = text(&runner, "status");
                                    let seen = text(&runner, "last_seen_at");
                                    let version = text(&runner, "version");
                                    let revoke_id = id.clone();
                                    view! {
                                        <div class="list-row">
                                            <div>
                                                <strong>{device}</strong>
                                                <span class="form-actions">{status_badge(&runner_status)}<span class="muted">"v"{version}" · last seen "{seen}</span></span>
                                            </div>
                                            <button type="button" class="ghost-button" on:click=move |_| {
                                                let target = revoke_id.clone();
                                                spawn_local(async move {
                                                    match api::post(&format!("/api/v1/runners/{target}/revoke"), json!({})).await {
                                                        Ok(_) => runners_tick.update(|n| *n += 1),
                                                        Err(error) => msg.set(error),
                                                    }
                                                });
                                            }>"Revoke"</button>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
                </div>
            </details>
        </div>
    }
    .into_any()
}
