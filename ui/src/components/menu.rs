//! Generic small popover menu. Used for the per-chat context menu, the
//! "move to project" submenu and the sidebar user menu.
//!
//! A transparent full-screen backdrop closes the menu on any outside click, so
//! no global event listeners and no manual listener cleanup are needed.

use leptos::prelude::*;

use crate::icons::icon;

/// One entry of a popover menu.
pub struct MenuAction {
    /// Visible label (already translated by the caller).
    pub label: String,
    /// Icon name from `crate::icons::icon`.
    pub icon: &'static str,
    /// Destructive entries are rendered in the danger colour.
    pub danger: bool,
    pub on_click: Box<dyn Fn() + 'static>,
}

// SAFETY: the UI runs single-threaded (WASM) and these callbacks are only ever
// invoked from that one thread. `Send` is never actually required for soundness
// here; it is only needed to satisfy the bounds of the view tree (`AnyView`),
// because the boxed closures (`Box<dyn Fn()>`) are not `Send` on their own.
unsafe impl Send for MenuAction {}

impl MenuAction {
    pub fn new(label: impl Into<String>, icon: &'static str, on_click: impl Fn() + 'static) -> Self {
        Self {
            label: label.into(),
            icon,
            danger: false,
            on_click: Box::new(on_click),
        }
    }

    pub fn danger(label: impl Into<String>, icon: &'static str, on_click: impl Fn() + 'static) -> Self {
        Self {
            label: label.into(),
            icon,
            danger: true,
            on_click: Box::new(on_click),
        }
    }
}

/// Wrapper around a boxed callback so it can be captured by (and therefore live
/// inside) the Leptos view tree. Same single-threaded justification as above.
struct ClickCallback(Box<dyn Fn()>);

unsafe impl Send for ClickCallback {}
unsafe impl Sync for ClickCallback {}

impl ClickCallback {
    fn run(&self) {
        (self.0)();
    }
}

/// Estimated footprint of the popover, used to keep it inside the viewport.
const MENU_WIDTH: f64 = 216.0;
const MENU_ITEM_HEIGHT: f64 = 34.0;
const MENU_PADDING: f64 = 10.0;

/// Popover menu anchored at viewport coordinates `(x, y)`.
///
/// `close` is invoked when the user clicks outside or picks an entry.
#[component]
pub fn Menu(items: Vec<MenuAction>, x: f64, y: f64, close: Callback<()>) -> impl IntoView {
    let mut left = x;
    let mut top = y;
    if let Some(win) = web_sys::window() {
        let vw = win.inner_width().map(|v| v.as_f64().unwrap_or(0.0)).unwrap_or(0.0);
        let vh = win.inner_height().map(|v| v.as_f64().unwrap_or(0.0)).unwrap_or(0.0);
        let height = MENU_ITEM_HEIGHT * items.len() as f64 + MENU_PADDING;
        if vw > MENU_WIDTH && left + MENU_WIDTH > vw {
            left = (vw - MENU_WIDTH).max(0.0);
        }
        if vh > height && top + height > vh {
            top = (vh - height).max(0.0);
        }
    }
    let style = format!("left:{left}px;top:{top}px");

    // The items are static, so they are rendered once into a list of views.
    // (`<For>` is not usable here: its `each` closure must be `Fn`, which would
    // require cloning the entries - and the boxed callbacks are not cloneable.)
    let nodes: Vec<AnyView> = items
        .into_iter()
        .map(|item| {
            let label = item.label.clone();
            let label_attr = label.clone();
            let name = item.icon;
            let class = if item.danger {
                "menu__item menu__item--danger"
            } else {
                "menu__item"
            };
            let on_click = ClickCallback(item.on_click);
            view! {
                <button
                    type="button"
                    class=class
                    role="menuitem"
                    title=label_attr
                    on:click=move |_| {
                        on_click.run();
                        close.run(());
                    }
                >
                    <span class="menu__item-icon">{icon(name)}</span>
                    <span class="menu__item-label">{label}</span>
                </button>
            }
            .into_any()
        })
        .collect();

    view! {
        <div class="menu-backdrop" on:click=move |_| close.run(())></div>
        <div class="menu" style=style role="menu">
            {nodes}
        </div>
    }
}
