use super::{
    super::{
        LogLevel, ScriptError,
        js::{self, InterruptController},
    },
    host::HostState,
    worker::decode_script_body,
};
use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use reqwest::Url;
use rquickjs::{CatchResultExt, Ctx, Exception, Function, Object, context::EvalOptions};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

const PRELUDE_JS: &str = include_str!("../prelude.js");

/// RFC 3986 unreserved characters left unencoded by `url.encode()`.
const URL_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn check_host_interrupt<'js>(
    ctx: &Ctx<'js>,
    interrupt: &InterruptController,
) -> rquickjs::Result<()> {
    if interrupt.should_interrupt() {
        return Err(Exception::throw_internal(ctx, "interrupted"));
    }
    Ok(())
}

pub(super) fn map_js<'js, T>(
    res: rquickjs::Result<T>,
    ctx: &Ctx<'js>,
    filename: Option<&str>,
    interrupt: &InterruptController,
) -> std::result::Result<T, ScriptError> {
    res.catch(ctx)
        .map_err(|caught| js::map_caught_error(caught, filename, interrupt))
}

fn bind_host<'js, P, F>(
    ctx: &Ctx<'js>,
    host: &Object<'js>,
    name: &str,
    func: F,
    interrupt: &InterruptController,
) -> std::result::Result<(), ScriptError>
where
    F: rquickjs::function::IntoJsFunc<'js, P> + 'js,
{
    let js_fn = map_js(Function::new(ctx.clone(), func), ctx, None, interrupt)?;
    map_js(host.set(name, js_fn), ctx, None, interrupt)
}

pub(super) fn install_host_and_prelude<'js>(
    ctx: &Ctx<'js>,
    state: Rc<RefCell<HostState>>,
    interrupt: &InterruptController,
) -> std::result::Result<Object<'js>, ScriptError> {
    let host = map_js(Object::new(ctx.clone()), ctx, None, interrupt)?;

    // version()
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "version",
        move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            Ok(env!("CARGO_PKG_VERSION").to_owned())
        },
        interrupt,
    )?;

    // log(level, message)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "log",
        move |ctx: Ctx<'js>, level: String, message: String| -> rquickjs::Result<()> {
            check_host_interrupt(&ctx, &int)?;
            let level = match level.as_str() {
                "warn" => LogLevel::Warn,
                "error" => LogLevel::Error,
                _ => LogLevel::Log,
            };
            st.borrow_mut().push_log(level, &message);
            Ok(())
        },
        interrupt,
    )?;

    // varGet(name) -> JSON string or "null"
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "varGet",
        move |ctx: Ctx<'js>, name: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            match st.borrow_mut().var_get(&name) {
                Ok(val) => Ok(serde_json::to_string(&val).unwrap_or_else(|_| "null".into())),
                Err(err) => Err(Exception::throw_message(&ctx, &format!("{err:#}"))),
            }
        },
        interrupt,
    )?;

    // varSet(name, value)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "varSet",
        move |ctx: Ctx<'js>, name: String, value: String| -> rquickjs::Result<()> {
            check_host_interrupt(&ctx, &int)?;
            st.borrow_mut()
                .var_set(name, value)
                .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
        },
        interrupt,
    )?;

    // varUnset(name)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "varUnset",
        move |ctx: Ctx<'js>, name: String| -> rquickjs::Result<()> {
            check_host_interrupt(&ctx, &int)?;
            st.borrow_mut()
                .var_unset(name)
                .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
        },
        interrupt,
    )?;

    // varEnv(name) -> JSON string or "null"
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "varEnv",
        move |ctx: Ctx<'js>, name: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            match st.borrow_mut().var_env(&name) {
                Ok(val) => Ok(serde_json::to_string(&val).unwrap_or_else(|_| "null".into())),
                Err(err) => Err(Exception::throw_message(&ctx, &format!("{err:#}"))),
            }
        },
        interrupt,
    )?;

    // urlQuery(json) -> JSON
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "urlQuery",
        move |ctx: Ctx<'js>, raw_json: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            handle_url_query(&raw_json)
                .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
        },
        interrupt,
    )?;

    // resText() -> String (lazy body accessor capped at 8 MiB)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "resText",
        move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            let borrowed = st.borrow();
            let Some(bytes) = &borrowed.response_body else {
                return Err(Exception::throw_message(&ctx, "No response body available"));
            };
            Ok(decode_script_body(bytes))
        },
        interrupt,
    )?;

    // recordTest(json)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "recordTest",
        move |ctx: Ctx<'js>, raw_json: String| -> rquickjs::Result<()> {
            check_host_interrupt(&ctx, &int)?;
            st.borrow_mut()
                .record_test(&raw_json)
                .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
        },
        interrupt,
    )?;

    // cryptoUuid()
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "cryptoUuid",
        move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            Ok(uuid::Uuid::new_v4().to_string())
        },
        interrupt,
    )?;

    // cryptoSha256(text)
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "cryptoSha256",
        move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            let digest = Sha256::digest(text.as_bytes());
            Ok(hex_lower(&digest))
        },
        interrupt,
    )?;

    // cryptoHmacSha256(key, text)
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "cryptoHmacSha256",
        move |ctx: Ctx<'js>, key: String, text: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            type HmacSha256 = Hmac<Sha256>;
            let mut mac = HmacSha256::new_from_slice(key.as_bytes())
                .map_err(|err| Exception::throw_message(&ctx, &err.to_string()))?;
            mac.update(text.as_bytes());
            Ok(hex_lower(&mac.finalize().into_bytes()))
        },
        interrupt,
    )?;

    // base64Encode(text)
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "base64Encode",
        move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            Ok(base64::engine::general_purpose::STANDARD.encode(text.as_bytes()))
        },
        interrupt,
    )?;

    // base64Decode(text)
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "base64Decode",
        move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map_err(|err| Exception::throw_type(&ctx, &format!("Invalid base64: {err}")))?;
            String::from_utf8(bytes)
                .map_err(|err| Exception::throw_type(&ctx, &format!("Invalid UTF-8: {err}")))
        },
        interrupt,
    )?;

    // urlEncode(text)
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "urlEncode",
        move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            Ok(utf8_percent_encode(&text, URL_ENCODE_SET).to_string())
        },
        interrupt,
    )?;

    // urlDecode(text)
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "urlDecode",
        move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
            check_host_interrupt(&ctx, &int)?;
            percent_decode_str(&text)
                .decode_utf8()
                .map(|cow| cow.into_owned())
                .map_err(|err| {
                    Exception::throw_type(&ctx, &format!("Invalid percent-encoded UTF-8: {err}"))
                })
        },
        interrupt,
    )?;

    // now() -> UTC epoch ms
    let int = interrupt.clone();
    bind_host(
        ctx,
        &host,
        "now",
        move |ctx: Ctx<'js>| -> rquickjs::Result<f64> {
            check_host_interrupt(&ctx, &int)?;
            let millis = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            Ok(millis as f64)
        },
        interrupt,
    )?;

    map_js(
        ctx.globals().set("__posterman_host", host),
        ctx,
        None,
        interrupt,
    )?;

    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = true;
    options.filename = Some("<posterman-prelude>".into());
    map_js(
        ctx.eval_with_options::<Object<'js>, _>(PRELUDE_JS, options),
        ctx,
        None,
        interrupt,
    )
}

fn handle_url_query(raw_json: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct QueryOp {
        op: String,
        url: String,
        name: String,
        value: Option<String>,
    }
    let req: QueryOp = serde_json::from_str(raw_json).context("Invalid query op payload")?;
    let mut parsed =
        Url::parse(&req.url).context("Invalid URL; use an absolute http:// or https:// URL")?;
    match req.op.as_str() {
        "get" => {
            let found = parsed
                .query_pairs()
                .find(|(k, _)| k.as_ref() == req.name)
                .map(|(_, v)| v.into_owned());
            Ok(serde_json::to_string(&found)?)
        }
        "set" => {
            let new_val = req.value.unwrap_or_default();
            let mut pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let mut replaced = false;
            let mut next = Vec::with_capacity(pairs.len() + 1);
            for (k, v) in pairs.drain(..) {
                if k == req.name {
                    if !replaced {
                        next.push((req.name.clone(), new_val.clone()));
                        replaced = true;
                    }
                } else {
                    next.push((k, v));
                }
            }
            if !replaced {
                next.push((req.name, new_val));
            }
            {
                let mut serializer = parsed.query_pairs_mut();
                serializer.clear();
                for (k, v) in &next {
                    serializer.append_pair(k, v);
                }
            }
            Ok(serde_json::to_string(parsed.as_str())?)
        }
        "remove" => {
            let remaining: Vec<(String, String)> = parsed
                .query_pairs()
                .filter(|(k, _)| k.as_ref() != req.name)
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if remaining.is_empty() {
                parsed.set_query(None);
            } else {
                let mut serializer = parsed.query_pairs_mut();
                serializer.clear();
                for (k, v) in &remaining {
                    serializer.append_pair(k, v);
                }
            }
            Ok(serde_json::to_string(parsed.as_str())?)
        }
        other => bail!("Unsupported query operation: {other}"),
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
