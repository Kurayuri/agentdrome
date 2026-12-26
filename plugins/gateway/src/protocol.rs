//! Explicit wire formats on the authenticated route. Only allow documented
//! methods and paths. Forward the original JSON bytes, including tool calls.
use anyhow::{Context, Result, ensure};
use reqwest::{RequestBuilder, header::HeaderValue};
use serde_json::Value;
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Responses,
    Chat,
    Anthropic,
    Gemini,
}

impl Protocol {
    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "responses" => Self::Responses,
            "chat" => Self::Chat,
            "anthropic" => Self::Anthropic,
            "gemini" => Self::Gemini,
            _ => anyhow::bail!("unsupported gateway protocol"),
        })
    }
}

/// Only one path component may vary. The model and action cannot contain
/// slashes, percent escapes, credentials, query syntax or additional colons.
pub fn gemini_route(path: &str) -> Option<(&str, &str)> {
    let (api, tail) = path.split_once("/models/")?;
    let (model, action) = tail.split_once(':')?;
    (matches!(api, "v1" | "v1beta")
        && !model.is_empty()
        && !model.starts_with('.')
        && !model.contains("..")
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && matches!(
            action,
            "generateContent" | "streamGenerateContent" | "countTokens"
        ))
    .then_some((model, action))
}

pub fn check(protocol: &str, method: &str, path: &str, sse: bool) -> Result<()> {
    use Protocol::*;
    let wire = Protocol::parse(protocol)?;
    // sse means the Gemini query parameter. Chat, Anthropic and Responses
    // request streaming via the original JSON body.
    let allowed = match (wire, method, path) {
        (_, "GET", "v1/models") | (Gemini, "GET", "v1beta/models") => !sse,
        (Responses, "POST", "v1/responses" | "v1/responses/compact")
        | (Chat, "POST", "v1/chat/completions")
        | (Anthropic, "POST", "v1/messages") => !sse,
        (Gemini, "POST", _) => {
            gemini_route(path).is_some_and(|(_, action)| !sse || action == "streamGenerateContent")
        }
        _ => false,
    };
    ensure!(allowed, "unsupported gateway endpoint");
    Ok(())
}

pub fn check_model(protocol: &str, path: &str, payload: &Value, expected: &str) -> Result<()> {
    ensure!(
        payload.is_object() && !expected.is_empty(),
        "missing gateway model"
    );
    if Protocol::parse(protocol)? == Protocol::Gemini {
        let (model, _) = gemini_route(path).context("invalid Gemini route")?;
        // Discovery retains the resource name. The URL already contains models/.
        let expected = expected.strip_prefix("models/").unwrap_or(expected);
        ensure!(model == expected, "gateway model mismatch");
        // countTokens may additionally include a full generateContentRequest.
        for id in [
            payload.get("model"),
            payload.pointer("/generateContentRequest/model"),
            payload.pointer("/generate_content_request/model"),
        ]
        .into_iter()
        .flatten()
        {
            let id = id.as_str().context("invalid Gemini model")?;
            ensure!(
                id.strip_prefix("models/").unwrap_or(id) == expected,
                "gateway model mismatch"
            );
        }
    } else {
        ensure!(payload["model"] == expected, "gateway model mismatch");
    }
    Ok(())
}

pub fn url(protocol: &str, base: &str, path: &str, sse: bool) -> Result<Url> {
    let method = if matches!(path, "v1/models" | "v1beta/models") {
        "GET"
    } else {
        "POST"
    };
    check(protocol, method, path, sse)?;
    let mut url = Url::parse(base)?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    ensure!(
        url.has_host()
            && (url.scheme() == "https" || (local && url.scheme() == "http"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && !base.chars().any(char::is_control),
        "invalid gateway base URL"
    );
    // OpenAI-compatible and Anthropic base URLs include their version.
    // Gemini selects v1 or v1beta on the individual request.
    let suffix = if protocol == "gemini" {
        // A catalog may already include the granted API version.
        let version = url.path().trim_end_matches('/').rsplit('/').next();
        if let Some(prefix @ ("v1beta" | "v1")) = version {
            path.strip_prefix(prefix)
                .and_then(|tail| tail.strip_prefix('/'))
                .context("Gemini API version does not match the endpoint")?
        } else {
            path
        }
    } else {
        path.strip_prefix("v1/")
            .context("invalid gateway version")?
    };
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("invalid gateway base path"))?
        .pop_if_empty()
        .extend(suffix.split('/'));
    if sse {
        url.set_query(Some("alt=sse"));
    }
    Ok(url)
}

pub fn authorize(protocol: &str, req: RequestBuilder, secret: &str) -> Result<RequestBuilder> {
    ensure!(!secret.trim().is_empty(), "missing gateway credential");
    let mut value = HeaderValue::from_str(secret).context("invalid gateway credential")?;
    value.set_sensitive(true);
    Ok(match Protocol::parse(protocol)? {
        Protocol::Responses | Protocol::Chat => req.bearer_auth(secret),
        Protocol::Gemini => req.header("x-goog-api-key", value),
        Protocol::Anthropic => req
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn endpoints_are_scoped_to_one_method_and_wire_format() {
        let routes = [
            ("responses", "v1/responses"),
            ("responses", "v1/responses/compact"),
            ("chat", "v1/chat/completions"),
            ("anthropic", "v1/messages"),
            ("gemini", "v1/models/demo:generateContent"),
            ("gemini", "v1beta/models/demo:countTokens"),
            ("gemini", "v1beta/models/demo-v2.1:streamGenerateContent"),
        ];
        for wire in ["chat", "responses", "gemini", "anthropic"] {
            assert!(check(wire, "GET", "v1/models", false).is_ok());
            assert!(check(wire, "GET", "v1/models", true).is_err());
            assert!(check(wire, "POST", "v1/models", false).is_err());
            assert_eq!(
                check(wire, "GET", "v1beta/models", false).is_ok(),
                wire == "gemini"
            );
            for (owner, path) in routes {
                assert_eq!(check(wire, "POST", path, false).is_ok(), wire == owner);
                assert!(check(wire, "GET", path, false).is_err());
                assert_eq!(
                    check(wire, "POST", path, true).is_ok(),
                    wire == owner && path.ends_with(":streamGenerateContent")
                );
            }
        }
        for path in [
            "v1/models/../x:generateContent",
            "v1beta/models/..:generateContent",
            "v1/models/model:delete",
            "v1/models/https://example.invalid:generateContent",
            "v1/models/:generateContent",
            "v1/models/a%2Fb:generateContent",
            "v1/models/demo:generateContent?alt=sse",
        ] {
            assert!(check("gemini", "POST", path, false).is_err());
        }
        assert!(check("unknown", "GET", "v1/models", false).is_err());
        assert!(check("chat", "POST", "v1/chat/completions?extra", false).is_err());
    }

    #[test]
    fn exact_model_must_match_the_approved_local_route() {
        for (wire, path) in [
            ("chat", "v1/chat/completions"),
            ("responses", "v1/responses"),
            ("anthropic", "v1/messages"),
        ] {
            assert!(
                check_model(wire, path, &json!({"model":"demo","stream":true}), "demo").is_ok()
            );
            for bad in [
                json!({}),
                json!({"model":null}),
                json!({"model":"demo "}),
                json!({"model":"other"}),
            ] {
                assert!(check_model(wire, path, &bad, "demo").is_err());
            }
        }
        let path = "v1beta/models/demo:countTokens";
        let count = json!({"generateContentRequest":{"model":"models/demo"}});
        assert!(check_model("gemini", path, &count, "demo").is_ok());
        assert!(check_model("gemini", path, &count, "models/demo").is_ok());
        let other = json!({"generate_content_request":{"model":"models/other"}});
        assert!(check_model("gemini", path, &other, "demo").is_err());
        assert!(check_model("gemini", path, &json!({}), "different").is_err());
        assert!(check_model("gemini", path, &json!({"model":"other"}), "demo").is_err());
        assert!(
            check_model(
                "gemini",
                path,
                &json!({"generateContentRequest":{"model":"other"}}),
                "demo"
            )
            .is_err()
        );
    }

    #[test]
    fn preserve_endpoint_prefixes_and_only_forward_gemini_stream_hint() {
        for (wire, path) in [
            ("responses", "v1/responses/compact"),
            ("chat", "v1/chat/completions"),
            ("anthropic", "v1/messages"),
        ] {
            for base in [
                "https://example.invalid/team/v1",
                "https://example.invalid/team/v1/",
            ] {
                assert_eq!(
                    url(wire, base, path, false).unwrap().as_str(),
                    format!("https://example.invalid/team/{path}")
                );
            }
        }
        let path = "v1beta/models/demo:streamGenerateContent";
        assert_eq!(
            url("gemini", "http://127.0.0.1/tenant/v1beta", path, true)
                .unwrap()
                .as_str(),
            "http://127.0.0.1/tenant/v1beta/models/demo:streamGenerateContent?alt=sse"
        );
        assert!(url("gemini", "http://127.0.0.1/tenant/v1", path, true).is_err());
        assert_eq!(
            url("gemini", "http://[::1]:1234/tenant/", path, true)
                .unwrap()
                .as_str(),
            "http://[::1]:1234/tenant/v1beta/models/demo:streamGenerateContent?alt=sse"
        );
        assert!(
            url("gemini", "https://example.invalid", path, false)
                .unwrap()
                .query()
                .is_none()
        );
        for base in [
            "http://example.invalid",
            "https://a:b@example.invalid",
            "https://example.invalid?query",
            "https://example.invalid/#fragment",
            "file:///tmp/file",
        ] {
            assert!(url("gemini", base, path, false).is_err());
        }
    }

    #[test]
    fn apply_only_the_wire_specific_header_to_a_prepared_request() {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let req = || client.post("https://example.invalid");
        for (wire, header, credential) in [
            ("responses", "authorization", "Bearer synthetic"),
            ("chat", "authorization", "Bearer synthetic"),
            ("anthropic", "x-api-key", "synthetic"),
            ("gemini", "x-goog-api-key", "synthetic"),
        ] {
            let prepared = authorize(wire, req(), "synthetic")
                .unwrap()
                .build()
                .unwrap();
            assert_eq!(prepared.headers()[header], credential);
            assert!(prepared.headers()[header].is_sensitive());
            assert!(!format!("{prepared:?}").contains("synthetic"));
            if wire == "anthropic" {
                assert_eq!(prepared.headers()["anthropic-version"], "2023-06-01");
            }
            assert_eq!(
                prepared.headers().len(),
                if wire == "anthropic" { 2 } else { 1 }
            );
            assert!(authorize(wire, req(), "").is_err());
            assert!(authorize(wire, req(), "a\nb").is_err());
        }
    }
}
