//! Projects: list page + project detail page.
//! Detail page: editable name / description / instructions, knowledge files
//! (text + images), the project's chats and "new chat in project".

use std::sync::atomic::{AtomicU32, Ordering};

use leptos::prelude::*;
use leptos::task::spawn_local;
use nox_shared::{Attachment, ConversationMeta, Project};
use serde::Serialize;
use wasm_bindgen::JsCast;

use crate::icons::icon;
use crate::i18n::t;
use crate::state::{use_state, AppState, Route};

// `crate::tauri` is not part of this crate's module tree, so the tiny bridge
// (invoke / fire-and-forget call over Tauri 2's global object) is provided here.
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

    fn ser<A: Serialize>(a: &A) -> JsValue {
        a.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
            .unwrap_or(JsValue::NULL)
    }

    /// `args` must serialize to an object whose keys are the camelCase arg names.
    pub async fn invoke<A: Serialize, R: DeserializeOwned>(
        cmd: &str,
        args: &A,
    ) -> Result<R, String> {
        match invoke_raw(cmd, ser(args)).await {
            Ok(v) => serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string()),
            Err(e) => Err(e.as_string().unwrap_or_else(|| format!("{e:?}"))),
        }
    }

    /// Fire-and-forget invoke for commands returning `()`.
    pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
        invoke_raw(cmd, ser(args))
            .await
            .map(|_| ())
            .map_err(|e| e.as_string().unwrap_or_default())
    }

    #[derive(Serialize)]
    pub struct NoArgs {}
}

#[derive(Serialize)]
struct ProjectArgs {
    project: Project,
}

#[derive(Serialize)]
struct IdArgs {
    id: String,
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn new_project_id() -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("project-{}-{}", js_sys::Date::now() as u64, n)
}

fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

fn reload_projects(st: AppState) {
    spawn_local(async move {
        match tauri::invoke::<tauri::NoArgs, Vec<Project>>("projects_list", &tauri::NoArgs {})
            .await
        {
            Ok(list) => st.projects.set(list),
            Err(e) => eprintln!("nox: projects_list failed: {e}"),
        }
    });
}

fn delete_project(st: AppState, id: String) {
    spawn_local(async move {
        if let Err(e) = tauri::call("project_delete", &IdArgs { id }).await {
            eprintln!("nox: project_delete failed: {e}");
            return;
        }
        st.route.set(Route::Projects);
        reload_projects(st);
    });
}

/// Read a picked file into a small `Attachment`.
/// Uses async `File::text()` (Blob.text() Promise) instead of FileReader +
/// std::sync::mpsc which blocks the single-threaded wasm event loop.
/// FileReader.readAsDataURL wrapped in a Promise (images are sent as data URLs).
fn data_url_promise(file: &web_sys::File) -> Result<js_sys::Promise, String> {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let reader = web_sys::FileReader::new().map_err(|_| "FileReader".to_string())?;
    let file = file.clone();
    Ok(js_sys::Promise::new(&mut move |resolve, reject| {
        let r = reader.clone();
        let onload = Closure::once_into_js(move |_: web_sys::Event| {
            let _ = resolve.call1(&wasm_bindgen::JsValue::NULL, &r.result().unwrap_or(wasm_bindgen::JsValue::NULL));
        });
        let onerror = Closure::once_into_js(move |_: web_sys::Event| {
            let _ = reject.call0(&wasm_bindgen::JsValue::NULL);
        });
        reader.set_onload(Some(onload.unchecked_ref()));
        reader.set_onerror(Some(onerror.unchecked_ref()));
        let _ = reader.read_as_data_url(&file);
    }))
}

async fn read_attachment(file: web_sys::File) -> Result<Attachment, String> {
    let mime_raw = file.type_();
    let is_image = mime_raw.starts_with("image/");
    let mime = if mime_raw.is_empty() {
        if is_image {
            "image/png".to_string()
        } else {
            "text/plain".to_string()
        }
    } else {
        mime_raw
    };

    let name = file.name();
    let size = file.size() as u64;

    let promise = if is_image { data_url_promise(&file)? } else { file.text() };
    let js_result = wasm_bindgen_futures::JsFuture::from(promise).await;

    match js_result {
        Ok(js_value) => {
            let data = js_value.as_string().ok_or_else(|| "read_failed".to_string())?;
            Ok(Attachment { name, mime, size, data })
        }
        Err(_) => Err("read_failed".to_string()),
    }
}

// ---- list page ------------------------------------------------------------

#[component]
pub fn Projects() -> impl IntoView {
    let st = use_state();
    let composing = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());

    let on_create = move |_| {
        let st = st;
        let name_val = name.get();
        let description_val = description.get();
        if name_val.trim().is_empty() {
            return;
        }
        composing.set(false);
        name.set(String::new());
        description.set(String::new());
        spawn_local(async move {
            let project = Project {
                id: new_project_id(),
                name: name_val.trim().to_string(),
                description: description_val.trim().to_string(),
                instructions: String::new(),
                knowledge: Vec::new(),
                created_at: now_ms(),
                updated_at: now_ms(),
            };
            match tauri::call("project_save", &ProjectArgs { project }).await {
                Ok(()) => reload_projects(st),
                Err(e) => eprintln!("nox: project_save failed: {e}"),
            }
        });
    };

    let on_cancel = move |_| {
        composing.set(false);
        name.set(String::new());
        description.set(String::new());
    };

    view! {
        <main class="projects">
            <header class="projects__header">
                <div>
                    <h1 class="projects__title">{t("projects.title")}</h1>
                    <p class="projects__subtitle">{t("projects.subtitle")}</p>
                </div>
                <button
                    class="btn btn--primary"
                    type="button"
                    on:click=move |_| composing.set(!composing.get())
                >
                    <span class="btn__icon">{icon("plus")}</span>
                    {t("projects.new")}
                </button>
            </header>

            <Show when=move || composing.get() fallback=|| view! {}>
                <section class="card projects__composer">
                    <label class="field">
                        <span class="field__label">{t("projects.name")}</span>
                        <input
                            class="input"
                            type="text"
                            prop:value=name
                            on:input=move |ev| name.set(event_target_value(&ev))
                            placeholder=t("projects.name_placeholder")
                        />
                    </label>
                    <label class="field">
                        <span class="field__label">{t("projects.description")}</span>
                        <input
                            class="input"
                            type="text"
                            prop:value=description
                            on:input=move |ev| description.set(event_target_value(&ev))
                            placeholder=t("projects.description_placeholder")
                        />
                    </label>
                    <div class="projects__composer-actions">
                        <button class="btn btn--primary" type="button" on:click=on_create>
                            {t("projects.create")}
                        </button>
                        <button class="btn" type="button" on:click=on_cancel>
                            {t("projects.cancel")}
                        </button>
                    </div>
                </section>
            </Show>

            <Show
                when=move || !st.projects.get().is_empty()
                fallback=move || view! {
                    <div class="projects__empty">
                        <p class="projects__empty-title">{t("projects.empty")}</p>
                        <p class="projects__empty-hint">{t("projects.empty_hint")}</p>
                    </div>
                }
            >
                <div class="projects__grid">
                    <For
                        each=move || st.projects.get()
                        key=|p| p.id.clone()
                        let:project
                    >
                        {
                            let id = project.id.clone();
                            let pname = project.name.clone();
                            let pdesc = project.description.clone();
                            let has_desc = !pdesc.is_empty();
                            let pcount = project.knowledge.len();
                            view! {
                                <button
                                    class="card projects__item"
                                    type="button"
                                    on:click={
                                        let st = st;
                                        let id = id.clone();
                                        move |_| st.route.set(Route::Project(id.clone()))
                                    }
                                >
                                    <span class="projects__item-icon">{icon("folder")}</span>
                                    <span class="projects__item-name">{pname.clone()}</span>
                                    <Show when=move || has_desc>
                                        <span class="projects__item-desc">{pdesc.clone()}</span>
                                    </Show>
                                    <span class="projects__item-meta">
                                        {format!("{} · {}", t("projects.chats").split(':').next().unwrap_or(""), pcount)}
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

// ---- detail page ----------------------------------------------------------

#[component]
pub fn ProjectDetail(id: String) -> impl IntoView {
    let st = use_state();
    let pid = id.clone();
    let project = Memo::new(move |_| {
        let wanted = pid.clone();
        st.projects
            .get()
            .iter()
            .find(|p| p.id == wanted)
            .cloned()
    });

    let chats_pid = id.clone();
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let instructions = RwSignal::new(String::new());
    let knowledge = RwSignal::new(Vec::<Attachment>::new());
    let created_at = RwSignal::new(0i64);
    let status = RwSignal::new(Option::<String>::None);
    let error = RwSignal::new(Option::<String>::None);
    let filled = RwSignal::new(false);

    // Fill the editable fields once, from the loaded project.
    Effect::new(move |_| {
        if filled.get_untracked() {
            return;
        }
        if let Some(p) = project.get() {
            name.set(p.name.clone());
            description.set(p.description.clone());
            instructions.set(p.instructions.clone());
            knowledge.set(p.knowledge.clone());
            created_at.set(p.created_at);
            filled.set(true);
        }
    });

    let chats = Memo::new(move |_| {
        let wanted = chats_pid.clone();
        st.conversations
            .get()
            .into_iter()
            .filter(|c: &ConversationMeta| c.project_id.as_deref() == Some(wanted.as_str()))
            .collect::<Vec<_>>()
    });

    view! {
        <main class="project">
            <header class="project__header">
                <button
                    class="btn btn--ghost project__back"
                    type="button"
                    on:click={
                        let st = st;
                        move |_| st.route.set(Route::Projects)
                    }
                >
                    {t("projects.back")}
                </button>
                <h1 class="project__title">{move || name.get()}</h1>
                <button
                    class="btn btn--primary"
                    type="button"
                    on:click={
                        let st = st;
                        let id = id.clone();
                        let name = name;
                        let description = description;
                        let instructions = instructions;
                        let knowledge = knowledge;
                        let created_at = created_at;
                        let status = status;
                        let error = error;
                        move |_| {
                            let project = Project {
                                id: id.clone(),
                                name: name.get().trim().to_string(),
                                description: description.get().trim().to_string(),
                                instructions: instructions.get(),
                                knowledge: knowledge.get(),
                                created_at: created_at.get_untracked(),
                                updated_at: now_ms(),
                            };
                            if project.name.is_empty() {
                                error.set(Some(t("projects.name_placeholder")));
                                return;
                            }
                            error.set(None);
                            spawn_local(async move {
                                match tauri::call("project_save", &ProjectArgs { project }).await {
                                    Ok(()) => {
                                        status.set(Some(t("projects.saved")));
                                        reload_projects(st);
                                    }
                                    Err(e) => {
                                        eprintln!("nox: project_save failed: {e}");
                                        error.set(Some(e));
                                    }
                                }
                            });
                        }
                    }
                >
                    {t("projects.save")}
                </button>
            </header>

            <Show when=move || status.get().is_some()>
                <p class="project__status">{move || status.get().unwrap_or_default()}</p>
            </Show>
            <Show when=move || error.get().is_some()>
                <p class="project__error">{move || error.get().unwrap_or_default()}</p>
            </Show>

            <Show
                when=move || filled.get()
                fallback=move || view! { <p class="project__loading">{t("projects.loading")}</p> }
            >
                <section class="card project__section">
                    <label class="field">
                        <span class="field__label">{t("projects.name")}</span>
                        <input
                            class="input"
                            type="text"
                            prop:value=name
                            on:input=move |ev| name.set(event_target_value(&ev))
                        />
                    </label>
                    <label class="field">
                        <span class="field__label">{t("projects.description")}</span>
                        <input
                            class="input"
                            type="text"
                            prop:value=description
                            on:input=move |ev| description.set(event_target_value(&ev))
                            placeholder=t("projects.description_placeholder")
                        />
                    </label>
                </section>

                <section class="card project__section">
                    <span class="field__label">{t("projects.instructions")}</span>
                    <textarea
                        class="input input--area"
                        rows="6"
                        prop:value=instructions
                        on:input=move |ev| instructions.set(event_target_value(&ev))
                        placeholder=t("projects.instructions_placeholder")
                    >
                    </textarea>
                </section>

                <section class="card project__section">
                    <div class="project__section-head">
                        <span class="field__label">{t("projects.knowledge")}</span>
                        <label class="btn project__upload">
                            {t("projects.add_file")}
                            <input
                                class="project__file"
                                type="file"
                                multiple=true
                                accept="text/*,image/*,.md,.txt,.json,.rs,.py"
                                on:change={
                                    let st = st;
                                    let knowledge = knowledge;
                                    let error = error;
                                    move |ev: web_sys::Event| {
                                        let Some(target) = ev.target() else {
                                            return;
                                        };
                                        let Ok(input) =
                                            target.dyn_into::<web_sys::HtmlInputElement>()
                                        else {
                                            return;
                                        };
                                        let Some(files) = input.files() else {
                                            return;
                                        };
                                        error.set(None);
                                        let mut read: Vec<web_sys::File> = Vec::new();
                                        for i in 0..files.length() {
                                            if let Some(file) = files.item(i) {
                                                read.push(file);
                                            }
                                        }
                                        input.set_value("");
                                        let knowledge = knowledge;
                                        let error = error;
                                        let st = st;
                                        spawn_local(async move {
                                            let mut attachments: Vec<Attachment> = Vec::new();
                                            for file in read {
                                                match read_attachment(file).await {
                                                    Ok(a) => attachments.push(a),
                                                    Err(_) => {
                                                        error.set(Some(t("projects.read_failed")));
                                                    }
                                                }
                                            }
                                            if !attachments.is_empty() {
                                                knowledge.update(|v| v.extend(attachments));
                                            }
                                            let _ = st;
                                        });
                                    }
                                }
                            />
                        </label>
                    </div>
                    <p class="project__hint">{t("projects.knowledge_hint")}</p>

                    <Show
                        when=move || !knowledge.get().is_empty()
                        fallback=move || view! { <p class="project__empty">{t("projects.knowledge_empty")}</p> }
                    >
                        <ul class="project__knowledge">
                            <For
                                each=move || knowledge.get()
                                key=|a| format!("{}-{}", a.name, a.size)
                                let:attachment
                            >
                                {
                                    let att_name = attachment.name.clone();
                                    let att_size = attachment.size;
                                    let att_mime = attachment.mime.clone();
                                    view! {
                                        <li class="project__knowledge-item">
                                            <span class="project__knowledge-name">{attachment.name.clone()}</span>
                                            <span class="project__knowledge-meta">
                                                {format!("{} · {}", att_mime.clone(), attachment.size)}
                                            </span>
                                            <button
                                                class="btn btn--icon"
                                                type="button"
                                                title=t("projects.remove")
                                                on:click={
                                                    let knowledge = knowledge;
                                                    move |_| knowledge.update(|v| {
                                                        v.retain(|a| {
                                                            !(a.name == att_name && a.size == att_size)
                                                        })
                                                    })
                                                }
                                            >
                                                {icon("trash")}
                                            </button>
                                        </li>
                                    }
                                }
                            </For>
                        </ul>
                    </Show>
                </section>

                <section class="project__section">
                    <div class="project__section-head">
                        <h2 class="project__section-title">{t("projects.chats")}</h2>
                        <button
                            class="btn btn--primary"
                            type="button"
                            on:click={
                                let st = st;
                                let id = id.clone();
                                move |_| st.new_chat(Some(id.clone()))
                            }
                        >
                            <span class="btn__icon">{icon("plus")}</span>
                            {t("projects.new_chat")}
                        </button>
                    </div>

                    <Show
                        when=move || !chats.get().is_empty()
                        fallback=move || view! { <p class="project__empty">{t("projects.no_chats")}</p> }
                    >
                        <ul class="project__chats">
                            <For
                                each=move || chats.get()
                                key=|c| c.id.clone()
                                let:meta
                            >
                                {
                                    let cid = meta.id.clone();
                                    let ctitle = meta.title.clone();
                                    let cstarred = meta.starred;
                                    view! {
                                        <li class="project__chat">
                                            <button
                                                class="project__chat-btn"
                                                type="button"
                                                on:click={
                                                    let st = st;
                                                    let cid = cid.clone();
                                                    move |_| st.open_chat(cid.clone())
                                                }
                                            >
                                                <span class="project__chat-icon">{icon("chat")}</span>
                                                <span class="project__chat-title">{ctitle.clone()}</span>
                                                <Show when=move || cstarred>
                                                    <span class="project__chat-star">
                                                        {icon("star-filled")}
                                                    </span>
                                                </Show>
                                            </button>
                                            <button
                                                class="btn btn--icon"
                                                type="button"
                                                title=t("projects.delete")
                                                on:click={
                                                    let st = st;
                                                    let cid = cid;
                                                    move |_| {
                                                        let cid = cid.clone();
                                                        spawn_local(async move {
                                                            if let Err(e) = tauri::call(
                                                                "conversation_delete",
                                                                &IdArgs { id: cid },
                                                            ).await {
                                                                eprintln!("nox: conversation_delete failed: {e}");
                                                                return;
                                                            }
                                                            st.reload_conversations();
                                                        });
                                                    }
                                                }
                                            >
                                                {icon("trash")}
                                            </button>
                                        </li>
                                    }
                                }
                            </For>
                        </ul>
                    </Show>
                </section>

                <section class="project__section project__section--danger">
                    <button
                        class="btn btn--danger"
                        type="button"
                        on:click={
                            let st = st;
                            let id = id.clone();
                            move |_| delete_project(st, id.clone())
                        }
                    >
                        <span class="btn__icon">{icon("trash")}</span>
                        {t("projects.delete")}
                    </button>
                </section>
            </Show>
        </main>
    }
}
