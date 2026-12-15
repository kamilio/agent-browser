use crate::dom_bridge::DomState;
use agent_browser_net::{
    authenticator::{AuthenticatorError, PasskeyRequest, UserVerification},
    sha256,
};
use rquickjs::{Ctx, Function, Object, Result};
use std::{cell::RefCell, rc::Rc};

fn b64(bytes: &[u8]) -> String {
    crate::dom_bridge::b64_encode(bytes)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

pub(crate) fn install<'js>(
    ctx: &Ctx<'js>,
    host: &Object<'js>,
    state: Rc<RefCell<DomState>>,
) -> Result<()> {
    let capabilities = state.clone();
    host.set(
        "authenticatorUserVerificationAvailable",
        Function::new(ctx.clone(), move || {
            capabilities
                .borrow()
                .authenticator
                .as_ref()
                .is_some_and(|provider| provider.is_user_verifying())
        })?,
    )?;
    let authenticate = move |ctx: Ctx<'js>,
                             kind: String,
                             rp_id: String,
                             challenge: Vec<u8>,
                             user: Vec<u8>,
                             ids: Vec<Vec<u8>>,
                             verification: String|
          -> Result<Object<'js>> {
        let output = Object::new(ctx.clone())?;
        let dom = state.borrow();
        let fail = |name: &str| -> Result<Object<'js>> {
            output.set("error", name)?;
            Ok(output.clone())
        };
        // Use the Rust-owned document URL, never location or a JS origin override.
        let Ok(url) = ada_url::Url::parse(&dom.source_url, None) else {
            return fail("SecurityError");
        };
        if !(url.protocol() == "https:"
            || (url.protocol() == "http:" && url.hostname() == "localhost"))
        {
            return fail("SecurityError");
        }
        // Parent-domain RPs require a complete public suffix list. Until that is
        // available, restrict software credentials to the document's exact host.
        if url.hostname() != rp_id || url.origin() == "null" {
            return fail("SecurityError");
        }
        let Some(authenticator) = &dom.authenticator else {
            return fail("NotAllowedError");
        };
        let verification = match verification.as_str() {
            "required" => UserVerification::Required,
            "preferred" => UserVerification::Preferred,
            "discouraged" => UserVerification::Discouraged,
            _ => return fail("TypeError"),
        };
        let uv_required = verification == UserVerification::Required;
        if uv_required && !authenticator.is_user_verifying() {
            return fail("NotAllowedError");
        }
        if challenge.is_empty()
            || challenge.len() > 65536
            || ids.len() > 1024
            || (kind == "create" && (user.is_empty() || user.len() > 64))
        {
            return fail("TypeError");
        }
        let client = format!(
            "{{\"type\":\"webauthn.{kind}\",\"challenge\":\"{}\",\"origin\":\"{}\",\"crossOrigin\":false}}",
            b64(&challenge),
            url.origin()
        );
        let origin = url.origin();
        let request = PasskeyRequest {
            origin: &origin,
            rp_id: &rp_id,
            client_data_hash: sha256(client.as_bytes()),
            user_verification: verification,
        };
        let valid_data = |data: &[u8]| {
            data.len() >= 37
                && data[..32] == sha256(rp_id.as_bytes())
                && data[32] & 1 != 0
                && (!uv_required || data[32] & 4 != 0)
        };
        let response = Object::new(ctx.clone())?;
        response.set("clientDataJSON", b64(client.as_bytes()))?;
        let result = if kind == "create" {
            authenticator
                .create(request, &user, &ids)
                .and_then(|registration| {
                    if valid_data(&registration.authenticator_data) {
                        Ok(registration)
                    } else {
                        Err(AuthenticatorError::NotAllowed)
                    }
                })
                .map(|registration| {
                    output.set("id", b64(&registration.id))?;
                    response.set("attestationObject", b64(&registration.attestation_object))?;
                    response.set("authenticatorData", b64(&registration.authenticator_data))?;
                    response.set("publicKey", b64(&registration.public_key_spki))?;
                    response.set("publicKeyAlgorithm", -7)?;
                    Ok::<(), rquickjs::Error>(())
                })
        } else if kind == "get" {
            authenticator
                .get(request, &ids)
                .and_then(|assertion| {
                    if valid_data(&assertion.authenticator_data) {
                        Ok(assertion)
                    } else {
                        Err(AuthenticatorError::NotAllowed)
                    }
                })
                .map(|assertion| {
                    output.set("id", b64(&assertion.id))?;
                    response.set("authenticatorData", b64(&assertion.authenticator_data))?;
                    response.set("signature", b64(&assertion.signature))?;
                    response.set("userHandle", b64(&assertion.user_handle))?;
                    Ok::<(), rquickjs::Error>(())
                })
        } else {
            return fail("NotSupportedError");
        };
        match result {
            Ok(value) => {
                let _: () = value?;
            }
            Err(error) => {
                return fail(match error {
                    AuthenticatorError::NotAllowed => "NotAllowedError",
                    AuthenticatorError::Excluded => "InvalidStateError",
                    AuthenticatorError::InvalidInput => "TypeError",
                    AuthenticatorError::Storage | AuthenticatorError::Crypto => "UnknownError",
                });
            }
        }
        output.set("response", response)?;
        output.set("authenticatorAttachment", "platform")?;
        Ok(output)
    };
    host.set(
        "authenticatorCall",
        Function::new(ctx.clone(), authenticate)?,
    )?;
    Ok(())
}
