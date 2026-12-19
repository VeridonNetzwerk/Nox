//! Artifacts page: grid of artifact cards, clicking one opens the panel.

use leptos::prelude::*;
use leptos::task::spawn_local;
use nox_shared::Artifact;
use wasm_bindgen::JsValue;


use crate::icons::icon;
use crate::i18n::t;
use crate::state::use_state;

/// Local bridge to Tauri 2 (`withGlobalTauri: true`) so this module does not
/// depend on the crate root re-exporting the module.
mod tauri {
    use serde::de::DeserializeOwned;
    use serde::Serialize;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(
            js_namespace = ["window", "__TAURI__", "core"],
            js_name = invoke,
            catch
        )]
        async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
    }

    #[derive(Serialize)]
    pub struct NoArgs {}

    fn ser<A: Serialize>(a: &A) -> JsValue {
        match a.serialize(&serde_wasm_bindgen::Serializer::json_compatible()) {
            Ok(v) => v,
            Err(e) => {
                web_sys::console::error_1(&format!("nox: serialization failed: {e:?}").into());
                JsValue::NULL
            }
        }
    }

    /// `args` must serialize to an object whose keys are the camelCase command
    /// arg names.
    pub async fn invoke<A: Serialize, R: DeserializeOwned>(cmd: &str, args: &A) -> Result<R, String> {
        match invoke_raw(cmd, ser(args)).await {
            Ok(v) => serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string()),
            Err(e) => Err(e.as_string().unwrap_or_else(|| format!("{e:?}"))),
        }
    }
}

fn load_all() -> (RwSignal<Vec<Artifact>>, RwSignal<bool>) {
    let artifacts = RwSignal::new(Vec::<Artifact>::new());
    let failed = RwSignal::new(false);

    spawn_local(async move {
        match tauri::invoke::<tauri::NoArgs, Vec<Artifact>>("artifacts_list", &tauri::NoArgs {})
            .await
        {
            Ok(list) => {
                artifacts.set(list);
                failed.set(false);
            }
            Err(e) => {
                eprintln!("nox: artifacts_list failed: {e}");
                failed.set(true);
            }
        }
    });

    (artifacts, failed)
}

fn kind_key(kind: &str) -> &'static str {
    match kind {
        "html" => "artifacts.kind.html",
        "svg" => "artifacts.kind.svg",
        "markdown" => "artifacts.kind.markdown",
        "code" => "artifacts.kind.code",
        "mermaid" => "artifacts.kind.mermaid",
        _ => "artifacts.kind.other",
    }
}

fn fmt_date(ms: i64) -> String {
    let d = js_sys::Date::new(&JsValue::from_f64(ms as f64));
    format!(
        "{:04}-{:02}-{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date()
    )
}

fn preview(content: &str) -> String {
    let one_line = content.replace('\n', " ");
    let trimmed = one_line.trim();
    if trimmed.chars().count() <= 160 {
        trimmed.to_string()
    } else {
        let cut: String = trimmed.chars().take(160).collect();
        format!("{cut}…")
    }
}

#[component]
pub fn ArtifactsPage() -> impl IntoView {
    let st = use_state();
    let (artifacts, failed) = load_all();
    let query = RwSignal::new(String::new());

    let filtered = Memo::new(move |_| {
        let q = query.get().trim().to_lowercase();
        let mut list = artifacts.get();
        if !q.is_empty() {
            list = list
                .into_iter()
                .filter(|a| {
                    a.title.to_lowercase().contains(&q)
                        || a.id.to_lowercase().contains(&q)
                        || a.kind.to_lowercase().contains(&q)
                })
                .collect::<Vec<_>>();
        }
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        list
    });

    let filtered_list = move || filtered.get();

    view! {
        <main class="artifacts">
            <header class="artifacts__header">
                <div>
                    <h1 class="artifacts__title">{t("artifacts.title")}</h1>
                    <p class="artifacts__subtitle">{t("artifacts.subtitle")}</p>
                </div>
                <label class="artifacts__search">
                    <span class="artifacts__search-icon">{icon("search")}</span>
                    <input
                        class="input"
                        type="search"
                        prop:value=query
                        on:input=move |ev| query.set(event_target_value(&ev))
                        placeholder=t("artifacts.search")
                    />
                </label>
            </header>

            <Show when=move || failed.get()>
                <p class="artifacts__error">{t("artifacts.load_failed")}</p>
            </Show>

            <Show
                when=move || !filtered.get().is_empty()
                fallback=move || view! {
                    <div class="artifacts__empty">
                        <p class="artifacts__empty-title">{t("artifacts.empty")}</p>
                        <p class="artifacts__empty-hint">{t("artifacts.empty_hint")}</p>
                    </div>
                }
            >
                <div class="artifacts__grid">
                    <For
                        each=filtered_list
                        key=|a| format!("{}-{}", a.id, a.version)
                        let:artifact
                    >
                        {
                            let st = st;
                            let a = artifact.clone();
                            view! {
                                <button
                                    class="card artifacts__card"
                                    type="button"
                                    title=t("artifacts.open")
                                    on:click=move |_| st.open_artifact.set(Some(a.clone()))
                                >
                                    <span class="artifacts__badge">{t(kind_key(&artifact.kind))}</span>
                                    <span class="artifacts__card-title">
                                        {if artifact.title.trim().is_empty() {
                                            artifact.id.clone()
                                        } else {
                                            artifact.title.clone()
                                        }}
                                    </span>
                                    <span class="artifacts__card-preview">{preview(&artifact.content)}</span>
                                    <span class="artifacts__card-meta">
                                        <span>
                                            {format!(
                                                "{} {}",
                                                t("artifacts.version"),
                                                artifact.version
                                            )}
                                        </span>
                                        <span>{fmt_date(artifact.created_at)}</span>
                                    </span>
                                </button>
                            }
                        }
                    </For>
                </div>
            </Show>


        </main>
    }
}
