//! Minimal bridge to Tauri 2 (`withGlobalTauri: true`).
use serde::{de::DeserializeOwned, Serialize};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
    async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "event"], js_name = listen)]
    async fn listen_raw(event: &str, handler: &Closure<dyn FnMut(JsValue)>) -> JsValue;
}

fn ser<A: Serialize>(a: &A) -> JsValue {
    a.serialize(&serde_wasm_bindgen::Serializer::json_compatible()).unwrap_or(JsValue::NULL)
}

/// `args` must serialize to an object whose keys are the camelCase command arg names.
pub async fn invoke<A: Serialize, R: DeserializeOwned>(cmd: &str, args: &A) -> Result<R, String> {
    match invoke_raw(cmd, ser(args)).await {
        Ok(v) => serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string()),
        Err(e) => Err(e.as_string().unwrap_or_else(|| format!("{e:?}"))),
    }
}

/// Fire-and-forget invoke for commands returning `()`.
pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
    invoke_raw(cmd, ser(args)).await.map(|_| ()).map_err(|e| e.as_string().unwrap_or_default())
}

/// Listen to a backend event for the whole app lifetime.
pub fn listen<T: DeserializeOwned + 'static>(event: &'static str, mut f: impl FnMut(T) + 'static) {
    let cb = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
        if let Ok(p) = js_sys::Reflect::get(&ev, &"payload".into()) {
            if let Ok(v) = serde_wasm_bindgen::from_value::<T>(p) { f(v) }
        }
    });
    wasm_bindgen_futures::spawn_local(async move {
        listen_raw(event, &cb).await;
        cb.forget();
    });
}

#[derive(Serialize)]
pub struct NoArgs {}
