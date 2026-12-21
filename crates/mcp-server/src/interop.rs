//! [Claude] Small helpers for working with JavaScript values: reading properties, calling methods that may return a
//! [Claude] promise, building objects and responses, and converting between JSON and JavaScript values.
//! [Claude] The OAuth library, the bindings of the Worker and `fetch` are plain JavaScript objects, so the Rust code
//! [Claude] reaches them through these helpers instead of through typed bindings.

use js_sys::{Function, Object, Promise, Reflect};
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, Response, ResponseInit};

/// [Claude] Returns the property `key` of `target`, or `undefined`.
pub fn get(target: &JsValue, key: &str) -> JsValue {
    Reflect::get(target, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

/// [Claude] Returns the property `key` of `target` when it is a string.
pub fn get_string(target: &JsValue, key: &str) -> Option<String> {
    get(target, key).as_string()
}

/// [Claude] Calls the method `method` of `target` with `args`, and waits for its result when it is a promise.
/// [Claude] An exception or a rejected promise comes back as the error, as JavaScript threw it.
pub async fn call(target: &JsValue, method: &str, args: &[&JsValue]) -> Result<JsValue, JsValue> {
    let function: Function = get(target, method)
        .dyn_into()
        .map_err(|_| JsValue::from_str(&format!("There is no method {method}.")))?;
    let list: js_sys::Array = args.iter().copied().collect();
    let result = function.apply(target, &list)?;
    JsFuture::from(Promise::resolve(&result)).await
}

/// [Claude] Returns a plain JavaScript object with the properties `entries`.
pub fn object(entries: &[(&str, &JsValue)]) -> JsValue {
    let object = Object::new();
    for (key, value) in entries {
        Reflect::set(&object, &JsValue::from_str(key), value).expect("setting a property of a new object");
    }
    object.into()
}

/// [Claude] Returns `value` as a JavaScript value, with maps as plain objects, as JSON.parse would give it.
pub fn to_js<T: Serialize + ?Sized>(value: &T) -> JsValue {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .expect("JSON data converts to JavaScript")
}

/// [Claude] Returns the JavaScript value `value` as Rust data, or an error that says why it does not fit.
pub fn from_js<T: DeserializeOwned>(value: JsValue) -> Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// [Claude] Returns the time in milliseconds since 1970, as `Date.now()` gives it.
pub fn now() -> f64 {
    js_sys::Date::now()
}

/// [Claude] Returns a new random UUID from `crypto.randomUUID()`.
pub fn random_uuid() -> String {
    let crypto = get(&js_sys::global(), "crypto");
    let function: Function = get(&crypto, "randomUUID").unchecked_into();
    function
        .call0(&crypto)
        .expect("crypto.randomUUID() works")
        .as_string()
        .expect("a UUID is a string")
}

/// [Claude] Writes `line` to the logs of the Worker.
pub fn log(line: &str) {
    web_sys::console::log_1(&JsValue::from_str(line));
}

/// [Claude] Returns a response with `status`, `headers` and `body` (none for a response without a body).
pub fn response(body: Option<&str>, status: u16, headers: &Headers) -> Result<Response, JsValue> {
    let init = ResponseInit::new();
    init.set_status(status);
    init.set_headers(headers);
    Response::new_with_opt_str_and_init(body, &init)
}

/// [Claude] Returns a response with `status`, `headers` and the binary `body`.
pub fn binary_response(body: &[u8], status: u16, headers: &Headers) -> Result<Response, JsValue> {
    let init = ResponseInit::new();
    init.set_status(status);
    init.set_headers(headers);
    Response::new_with_opt_buffer_source_and_init(Some(&js_sys::Uint8Array::from(body)), &init)
}

/// [Claude] Returns a response with a plain text body and no other header, as `new Response(text, { status })` gives
/// [Claude] it.
pub fn text(body: &str, status: u16) -> Result<Response, JsValue> {
    let init = ResponseInit::new();
    init.set_status(status);
    Response::new_with_opt_str_and_init(Some(body), &init)
}

/// [Claude] Returns `headers` as a Headers object, or a new one when `headers` is no Headers object (`undefined`).
pub fn headers_or_new(headers: JsValue) -> Result<Headers, JsValue> {
    match headers.dyn_into::<Headers>() {
        Ok(headers) => Ok(headers),
        Err(_) => Headers::new(),
    }
}
