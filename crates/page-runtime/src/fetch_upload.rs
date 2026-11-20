//! Host operations for a Fetch body without a replayable byte source.
use super::{DomState, fetch_result, throw_net_err};
use agent_browser_net::{
    FetchCredentials, check_cors, check_preflight, cors_response_headers, h2_upload,
    unsafe_cors_headers,
};
use rquickjs::{Ctx, Exception, Function, Object, Result, TypedArray};
use std::{cell::RefCell, collections::BTreeMap, io, rc::Rc};

pub(super) fn install<'js>(
    ctx: &Ctx<'js>,
    host: &Object<'js>,
    state: Rc<RefCell<DomState>>,
) -> Result<()> {
    let st = state.clone();
    host.set(
        "openUpload",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'_>,
                  url: String,
                  method: String,
                  fields: Vec<Vec<String>>,
                  mode: String,
                  credentials: String|
                  -> Result<u64> {
                let doc = st.borrow();
                let origin_url = doc
                    .document_parsed_url()
                    .map_err(|e| throw_net_err(&ctx, e))?;
                let target = origin_url
                    .resolve(&url)
                    .map_err(|e| throw_net_err(&ctx, e))?;
                if !doc.live_socket_enabled || doc.is_closed() || target.scheme != "https" {
                    return Err(Exception::throw_type(
                        &ctx,
                        "No HTTP/2 upload transport for this URL",
                    ));
                }
                doc.network_policy
                    .check_subresource(&origin_url, &target)
                    .map_err(|e| throw_net_err(&ctx, e))?;
                doc.csp
                    .allows_connect_url(&origin_url, &target)
                    .map_err(|e| throw_net_err(&ctx, e))?;
                let host = target.host.as_str();
                if !matches!(host, "127.0.0.1" | "localhost" | "[::1]")
                    && !host.ends_with(".test")
                    && !host.ends_with(".local")
                    && doc
                        .live_load_deadline
                        .is_some_and(|dl| std::time::Instant::now() >= dl)
                {
                    return Err(Exception::throw_type(&ctx, "Live load budget exceeded"));
                }
                if doc.virtual_responses.contains_key(&target.href())
                    || crate::is_non_essential_tracker_script(&target.href())
                {
                    return Err(Exception::throw_type(
                        &ctx,
                        "Live upload unavailable for this resource",
                    ));
                }
                let origin = origin_url.origin();
                let cross = target.origin() != origin;
                if mode != "cors" && (cross || mode != "same-origin") {
                    return Err(Exception::throw_type(
                        &ctx,
                        "Streaming request mode blocks this origin",
                    ));
                }
                let credentials = match credentials.as_str() {
                    "include" => FetchCredentials::Include,
                    "same-origin" => FetchCredentials::SameOrigin,
                    "omit" => FetchCredentials::Omit,
                    _ => return Err(Exception::throw_type(&ctx, "Invalid credentials mode")),
                };
                let cookie = if credentials == FetchCredentials::Include
                    || (!cross && credentials == FetchCredentials::SameOrigin)
                {
                    doc.cookies
                        .cookie_header_for_url(&target, Some(&origin_url), doc.now_ms)
                } else {
                    String::new()
                };
                let mut author = BTreeMap::new();
                for pair in fields {
                    let [name, value]: [String; 2] = pair
                        .try_into()
                        .map_err(|_| Exception::throw_type(&ctx, "Invalid header pair"))?;
                    let name = name.to_ascii_lowercase();
                    if crate::is_forbidden_xhr_header(&name)
                        || name.starts_with("proxy-")
                        || name.starts_with("sec-")
                    {
                        continue;
                    }
                    if matches!(
                        name.as_str(),
                        "x-http-method" | "x-http-method-override" | "x-method-override"
                    ) && value.split(',').any(|m| {
                        matches!(
                            m.trim().to_ascii_uppercase().as_str(),
                            "CONNECT" | "TRACE" | "TRACK"
                        )
                    }) {
                        continue;
                    }
                    author.insert(name, value);
                }
                let policy = doc.network_policy.clone();
                // Neither the preflight nor the upload may be replayed on a redirect.
                doc.async_fetch
                    .start_upload(move |reader| async move {
                        let send = async {
                            if cross {
                                let names = unsafe_cors_headers(&author);
                                let mut preflight = vec![
                                    ("origin".into(), origin.clone()),
                                    ("access-control-request-method".into(), method.clone()),
                                ];
                                if !names.is_empty() {
                                    preflight.push((
                                        "access-control-request-headers".into(),
                                        names.join(","),
                                    ));
                                }
                                let r = h2_upload::upload(
                                    &policy,
                                    &target,
                                    "OPTIONS",
                                    &preflight,
                                    tokio::io::empty(),
                                    64 * 1024,
                                )
                                .await?;
                                check_preflight(
                                    r.status,
                                    &combine(r.headers),
                                    &origin,
                                    credentials,
                                    &method,
                                    &names,
                                )
                                .map_err(io::Error::other)?;
                            }
                            let mut headers: Vec<_> = author.into_iter().collect();
                            headers.push(("origin".into(), origin.clone()));
                            if !cookie.is_empty() {
                                headers.push(("cookie".into(), cookie));
                            }
                            let r = h2_upload::upload(
                                &policy,
                                &target,
                                &method,
                                &headers,
                                reader,
                                16 * 1024 * 1024,
                            )
                            .await?;
                            if r.status == 401 || matches!(r.status, 301 | 302 | 303 | 307 | 308) {
                                return Err(io::Error::other(
                                    "Streaming upload cannot replay the request",
                                ));
                            }
                            let mut headers = combine(r.headers);
                            if cross {
                                check_cors(&headers, &origin, credentials)
                                    .map_err(io::Error::other)?;
                                headers = cors_response_headers(&headers, credentials);
                            }
                            headers.remove("set-cookie");
                            headers.remove("set-cookie2");
                            let raw = headers
                                .into_iter()
                                .map(|(k, v)| format!("{k}: {v}"))
                                .collect::<Vec<_>>()
                                .join("\n");
                            Ok(fetch_result(
                                target.href(),
                                String::new(),
                                r.status,
                                &r.body,
                                raw,
                            ))
                        };
                        send.await
                            .unwrap_or_else(|e: io::Error| vec!["__ERR__".into(), e.to_string()])
                    })
                    .map_err(|e| Exception::throw_type(&ctx, &e.to_string()))
            },
        )?,
    )?;
    host.set(
        "writeUpload",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'_>,
                  id: u64,
                  view: Option<TypedArray<'_, u8>>,
                  offset: usize|
                  -> Result<usize> {
                // Borrow the snapshot only during this synchronous call; poll_write never calls page code.
                let bytes = view
                    .as_ref()
                    .map(|v| {
                        unsafe { v.as_bytes() }
                            .and_then(|b| b.get(offset..))
                            .ok_or_else(|| Exception::throw_type(&ctx, "Invalid upload bytes"))
                    })
                    .transpose()?;
                state
                    .borrow()
                    .async_fetch
                    .write_upload(id, bytes)
                    .map_err(|e| Exception::throw_type(&ctx, &e.to_string()))
            },
        )?,
    )?;
    Ok(())
}

fn combine(headers: Vec<(String, String)>) -> BTreeMap<String, String> {
    let mut result = BTreeMap::<String, String>::new();
    for (k, v) in headers {
        result
            .entry(k)
            .and_modify(|old| {
                old.push_str(", ");
                old.push_str(&v)
            })
            .or_insert(v);
    }
    result
}
