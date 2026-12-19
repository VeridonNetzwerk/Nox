//! Home page: time-of-day greeting, centered composer, suggestion chips.

use leptos::prelude::*;

use crate::components::composer::Composer;
use crate::i18n::t;
use crate::state::use_state;

const SUGGESTIONS: &[&str] = &[
    "home.suggestion.brainstorm",
    "home.suggestion.summarize",
    "home.suggestion.draft",
    "home.suggestion.explain",
];

/// Greeting key for the current local hour.
fn greeting_key() -> &'static str {
    let hour = js_sys::Date::new_0().get_hours();
    match hour {
        0..=4 => "home.greeting.night",
        5..=11 => "home.greeting.morning",
        12..=17 => "home.greeting.afternoon",
        _ => "home.greeting.evening",
    }
}

#[component]
pub fn Home() -> impl IntoView {
    let st = use_state();

    let name = move || {
        st.settings.with(|s| {
            s.as_ref()
                .map(|s| if s.call_me.trim().is_empty() { s.full_name.trim().to_string() } else { s.call_me.trim().to_string() })
                .unwrap_or_default()
        })
    };
    let greeting_text = move || {
        let g = t(greeting_key());
        let greet = st.settings.with(|s| s.as_ref().map(|s| s.greet_by_name).unwrap_or(false));
        if !greet {
            return g;
        }
        let n = name();
        if n.is_empty() { g } else { format!("{g}, {n}") }
    };
    let chip_icons = ["edit", "thinking", "chat", "box"];

    view! {
        <main class="home">
            <div class="home__inner">
                <h1 class="home__greeting">
                    <span class="home__spark">{crate::icons::logo_mark()}</span>
                    <span>{greeting_text}</span>
                </h1>

                <div class="home__composer">
                    <Composer/>
                </div>

                <div class="home__chips">
                    {SUGGESTIONS
                        .iter()
                        .zip(chip_icons)
                        .map(|(slug, ic)| {
                            let slug = *slug;
                            view! {
                                <button class="chip" type="button" on:click=move |_| st.send(t(slug), Vec::new())>
                                    <span class="chip__icon">{crate::icons::icon(ic)}</span>
                                    <span class="chip__label">{t(slug)}</span>
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </div>
        </main>
    }
}
