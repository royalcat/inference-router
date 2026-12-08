//! Application shell: sidebar, header, theme controls and page chrome.
//!
//! Signed-out pages get a centered brand layout; signed-in pages get the full
//! console. The theme is applied before first paint by `THEME_SCRIPT`, so the
//! page never flashes the wrong color scheme.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::icon::{self, IconData};
use topcoat::router::request::original_uri;
use topcoat::router::{Slot, layout};
use topcoat::view::{
    Child, Unescaped, View, ViewExt, attributes, class, component, error_boundary, view,
};

use crate::sessions::current;
use crate::ui::WebApp;
use crate::ui::components::{ButtonSize, ButtonVariant, button, button_variants, error_card};
use crate::ui::error::{error_details, is_response_error};
use crate::ui::fonts::GEIST;
use crate::ui::icons::feather;

/// Runs in `<head>` before the stylesheet paints. Dark is the default; a stored
/// choice wins.
const THEME_SCRIPT: &str = "(function(){var t=null;try{t=localStorage.getItem('inference-router-theme')}catch(e){}var dark=true;if(t){dark=t==='dark'}if(dark){document.documentElement.classList.add('dark')}else{document.documentElement.classList.remove('dark')}})();";

/// Flips the `dark` class and persists the choice.
const THEME_TOGGLE_JS: &str = "(function(){var h=document.documentElement;if(h.classList.contains('dark')){h.classList.remove('dark');localStorage.setItem('inference-router-theme','light')}else{h.classList.add('dark');localStorage.setItem('inference-router-theme','dark')}})();";

/// Copy-to-clipboard, toast and submit-confirmation helpers.
///
/// Delegated listeners keep the pages free of inline handlers: any element with
/// `data-copy` copies its value, and any form with `data-confirm` asks first.
const PAGE_SCRIPTS: &str = r#"
function showToast(message){var el=document.createElement('div');el.className='toast-pill';el.textContent=message;document.body.appendChild(el);setTimeout(function(){if(el.parentNode){el.parentNode.removeChild(el)}},2500)}
function copyText(value){function done(){showToast('Copied to clipboard')}function fallback(){var area=document.createElement('textarea');area.value=value;area.style.position='fixed';area.style.opacity='0';document.body.appendChild(area);area.select();try{document.execCommand('copy');done()}catch(e){}document.body.removeChild(area)}if(navigator.clipboard&&window.isSecureContext){navigator.clipboard.writeText(value).then(done,function(){fallback()})}else{fallback()}}
document.addEventListener('click',function(event){if(!(event.target instanceof Element)){return}var target=event.target.closest('[data-copy]');if(!target){return}event.preventDefault();copyText(target.getAttribute('data-copy'))});
document.addEventListener('click',function(event){if(!(event.target instanceof Element)){return}var menu=document.querySelector('details.mobile-menu[open]');if(menu&&!menu.contains(event.target)){menu.removeAttribute('open')}});
document.addEventListener('click',function(event){if(!(event.target instanceof Element)){return}var trigger=event.target.closest('[data-open]');if(!trigger){return}var target=document.getElementById(trigger.getAttribute('data-open'));if(!target){return}if(target.tagName==='DETAILS'){target.open=true}else if(target.tagName==='DIALOG'&&typeof target.showModal==='function'&&!target.open){event.preventDefault();target.showModal()}});
document.addEventListener('click',function(event){if(!(event.target instanceof Element)){return}var closer=event.target.closest('[data-dialog-close]');if(closer){var dialog=closer.closest('dialog');if(dialog){dialog.close()}return}var dialog=event.target.closest('dialog[open]');if(dialog&&event.target===dialog){dialog.close()}});
document.querySelectorAll('dialog[data-dialog-auto-open]').forEach(function(dialog){if(!dialog.open&&typeof dialog.showModal==='function'){dialog.showModal()}});
(function(){var id=location.hash.slice(1);if(!id){return}var target=document.getElementById(id);if(!target){return}if(target.tagName==='DETAILS'){target.open=true}else if(target.tagName==='DIALOG'&&typeof target.showModal==='function'&&!target.open){target.showModal()}})();
document.addEventListener('submit',function(event){var form=event.target;if(form&&form.matches&&form.matches('[data-confirm]')&&!window.confirm(form.getAttribute('data-confirm'))){event.preventDefault()}});
(function(){function elapsed(ms){if(ms>=1000){return (ms/1000).toFixed(1)+'s'}return Math.max(0,Math.round(ms))+'ms'}function tick(){var now=Date.now();document.querySelectorAll('[data-elapsed-since]').forEach(function(el){var since=Number(el.getAttribute('data-elapsed-since'));if(isFinite(since)){el.textContent=elapsed(now-since)}})}tick();setInterval(tick,1000)})();
"#;

/// Archive-route favicon as an inline SVG data URI.
const FAVICON: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%2371717a' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'%3E%3Ccircle cx='6' cy='19' r='3'/%3E%3Ccircle cx='18' cy='5' r='3'/%3E%3Cpath d='M6 16V9a4 4 0 0 1 4-4h5'/%3E%3C/svg%3E";

/// A sidebar or mobile-menu navigation row.
#[component]
async fn nav_link(
    cx: &Cx,
    #[into] href: String,
    #[into] label: String,
    icon: IconData,
    active: bool,
) -> Result<impl View> {
    Ok(view! {
        <a
            href=(href)
            aria-current=(active.then_some("page"))
            class=(class!(
                "flex items-center gap-2.5 rounded-md px-2.5 py-2 text-sm font-medium transition-colors",
                "focus-visible:ring-2 focus-visible:ring-sidebar-ring focus-visible:outline-none",
                "text-muted-foreground hover:bg-sidebar-accent hover:text-sidebar-accent-foreground" if !active,
                "bg-sidebar-accent text-sidebar-accent-foreground" if active,
            ))
        >
            icon::icon(data: icon, attrs: attributes! { class="size-4" })
            (label)
        </a>
    })
}

/// The grouped navigation, shared by the desktop sidebar and mobile menu.
#[component]
async fn nav_sections(cx: &Cx, #[into] path: String, admin: bool) -> Result<impl View> {
    Ok(view! {
        <div class="space-y-4">
            <div>
                <p class="nav-label">"Workspace"</p>
                <div class="space-y-1">
                    nav_link(href: "/", label: "Dashboard", icon: feather::LAYOUT, active: path == "/")
                    nav_link(href: "/models", label: "Models", icon: feather::BOX, active: path.starts_with("/models"))
                    nav_link(href: "/requests", label: "Requests", icon: feather::LIST, active: path.starts_with("/requests"))
                    nav_link(href: "/tokens", label: "API tokens", icon: feather::KEY, active: path.starts_with("/tokens"))
                    nav_link(href: "/batches", label: "Batch jobs", icon: feather::LAYERS, active: path.starts_with("/batches"))
                </div>
            </div>
            if admin {
                <div>
                    <p class="nav-label">"Administration"</p>
                    <div class="space-y-1">
                        nav_link(href: "/users", label: "Users", icon: feather::USERS, active: path.starts_with("/users"))
                    </div>
                </div>
                <div>
                    <p class="nav-label">"Configuration"</p>
                    <div class="space-y-1">
                        nav_link(href: "/routing", label: "Routing", icon: feather::SLIDERS, active: path.starts_with("/routing"))
                        nav_link(href: "/settings", label: "Settings", icon: feather::SETTINGS, active: path.starts_with("/settings"))
                    </div>
                </div>
            }
        </div>
    })
}

/// A theme toggle button for the sidebar and mobile menu.
#[component]
async fn theme_toggle(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <button
            type="button"
            onclick=(THEME_TOGGLE_JS)
            class=(class!(
                button_variants(ButtonVariant::Ghost, ButtonSize::Sm),
                "w-full justify-start text-muted-foreground",
            ))
        >
            <span class="theme-icon-sun">icon::icon(data: feather::SUN, attrs: attributes! { class="size-4" })</span>
            <span class="theme-icon-moon">icon::icon(data: feather::MOON, attrs: attributes! { class="size-4" })</span>
            "Toggle theme"
        </button>
    })
}

/// "Overview / Dashboard" from the request path.
fn section(path: &str) -> (&'static str, &'static str) {
    if path == "/" {
        ("Workspace", "Dashboard")
    } else if path.starts_with("/models") {
        ("Workspace", "Models")
    } else if path.starts_with("/requests") {
        ("Workspace", "Requests")
    } else if path.starts_with("/tokens") {
        ("Workspace", "API tokens")
    } else if path.starts_with("/batches") {
        ("Workspace", "Batch jobs")
    } else if path.starts_with("/users") {
        ("Administration", "Users")
    } else if path.starts_with("/routing") {
        ("Configuration", "Routing")
    } else if path.starts_with("/settings") {
        ("Configuration", "Settings")
    } else {
        ("Console", "inference-router")
    }
}

/// Wrap page content in the shell's branded error boundary.
#[component]
async fn page_content(cx: &Cx, #[default] child: Child<'_>) -> Result<impl View> {
    Ok(view! {
        error_boundary(
            fallback: |error| {
                if is_response_error(&error) {
                    return Err(error);
                }
                let (status, title, message) = error_details(&error);
                Ok(view! {
                    (status)
                    error_card(status: status.as_u16(), title: title, message: message)
                })
            },
            (child)
        )
    })
}

#[layout("/")]
pub async fn shell(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let signed_in = current(cx, &app.store).await?;
    let path = original_uri(cx).path().to_string();
    let (section_name, page_title) = section(&path);

    if let Some(user) = &signed_in {
        let admin = user.is_admin();
        let display_name = if user.name.trim().is_empty() {
            user.email.clone()
        } else {
            user.name.clone()
        };
        let display_email = user.email.clone();
        let show_email = display_name != display_email;
        let user_secondary = if show_email {
            display_email
        } else if admin {
            "Administrator".to_string()
        } else {
            "User".to_string()
        };
        let initial = display_name
            .chars()
            .next()
            .map(|character| character.to_ascii_uppercase())
            .unwrap_or('?')
            .to_string();

        return Ok(view! {
            <!DOCTYPE html>
            <html lang="en" class="dark">
                <head>
                    <meta charset="utf-8">
                    <meta name="viewport" content="width=device-width, initial-scale=1">
                    <title>(format!("{page_title} · inference-router"))</title>
                    <link rel="icon" href=(FAVICON)>
                    <script>(Unescaped::new_unchecked(THEME_SCRIPT))</script>
                    topcoat::dev::script()
                    topcoat::runtime::script()
                    topcoat::font::link(font: GEIST)
                    <link rel="stylesheet" href=(crate::ui::STYLESHEET)>
                </head>
                <body class="min-h-screen bg-background font-sans text-foreground">
                    <div class="flex min-h-screen w-full">
                        <aside class="sticky top-0 hidden h-screen w-60 shrink-0 flex-col border-r border-sidebar-border bg-sidebar text-sidebar-foreground lg:flex">
                            <a href="/" class="flex items-center gap-2.5 border-b border-sidebar-border px-4 py-4">
                                <span class="flex size-9 shrink-0 items-center justify-center rounded-lg bg-primary text-primary-foreground">
                                    icon::icon(data: feather::GIT_BRANCH, attrs: attributes! { class="size-4" })
                                </span>
                                <span class="flex min-w-0 flex-col leading-none">
                                    <span class="truncate font-semibold">"inference-router"</span>
                                    <span class="mt-1 text-xs text-muted-foreground">"Gateway"</span>
                                </span>
                            </a>
                            <nav class="flex-1 overflow-y-auto px-3 py-4">
                                nav_sections(path: path.clone(), admin: admin)
                            </nav>
                            <div class="border-t border-sidebar-border p-3">
                                theme_toggle()
                                <div class="mt-1 flex items-center gap-2.5 rounded-lg px-2 py-2">
                                    <span class="flex size-8 shrink-0 items-center justify-center rounded-full bg-sidebar-accent text-xs font-semibold text-sidebar-accent-foreground">(initial.clone())</span>
                                    <div class="min-w-0">
                                        <p class="truncate text-sm font-medium">(display_name)</p>
                                        <p class="truncate text-xs text-muted-foreground">(user_secondary)</p>
                                    </div>
                                </div>
                            </div>
                        </aside>
                        <div class="flex min-w-0 flex-1 flex-col">
                            <header class="sticky top-0 z-20 flex h-14 shrink-0 items-center gap-3 border-b border-border bg-background/95 px-4 backdrop-blur lg:px-8">
                                <div class="relative lg:hidden">
                                    <details class="mobile-menu group">
                                        <summary class=(class!(
                                            button_variants(ButtonVariant::Outline, ButtonSize::Icon),
                                            "list-none [&::-webkit-details-marker]:hidden",
                                        )) aria-label="Open navigation">
                                            icon::icon(data: feather::MENU, attrs: attributes! { class="size-4" })
                                        </summary>
                                        <div class="absolute top-full left-0 z-30 mt-2 w-72 rounded-xl border border-border bg-popover p-3 text-popover-foreground shadow-sm">
                                            nav_sections(path: path.clone(), admin: admin)
                                            <div class="mt-3 border-t border-border pt-3">
                                                theme_toggle()
                                            </div>
                                        </div>
                                    </details>
                                </div>
                                <div class="hidden items-center gap-2 text-sm text-muted-foreground sm:flex">
                                    <span>(section_name)</span>
                                    <span class="text-muted-foreground/40">"/"</span>
                                    <span class="font-medium text-foreground">(page_title)</span>
                                </div>
                                <div class="ml-auto flex items-center gap-2">
                                    <span class="hidden items-center gap-2 rounded-full border border-border px-3 py-1 font-mono text-xs text-muted-foreground sm:inline-flex">
                                        <span class="size-1.5 rounded-full bg-emerald-500"></span>
                                        "/v1"
                                    </span>
                                    <span class="flex size-8 items-center justify-center rounded-full bg-foreground/5 text-xs font-semibold lg:hidden">(initial.clone())</span>
                                    <form method="post" action="/logout">
                                        button(
                                            variant: ButtonVariant::Ghost,
                                            size: ButtonSize::Icon,
                                            attrs: attributes! { type="submit" title="Sign out" aria-label="Sign out" },
                                            icon::icon(data: feather::LOG_OUT, attrs: attributes! { class="size-4" })
                                        )
                                    </form>
                                </div>
                            </header>
                            <main class="mx-auto w-full max-w-[1400px] flex-1 px-4 py-6 lg:px-8 lg:py-8">page_content((slot))</main>
                        </div>
                    </div>
                    <script>(Unescaped::new_unchecked(PAGE_SCRIPTS))</script>
                </body>
            </html>
        }.boxed());
    }

    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" class="dark">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>"Sign in · inference-router"</title>
                <link rel="icon" href=(FAVICON)>
                <script>(Unescaped::new_unchecked(THEME_SCRIPT))</script>
                topcoat::dev::script()
                topcoat::runtime::script()
                topcoat::font::link(font: GEIST)
                <link rel="stylesheet" href=(crate::ui::STYLESHEET)>
            </head>
            <body class="min-h-screen bg-background font-sans text-foreground">
                <div class="flex min-h-screen flex-col items-center justify-center px-4 py-12">
                    <a href="/" class="mb-8 flex items-center gap-3">
                        <span class="flex size-11 items-center justify-center rounded-xl bg-primary text-primary-foreground">
                            icon::icon(data: feather::GIT_BRANCH, attrs: attributes! { class="size-5" })
                        </span>
                        <span class="flex flex-col leading-none">
                            <span class="text-lg font-semibold tracking-tight">"inference-router"</span>
                            <span class="mt-1 text-xs text-muted-foreground">"Gateway"</span>
                        </span>
                    </a>
                    <div class="w-full max-w-md">page_content((slot))</div>
                    <p class="mt-8 text-xs text-muted-foreground">"Inference API · /v1 · /api/v1 · /api"</p>
                </div>
                <script>(Unescaped::new_unchecked(PAGE_SCRIPTS))</script>
            </body>
        </html>
    }.boxed())
}
