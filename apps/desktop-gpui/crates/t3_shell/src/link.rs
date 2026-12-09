//! `tern://` deep links and the rule for every other link the app is asked to open.

use t3_state::{ProjectId, ThreadId};

pub const SCHEME: &str = "tern";

/// Where a `tern://` link goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// `tern://thread/<id>`
    Thread(ThreadId),
    /// `tern://new`: the new-thread composer.
    NewThread,
    /// `tern://project/<id>`: the new-thread composer in that project.
    Project(ProjectId),
    /// `tern://orchestrator`
    Orchestrator,
    /// `tern://settings` or `tern://settings/<page slug>`.
    Settings(Option<String>),
}

/// What to do with a URL the app was asked to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    App(Link),
    /// http(s) and mailto: hand to the OS (default browser / mail app).
    External(String),
    Refused,
}

pub fn parse(url: &str) -> Option<Link> {
    let url = url::Url::parse(url.trim()).ok()?;
    if url.scheme() != SCHEME {
        return None;
    }
    // `tern://thread/x` parses with host `thread`; `tern:thread/x` has no host.
    let mut segments: Vec<String> = url
        .host_str()
        .into_iter()
        .map(str::to_owned)
        .chain(url.path().split('/').map(str::to_owned))
        .filter(|segment| !segment.is_empty())
        .collect();
    for segment in &mut segments {
        *segment = percent_decode(segment)?;
    }
    match segments.as_slice() {
        [kind, id] if kind == "thread" => Some(Link::Thread(ThreadId(id.clone()))),
        [kind] if kind == "new" => Some(Link::NewThread),
        [kind, id] if kind == "project" => Some(Link::Project(ProjectId(id.clone()))),
        [kind] if kind == "orchestrator" => Some(Link::Orchestrator),
        [kind] if kind == "settings" => Some(Link::Settings(None)),
        [kind, page] if kind == "settings" => Some(Link::Settings(Some(page.clone()))),
        _ => None,
    }
}

pub fn classify(url: &str) -> Target {
    if let Some(link) = parse(url) {
        return Target::App(link);
    }
    match url::Url::parse(url.trim()) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https" | "mailto") => {
            Target::External(parsed.to_string())
        }
        _ => Target::Refused,
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert_eq!(
            parse("tern://thread/thr_123"),
            Some(Link::Thread(ThreadId("thr_123".into())))
        );
        assert_eq!(
            parse("tern://thread/a%20b/"),
            Some(Link::Thread(ThreadId("a b".into())))
        );
        assert_eq!(parse("tern://orchestrator"), Some(Link::Orchestrator));
        assert_eq!(parse("tern://orchestrator/"), Some(Link::Orchestrator));
        assert_eq!(parse("tern://new"), Some(Link::NewThread));
        assert_eq!(
            parse("tern://project/p1"),
            Some(Link::Project(ProjectId("p1".into())))
        );
        assert_eq!(parse("tern://settings"), Some(Link::Settings(None)));
        assert_eq!(
            parse("tern://settings/appearance"),
            Some(Link::Settings(Some("appearance".into())))
        );
        assert_eq!(
            parse("tern:thread/x"),
            Some(Link::Thread(ThreadId("x".into())))
        );
    }

    #[test]
    fn rejects() {
        assert_eq!(parse("t3code://thread/x"), None);
        assert_eq!(parse("tern://thread"), None);
        assert_eq!(parse("tern://thread/a/b"), None);
        assert_eq!(parse("tern://nope"), None);
        assert_eq!(parse("tern://thread/%zz"), None);
        assert_eq!(parse("not a url"), None);
    }

    #[test]
    fn classifies_other_links() {
        assert_eq!(
            classify("https://example.com/a?b=1"),
            Target::External("https://example.com/a?b=1".into())
        );
        assert_eq!(
            classify("mailto:a@example.com"),
            Target::External("mailto:a@example.com".into())
        );
        assert_eq!(classify("file:///etc/passwd"), Target::Refused);
        assert_eq!(classify("javascript:alert(1)"), Target::Refused);
        assert_eq!(classify("tern://bogus"), Target::Refused);
        assert_eq!(
            classify("tern://orchestrator"),
            Target::App(Link::Orchestrator)
        );
    }
}
