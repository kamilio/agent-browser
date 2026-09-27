use agent_browser_dom::{DocumentQueries, DocumentTree, NodeKind};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserChallengeInput {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub url: Option<String>,
    pub title: Option<String>,
    pub text: Option<String>,
    pub structure: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserChallengeDiagnostic {
    pub kind: String,
    pub provider: String,
    pub confidence: String,
    pub evidence: Vec<String>,
    pub action: String,
    pub retry_after_seconds: Option<u32>,
}

pub fn classify_browser_challenge(
    input: &BrowserChallengeInput,
) -> Option<BrowserChallengeDiagnostic> {
    if !(100..=599).contains(&input.status) {
        return None;
    }

    let retry_after = input
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
        .and_then(|(_, v)| v.trim().parse::<u32>().ok())
        .filter(|&s| s <= 86_400);

    if let Some((_, val)) = input
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("cf-mitigated"))
    {
        if val.trim() == "challenge" {
            return Some(BrowserChallengeDiagnostic {
                kind: "challenge".to_owned(),
                provider: "cloudflare".to_owned(),
                confidence: "confirmed".to_owned(),
                evidence: vec!["cf-mitigated-challenge".to_owned()],
                action: "stop-and-request-user-handoff".to_owned(),
                retry_after_seconds: retry_after,
            });
        }
    }

    if input.status < 200 || matches!(input.status, 204 | 205) || (300..400).contains(&input.status)
    {
        return None;
    }

    let content_type = input
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })?;
    if content_type != "text/html" {
        return None;
    }

    if input.structure.as_deref() == Some("behavioral-challenge-shell-v1") {
        return Some(BrowserChallengeDiagnostic {
            kind: "challenge".to_owned(),
            provider: "unspecified".to_owned(),
            confidence: "possible".to_owned(),
            evidence: vec!["html-behavioral-challenge-shell".to_owned()],
            action: "stop-and-request-user-handoff".to_owned(),
            retry_after_seconds: retry_after,
        });
    }
    if input.structure.as_deref() == Some("continue-shopping-challenge-v1") {
        return Some(BrowserChallengeDiagnostic {
            kind: "challenge".to_owned(),
            provider: "unspecified".to_owned(),
            confidence: "possible".to_owned(),
            evidence: vec!["html-continue-shopping-challenge".to_owned()],
            action: "stop-and-request-user-handoff".to_owned(),
            retry_after_seconds: retry_after,
        });
    }

    let title_norm = collapse_lower(input.title.as_deref().unwrap_or(""));
    let text_norm = collapse_lower(input.text.as_deref().unwrap_or(""));

    if text_norm.starts_with(
        "this page requires javascript. please turn on javascript in your browser and refresh the page to view its content",
    ) || (text_norm.contains("javascript is not available")
        && text_norm.contains("javascript is disabled in this browser")
        && text_norm.contains("please enable javascript or switch to a supported browser"))
    {
        return Some(BrowserChallengeDiagnostic {
            kind: "javascript-required".to_owned(),
            provider: "unspecified".to_owned(),
            confidence: "possible".to_owned(),
            evidence: vec!["html-javascript-required".to_owned()],
            action: "stop-and-request-user-handoff".to_owned(),
            retry_after_seconds: retry_after,
        });
    }

    let is_challenge_title = matches!(
        title_norm.trim_end_matches(['.', '!', '…']),
        "just a moment"
            | "attention required! | cloudflare"
            | "security check"
            | "verify you are human"
            | "verify that you are human"
            | "are you human?"
            | "are you a human?"
            | "captcha"
            | "robot check"
            | "checking your browser - recaptcha"
            | "verifying connection"
            | "verifying your connection"
    );
    let is_challenge_text = text_norm.contains("verify you are human")
        || text_norm.contains("verify that you are human")
        || text_norm.contains("verifying you are human")
        || text_norm.contains("checking your browser")
        || text_norm.contains("enable javascript and cookies to continue");

    if is_challenge_title && is_challenge_text {
        let provider = if title_norm.contains("cloudflare") || text_norm.contains("cloudflare") {
            "cloudflare"
        } else {
            "unspecified"
        };
        return Some(BrowserChallengeDiagnostic {
            kind: "challenge".to_owned(),
            provider: provider.to_owned(),
            confidence: "possible".to_owned(),
            evidence: vec!["html-challenge-markers".to_owned()],
            action: "stop-and-request-user-handoff".to_owned(),
            retry_after_seconds: retry_after,
        });
    }

    if input.status == 403
        && (text_norm.starts_with("you've been blocked by network security")
            || text_norm.starts_with("you have been blocked by network security"))
    {
        return Some(BrowserChallengeDiagnostic {
            kind: "access-denied".to_owned(),
            provider: "unspecified".to_owned(),
            confidence: "possible".to_owned(),
            evidence: vec!["html-network-security-block".to_owned()],
            action: "stop-and-request-user-handoff".to_owned(),
            retry_after_seconds: retry_after,
        });
    }

    None
}

fn collapse_lower(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Inspects a `DocumentTree` and optional URL to detect structural anti-bot challenges
/// (`"behavioral-challenge-shell-v1"` or `"continue-shopping-challenge-v1"`),
/// mirroring `src/browser-challenge-structure.ts`.
pub fn detect_browser_challenge_structure(tree: &DocumentTree, url: &str) -> Option<&'static str> {
    // 1. Check Amazon continue-shopping structural challenge (`continue-shopping-challenge-v1`)
    let lower_url = url.trim().to_ascii_lowercase();
    if (lower_url.starts_with("https://www.amazon.com/")
        || lower_url.starts_with("https://amazon.com/")
        || lower_url.starts_with("https://www.amazon.co.uk/")
        || lower_url.starts_with("https://amazon.co.uk/"))
        && let Ok(Some(form_id)) = DocumentQueries::query_selector(tree, tree.root(), "form")
        && let Ok(form_node) = tree.get(form_id)
        && form_node.get_attribute("action") == Some("/errors_page/validateCaptcha")
        && form_node
            .get_attribute("method")
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("get"))
        && let Ok(Some(btn_id)) =
            DocumentQueries::query_selector(tree, form_id, "button[type=\"submit\"]")
        && tree
            .text_content(btn_id)
            .is_ok_and(|t| collapse_lower(&t) == "continue shopping")
    {
        return Some("continue-shopping-challenge-v1");
    }

    // 2. Check Akamai behavioral challenge shell (`behavioral-challenge-shell-v1`)
    let marker_ids = [
        "sec-if-cpt-container",
        "sec-bc-text-container",
        "sec-bc-tile-parent",
        "sec-bc-tile-container",
        "progress-button",
    ];
    for id in marker_ids {
        let sel = format!("#{id}");
        let Ok(Some(nid)) = DocumentQueries::query_selector(tree, tree.root(), &sel) else {
            return None;
        };
        let Ok(node) = tree.get(nid) else {
            return None;
        };
        if node.kind != NodeKind::Element {
            return None;
        }
        if id == "sec-if-cpt-container" {
            let role_ok = node.get_attribute("role") == Some("main");
            let hidden_ok = node.get_attribute("style").is_some_and(|s| {
                s.to_ascii_lowercase().contains("display")
                    && s.to_ascii_lowercase().contains("none")
            });
            if !role_ok || !hidden_ok {
                return None;
            }
        }
        if id == "progress-button"
            && (node.get_attribute("role") != Some("button")
                || node.get_attribute("disabled").is_none())
        {
            return None;
        }
    }
    let marker_classes = [".behavioral-content", ".behavioral-button", ".progress"];
    for cls in marker_classes {
        let Ok(Some(_)) = DocumentQueries::query_selector(tree, tree.root(), cls) else {
            return None;
        };
    }
    Some("behavioral-challenge-shell-v1")
}
