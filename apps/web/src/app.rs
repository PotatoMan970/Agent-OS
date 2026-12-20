//! Agent OS application shell.
//!
//! The shell handles owner setup/login, navigation, global search, and
//! dispatch to the working module views in `views.rs`. Everything shown comes
//! from the live control plane.

use std::collections::HashSet;

use agent_os_contracts::APP_NAME;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

use crate::api;
use crate::pwa;
use crate::views;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Home,
    Dashboard,
    Network,
    Tasks,
    Agents,
    Jobs,
    Approvals,
    Projects,
    Skills,
    Memory,
    Providers,
    Artifacts,
    Tools,
    ToolRunner,
    Inbox,
    Activity,
    Settings,
}

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Dashboard => "Dashboard",
            Self::Network => "Network",
            Self::Tasks => "Tasks",
            Self::Agents => "Agents",
            Self::Jobs => "Jobs",
            Self::Approvals => "Approvals",
            Self::Projects => "Projects",
            Self::Skills => "Skills",
            Self::Memory => "Memory",
            Self::Providers => "Models & providers",
            Self::Artifacts => "Artifacts",
            Self::Tools => "Tools",
            Self::ToolRunner => "Tool runner",
            Self::Inbox => "Inbox",
            Self::Activity => "Activity & audit",
            Self::Settings => "Settings",
        }
    }

    pub fn group_label(self) -> &'static str {
        match self {
            Self::Home | Self::Dashboard => "Overview",
            Self::Projects | Self::Tasks | Self::Jobs | Self::Agents => "Workspace",
            Self::Memory | Self::Skills | Self::Providers | Self::Tools | Self::ToolRunner => {
                "Intelligence"
            }
            Self::Network | Self::Approvals | Self::Inbox | Self::Activity => "Operations",
            Self::Artifacts | Self::Settings => "System",
        }
    }

    fn short(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Dashboard => "Dashboard",
            Self::Network => "Network",
            Self::Tasks => "Tasks",
            Self::Agents => "Agents",
            Self::Jobs => "Jobs",
            Self::Approvals => "Approvals",
            Self::Projects => "Projects",
            Self::Skills => "Skills",
            Self::Memory => "Memory",
            Self::Providers => "Models",
            Self::Artifacts => "Artifacts",
            Self::Tools => "Tools",
            Self::ToolRunner => "Run tools",
            Self::Inbox => "Inbox",
            Self::Activity => "Activity",
            Self::Settings => "Settings",
        }
    }
}

struct NavGroup {
    label: &'static str,
    pages: &'static [Page],
}

const NAV_GROUPS: &[NavGroup] = &[
    NavGroup {
        label: "Overview",
        pages: &[Page::Home, Page::Dashboard],
    },
    NavGroup {
        label: "Workspace",
        pages: &[Page::Projects, Page::Tasks, Page::Jobs, Page::Agents],
    },
    NavGroup {
        label: "Intelligence",
        pages: &[
            Page::Memory,
            Page::Skills,
            Page::Providers,
            Page::Tools,
            Page::ToolRunner,
        ],
    },
    NavGroup {
        label: "Operations",
        pages: &[Page::Network, Page::Approvals, Page::Inbox, Page::Activity],
    },
    NavGroup {
        label: "System",
        pages: &[Page::Artifacts, Page::Settings],
    },
];

fn nav_icon(page: Page) -> AnyView {
    let body: AnyView = match page {
        Page::Home => view! {
            <g><path d="M3 10.5 12 3l9 7.5" /><path d="M5 9.5V21h5v-6h4v6h5V9.5" /></g>
        }
        .into_any(),
        Page::Dashboard => view! {
            <g><rect x="3" y="3" width="7" height="9" rx="1.5" /><rect x="14" y="3" width="7" height="5" rx="1.5" /><rect x="14" y="12" width="7" height="9" rx="1.5" /><rect x="3" y="16" width="7" height="5" rx="1.5" /></g>
        }
        .into_any(),
        Page::Network => view! {
            <g><circle cx="12" cy="5" r="2.5" /><circle cx="5" cy="18" r="2.5" /><circle cx="19" cy="18" r="2.5" /><path d="M12 7.5 6 15.8M12 7.5l6 8.3M7.5 18h9" /></g>
        }
        .into_any(),
        Page::Tasks => view! {
            <g><rect x="4" y="4" width="16" height="16" rx="3" /><path d="m8 12 2.5 2.5L16 9" /></g>
        }
        .into_any(),
        Page::Agents => view! {
            <g><rect x="4" y="8" width="16" height="12" rx="3" /><path d="M12 4v4M9 13h.01M15 13h.01M9 17h6" /></g>
        }
        .into_any(),
        Page::Jobs => view! {
            <g><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></g>
        }
        .into_any(),
        Page::Approvals => view! {
            <g><path d="M12 3 5 6v5c0 4.5 3 7.8 7 10 4-2.2 7-5.5 7-10V6l-7-3Z" /><path d="m9 12 2 2 4-4" /></g>
        }
        .into_any(),
        Page::Projects => view! {
            <g><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z" /></g>
        }
        .into_any(),
        Page::Skills => view! {
            <g><path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20" /><path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2Z" /><path d="M9 7h6M9 11h4" /></g>
        }
        .into_any(),
        Page::Memory => view! {
            <g><ellipse cx="12" cy="5" rx="8" ry="3" /><path d="M4 5v6c0 1.7 3.6 3 8 3s8-1.3 8-3V5" /><path d="M4 11v6c0 1.7 3.6 3 8 3s8-1.3 8-3v-6" /></g>
        }
        .into_any(),
        Page::Providers => view! {
            <g><rect x="6" y="6" width="12" height="12" rx="2.5" /><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4" /></g>
        }
        .into_any(),
        Page::Artifacts => view! {
            <g><path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9l-6-6Z" /><path d="M14 3v6h6M8 13h8M8 17h5" /></g>
        }
        .into_any(),
        Page::Tools => view! {
            <g><path d="M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18v3h3l6.3-6.3a4 4 0 0 0 5.4-5.4l-2.5 2.5-2.1-2.1 2.6-2.4Z" /></g>
        }
        .into_any(),
        Page::ToolRunner => view! {
            <g><rect x="3" y="4" width="18" height="16" rx="2.5" /><path d="m7 9 3 3-3 3M13 15h4" /></g>
        }
        .into_any(),
        Page::Inbox => view! {
            <g><path d="M5.5 5h13L22 12v7H2v-7l3.5-7Z" /><path d="M22 12h-6l-2 3h-4l-2-3H2" /></g>
        }
        .into_any(),
        Page::Activity => view! {
            <g><path d="M3 12h4l3 8 4-16 3 8h4" /></g>
        }
        .into_any(),
        Page::Settings => view! {
            <g><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-2.9 1.2V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-2.9-1.2l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1A1.7 1.7 0 0 0 3.1 14H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.2-2.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1A1.7 1.7 0 0 0 10 3.1V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 2.9 1.2l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1A1.7 1.7 0 0 0 20.9 10H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" /></g>
        }
        .into_any(),
    };
    view! {
        <svg class="nav-icon-svg" viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{body}</svg>
    }
    .into_any()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthState {
    Loading,
    Setup,
    Login,
    Ready,
}

fn auth_input(
    label: &str,
    value: RwSignal<String>,
    kind: &'static str,
    autocomplete: &'static str,
) -> AnyView {
    view! {
        <label class="field">
            <span>{label}</span>
            <input
                type=kind
                autocomplete=autocomplete
                prop:value=move || value.get()
                on:input=move |ev| value.set(event_target_value(&ev))
            />
        </label>
    }
    .into_any()
}

fn auth_panel(auth: RwSignal<AuthState>, error: RwSignal<String>) -> AnyView {
    let password = RwSignal::new(String::new());
    let setup_token = RwSignal::new(String::new());
    let busy = RwSignal::new(false);

    let setup = move |_| {
        if busy.get_untracked() {
            return;
        }
        let mut body = json!({"password": password.get_untracked()});
        if !setup_token.get_untracked().trim().is_empty() {
            body["setup_token"] = json!(setup_token.get_untracked());
        }
        busy.set(true);
        error.set(String::new());
        spawn_local(async move {
            match api::post("/api/v1/auth/setup", body).await {
                Ok(value) => {
                    if let Some(token) = value["csrf_token"].as_str() {
                        api::set_csrf(token);
                    }
                    password.set(String::new());
                    auth.set(AuthState::Ready);
                }
                Err(message) => error.set(message),
            }
            busy.set(false);
        });
    };

    let login = move |_| {
        if busy.get_untracked() {
            return;
        }
        let body = json!({"password": password.get_untracked()});
        busy.set(true);
        error.set(String::new());
        spawn_local(async move {
            match api::post("/api/v1/auth/login", body).await {
                Ok(value) => {
                    if let Some(token) = value["csrf_token"].as_str() {
                        api::set_csrf(token);
                    }
                    password.set(String::new());
                    auth.set(AuthState::Ready);
                }
                Err(message) => error.set(message),
            }
            busy.set(false);
        });
    };

    let state = auth.get();
    let is_setup = state == AuthState::Setup;
    view! {
        <div class="auth-screen">
            <section class="auth-card">
                <div class="brand">
                    <span class="brand-mark" aria-hidden="true">
                        <span class="brand-ring"></span>
                        <span class="brand-core"></span>
                    </span>
                    <span class="brand-copy">
                        <span class="brand-name">"Agent OS"</span>
                        <span class="brand-tag">"Single-owner agent operating system"</span>
                    </span>
                </div>
                <h1>{if is_setup { "Create the owner account" } else { "Sign in" }}</h1>
                <p class="lede">
                    {if is_setup {
                        "This first run creates the only owner account and the main orchestrator. Use a passphrase of at least 12 characters. In production, enter the setup token printed when the server started."
                    } else {
                        "Enter the owner passphrase to unlock this Agent OS instance. There is no public sign-up."
                    }}
                </p>
                {auth_input("Passphrase", password, "password", "current-password")}
                {move || (auth.get() == AuthState::Setup).then(|| auth_input("Setup token (production only)", setup_token, "password", "off"))}
                {move || (!error.get().is_empty()).then(|| view! {
                    <div class="form-error" role="alert">{move || error.get()}</div>
                })}
                <div class="form-actions">
                    <button
                        type="button"
                        class="primary-button"
                        disabled=move || busy.get()
                        on:click=move |ev| {
                            if auth.get_untracked() == AuthState::Setup {
                                setup(ev);
                            } else {
                                login(ev);
                            }
                        }
                    >
                        {move || if busy.get() { "Working…" } else if auth.get() == AuthState::Setup { "Create owner and sign in" } else { "Sign in" }}
                    </button>
                </div>
                <p class="hint">"Sessions use HttpOnly cookies. State changes require the session CSRF token. All data stays on this server."</p>
            </section>
        </div>
    }
    .into_any()
}

fn live_browser_agent() -> Option<String> {
    let window = web_sys::window()?;
    let location = window.location();
    let path = location.pathname().ok()?;
    if path.trim_end_matches('/') != "/live-browser" {
        return None;
    }
    let search = location.search().ok()?;
    search.trim_start_matches('?').split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        if key == "agent" {
            Some(String::from(js_sys::decode_uri_component(value).ok()?))
        } else {
            None
        }
    })
}

#[component]
pub fn App() -> impl IntoView {
    let auth = RwSignal::new(AuthState::Loading);
    let live_browser = live_browser_agent();
    let auth_error = RwSignal::new(String::new());
    let page = RwSignal::new(Page::Home);
    let nav_open = RwSignal::new(false);
    let collapsed_groups = RwSignal::new(HashSet::<&'static str>::new());
    let online = RwSignal::new(pwa::is_online());
    let update_ready = RwSignal::new(false);
    let sw_status = RwSignal::new("Checking".to_owned());
    let install_available = RwSignal::new(false);
    let search_q = RwSignal::new(String::new());
    let search_results = RwSignal::new(None::<Result<serde_json::Value, String>>);
    let search_open = RwSignal::new(false);

    pwa::setup_service_worker(update_ready, sw_status);
    pwa::setup_install_prompt(install_available);

    spawn_local(async move {
        match api::get("/api/v1/auth/status").await {
            Ok(value) => {
                if value["configured"] == false {
                    auth.set(AuthState::Setup);
                } else if value["authenticated"] == true {
                    if let Some(token) = value["csrf_token"].as_str() {
                        api::set_csrf(token);
                    }
                    auth.set(AuthState::Ready);
                } else {
                    auth.set(AuthState::Login);
                }
            }
            Err(message) => {
                auth_error.set(message);
                auth.set(AuthState::Login);
            }
        }
    });

    if let Some(window) = web_sys::window() {
        let on_online =
            wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
                online.set(true);
            });
        if window
            .add_event_listener_with_callback(
                "online",
                wasm_bindgen::JsCast::unchecked_ref(on_online.as_ref()),
            )
            .is_ok()
        {
            on_online.forget();
        }
        let on_offline =
            wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
                online.set(false);
            });
        if window
            .add_event_listener_with_callback(
                "offline",
                wasm_bindgen::JsCast::unchecked_ref(on_offline.as_ref()),
            )
            .is_ok()
        {
            on_offline.forget();
        }
    }

    Effect::new(move |_| {
        if let Some(document) = web_sys::window().and_then(|window| window.document()) {
            document.set_title(&format!("{} · {}", page.get().title(), APP_NAME));
        }
    });

    let run_search = move || {
        let q = search_q.get_untracked();
        if q.trim().is_empty() {
            return;
        }
        let encoded = String::from(js_sys::encode_uri_component(&q));
        search_open.set(true);
        search_results.set(None);
        spawn_local(async move {
            let result = api::get(&format!("/api/v1/search?q={encoded}&limit=5")).await;
            search_results.set(Some(result));
        });
    };

    let logout = move |_| {
        spawn_local(async move {
            let _ = api::post("/api/v1/auth/logout", json!({})).await;
            api::clear_csrf();
            auth.set(AuthState::Login);
        });
    };

    view! {
        <a class="skip-link" href="#main-content">"Skip to content"</a>
        {move || match auth.get() {
            AuthState::Loading => view! {
                <div class="auth-screen"><section class="auth-card"><h1>"Contacting Agent OS…"</h1></section></div>
            }.into_any(),
            AuthState::Setup | AuthState::Login => auth_panel(auth, auth_error),
            AuthState::Ready => {
                if let Some(agent_id) = live_browser.clone() {
                    return crate::home::live_browser_page(agent_id).into_any();
                }
                let open = nav_open;
                view! {
                    <div class="app-shell" class:nav-open=move || open.get()>
                        <aside id="primary-navigation" class="sidebar" aria-label="Primary navigation">
                            <div class="brand">
                                <span class="brand-mark" aria-hidden="true">
                                    <span class="brand-ring"></span>
                                    <span class="brand-core"></span>
                                </span>
                                <span class="brand-copy">
                                    <span class="brand-name">"Agent OS"</span>
                                    <span class="brand-tag">"Agent control plane"</span>
                                </span>
                            </div>
                            <nav class="sidebar-nav" aria-label="Modules">
                                {NAV_GROUPS.iter().map(|group| {
                                    let label = group.label;
                                    let is_collapsed = move || collapsed_groups.get().contains(label);
                                    view! {
                                        <section class="nav-group">
                                            <button
                                                type="button"
                                                class="nav-group-toggle"
                                                aria-expanded=move || if is_collapsed() { "false" } else { "true" }
                                                on:click=move |_| {
                                                    collapsed_groups.update(|set| {
                                                        if !set.remove(label) {
                                                            set.insert(label);
                                                        }
                                                    });
                                                }
                                            >
                                                <span class="nav-label">{label}</span>
                                                <svg class="nav-chevron" class:is-collapsed=move || is_collapsed() viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
                                            </button>
                                            <ul class="nav-list" class:is-collapsed=move || is_collapsed()>
                                                {group.pages.iter().map(|target| {
                                                    let target = *target;
                                                    view! {
                                                        <li>
                                                            <button
                                                                type="button"
                                                                class="nav-item"
                                                                class:active=move || page.get() == target
                                                                aria-current=move || if page.get() == target { "page" } else { "false" }
                                                                on:click=move |_| {
                                                                    page.set(target);
                                                                    nav_open.set(false);
                                                                    search_open.set(false);
                                                                }
                                                            >
                                                                {nav_icon(target)}
                                                                <span class="nav-copy">
                                                                    <span class="nav-title">{target.short()}</span>
                                                                </span>
                                                            </button>
                                                        </li>
                                                    }
                                                }).collect_view()}
                                            </ul>
                                        </section>
                                    }
                                }).collect_view()}
                            </nav>
                            <div class="sidebar-foot">
                                <span class="status-dot" class:is-ok=move || online.get() class:is-bad=move || !online.get()></span>
                                <span>{move || if online.get() { "Connected to server" } else { "Offline shell" }}</span>
                            </div>
                        </aside>
                        <button type="button" class="sidebar-scrim" aria-label="Close navigation" tabindex="-1" on:click=move |_| nav_open.set(false)></button>
                        <div class="main">
                            <header class="topbar">
                                <div class="topbar-left">
                                    <button type="button" class="menu-button" aria-label="Open navigation" aria-controls="primary-navigation" aria-expanded=move || if nav_open.get() { "true" } else { "false" } on:click=move |_| nav_open.set(true)>
                                        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h16" /></svg>
                                    </button>
                                    <nav class="crumbs" aria-label="Breadcrumb">
                                        <span class="crumb-group">{move || page.get().group_label()}</span>
                                        <span class="crumb-sep" aria-hidden="true">"/"</span>
                                        <span class="crumb-page">{move || page.get().title()}</span>
                                    </nav>
                                </div>
                                <div class="topbar-actions">
                                    <div class="search-box">
                                        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7" /><path d="m20 20-3.5-3.5" /></svg>
                                        <input
                                            type="search"
                                            class="search-input"
                                            placeholder="Search…"
                                            aria-label="Global search"
                                            prop:value=move || search_q.get()
                                            on:input=move |ev| search_q.set(event_target_value(&ev))
                                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                                if ev.key() == "Enter" {
                                                    ev.prevent_default();
                                                    run_search();
                                                }
                                            }
                                        />
                                    </div>
                                    <button type="button" class="ghost-button topbar-search-button" on:click=move |_| run_search()>"Search"</button>
                                    {move || install_available.get().then(|| view! {
                                        <button type="button" class="ghost-button" on:click=move |_| pwa::prompt_install()>"Install app"</button>
                                    })}
                                    <button type="button" class="ghost-button" on:click=move |_| logout(())>"Sign out"</button>
                                </div>
                            </header>
                            <main id="main-content" class="content" tabindex="-1">
                                {move || (!online.get()).then(|| view! {
                                    <div class="banner banner-offline" role="status">
                                        <strong>"You are offline."</strong>
                                        <span> " The shell is available. Live control-plane data returns when the connection returns."</span>
                                    </div>
                                })}
                                {move || update_ready.get().then(|| view! {
                                    <div class="banner banner-update" role="status">
                                        <strong>"A new shell is ready."</strong>
                                        <button type="button" class="banner-action" on:click=move |_| pwa::apply_update()>"Refresh now"</button>
                                    </div>
                                })}
                                {move || search_open.get().then(|| view! {
                                    <section class="panel search-panel">
                                        <div class="panel-head">
                                            <h2 class="panel-title">{move || format!("Search results for \"{}\"", search_q.get())}</h2>
                                            <button type="button" class="ghost-button" on:click=move |_| search_open.set(false)>"Close"</button>
                                        </div>
                                        {move || match search_results.get() {
                                            None => view! { <p class="muted">"Searching…"</p> }.into_any(),
                                            Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                                            Some(Ok(value)) => {
                                                let sections = value["sections"].as_array().cloned().unwrap_or_default();
                                                if sections.is_empty() {
                                                    view! { <p class="muted">"No matches."</p> }.into_any()
                                                } else {
                                                    view! {
                                                        <div class="list">
                                                            {sections.into_iter().map(|section| {
                                                                let label = views::text(&section, "label");
                                                                let items = section["items"].as_array().cloned().unwrap_or_default();
                                                                view! {
                                                                    <div class="list-row">
                                                                        <strong>{label}</strong>
                                                                        {items.into_iter().map(|item| {
                                                                            let title = views::text(&item, "title");
                                                                            let subtitle = views::text(&item, "subtitle");
                                                                            let link = views::text(&item, "deep_link");
                                                                            view! {
                                                                                <div class="result-row">
                                                                                    <span>{title}</span>
                                                                                    <span class="muted">" · "{subtitle}" · "{link}</span>
                                                                                </div>
                                                                            }
                                                                        }).collect_view()}
                                                                    </div>
                                                                }
                                                            }).collect_view()}
                                                        </div>
                                                    }.into_any()
                                                }
                                            }
                                        }}
                                    </section>
                                })}
                                {move || match page.get() {
                                    Page::Home => crate::home::home().into_any(),
                                    Page::Dashboard => views::overview().into_any(),
                                    Page::Network => views::network().into_any(),
                                    Page::Tasks => views::tasks().into_any(),
                                    Page::Agents => views::agents().into_any(),
                                    Page::Jobs => views::jobs().into_any(),
                                    Page::Approvals => views::approvals().into_any(),
                                    Page::Projects => views::projects().into_any(),
                                    Page::Skills => views::skills().into_any(),
                                    Page::Memory => views::memory().into_any(),
                                    Page::Providers => views::providers().into_any(),
                                    Page::Artifacts => views::artifacts().into_any(),
                                    Page::Tools => views::tools().into_any(),
                                    Page::ToolRunner => views::tool_runner().into_any(),
                                    Page::Inbox => views::inbox(sw_status).into_any(),
                                    Page::Activity => views::activity().into_any(),
                                    Page::Settings => views::settings().into_any(),
                                }}
                            </main>
                            <footer class="footer">
                                <span>"Agent OS · local control plane"</span>
                                <span class="footer-mono">{format!("Rust · v{}", env!("CARGO_PKG_VERSION"))}</span>
                            </footer>
                        </div>
                    </div>
                }.into_any()
            }
        }}
    }
}
