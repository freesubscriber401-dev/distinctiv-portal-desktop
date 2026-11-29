//! Pure URL rules: which deep links are accepted and where each URL may open.

use tauri::Url;

const PORTAL_URL: &str = "https://distinctivmedia.com/portal/";
const SCHEME: &str = "distinctiv";
const PORTAL_DOMAIN: &str = "distinctivmedia.com";
/// The portal's Supabase project. Only its auth endpoints stay in the app; files served from its
/// storage open in the browser so they never replace the portal page.
const SUPABASE_HOST: &str = "zxivqikfweldwldejavq.supabase.co";

pub fn portal_url() -> Url {
    Url::parse(PORTAL_URL).expect("PORTAL_URL is valid")
}

/// Turns `distinctiv://portal[?task=ID]` into the portal page it stands for. The result is always
/// the portal URL, plus a task ID only if that ID is valid. Anything else is `None`.
pub fn deep_link_target(url: &Url) -> Option<Url> {
    let is_portal = url.scheme() == SCHEME
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("portal"))
        && matches!(url.path(), "" | "/")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none();
    if !is_portal {
        return None;
    }

    let mut target = portal_url();
    let task = url.query_pairs().find(|(key, _)| key == "task");
    if let Some((_, id)) = task.filter(|(_, id)| is_task_id(id)) {
        target.query_pairs_mut().append_pair("task", &id);
    }
    Some(target)
}

/// The first accepted deep link in a command line (Windows and Linux pass links as arguments).
pub fn deep_link_in_args<S: AsRef<str>>(args: &[S]) -> Option<Url> {
    args.iter()
        .skip(1)
        .filter_map(|arg| Url::parse(arg.as_ref()).ok())
        .find_map(|url| deep_link_target(&url))
}

/// `^[A-Za-z0-9_-]{1,64}$`
fn is_task_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

#[derive(Debug, PartialEq, Eq)]
pub enum Destination {
    /// Load it in the portal window.
    App,
    /// Our own domain over plain http: load the https version in the portal window.
    Upgrade(Url),
    /// Hand it to the operating system (default browser, mail app, Slack).
    System,
    /// Do nothing.
    Block,
}

pub fn destination(url: &Url) -> Destination {
    match url.scheme() {
        "https" if is_app_page(url) => Destination::App,
        "http" if is_app_page(url) => {
            let mut secure = url.clone();
            match secure.set_scheme("https") {
                Ok(()) => Destination::Upgrade(secure),
                Err(()) => Destination::Block,
            }
        }
        "http" | "https" | "mailto" | "tel" | "slack" => Destination::System,
        "about" if matches!(url.path(), "blank" | "srcdoc") => Destination::App,
        // Files the portal builds in memory, such as its backup download.
        "blob" if Url::parse(url.path()).is_ok_and(|inner| is_portal_domain(&inner)) => {
            Destination::App
        }
        // Includes `distinctiv:` and `web+distinctiv:`: the portal uses them to jump from a browser
        // tab into the app, and we are already in the app, so acting on them could reload forever.
        // Also file:, data:, javascript: and any protocol handler a link has no business starting.
        _ => Destination::Block,
    }
}

fn is_app_page(url: &Url) -> bool {
    is_portal_domain(url)
        || (url.host_str() == Some(SUPABASE_HOST)
            && url.port().is_none()
            && url.path().starts_with("/auth/v1/"))
}

pub fn is_portal_domain(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.port().is_none()
        && url.host_str().is_some_and(|host| {
            host.strip_suffix(PORTAL_DOMAIN)
                .is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(link: &str) -> Option<String> {
        deep_link_target(&Url::parse(link).unwrap()).map(|url| url.to_string())
    }

    fn dest(url: &str) -> Destination {
        destination(&Url::parse(url).unwrap())
    }

    #[test]
    fn deep_link_opens_task() {
        let expected = Some("https://distinctivmedia.com/portal/?task=aB3_-9".to_string());
        assert_eq!(target("distinctiv://portal?task=aB3_-9"), expected);
        assert_eq!(target("distinctiv://portal/?task=aB3_-9"), expected);
        assert_eq!(
            target("DISTINCTIV://Portal/?x=1&task=aB3_-9#hash"),
            expected
        );
    }

    #[test]
    fn deep_link_without_usable_task_opens_portal() {
        let too_long = format!("distinctiv://portal?task={}", "a".repeat(65));
        for link in [
            "distinctiv://portal",
            "distinctiv://portal/",
            "distinctiv://portal?task=",
            "distinctiv://portal?task=a%20b",
            "distinctiv://portal?task=abc%0A",
            "distinctiv://portal?task=%27);alert(1)//",
            "distinctiv://portal?task=..%2F..%2Fevil",
            "distinctiv://portal?task=x%26admin%3D1",
            "distinctiv://portal?task=%D0%B0",
            too_long.as_str(),
        ] {
            assert_eq!(target(link).as_deref(), Some(PORTAL_URL), "{link}");
        }
    }

    #[test]
    fn deep_link_accepts_exactly_64_characters() {
        let id = "a".repeat(64);
        assert_eq!(
            target(&format!("distinctiv://portal?task={id}")),
            Some(format!("{PORTAL_URL}?task={id}"))
        );
    }

    #[test]
    fn other_links_are_rejected() {
        for link in [
            "distinctiv://evil.com?task=abc",
            "distinctiv://portal.evil.com?task=abc",
            "distinctiv://portal/admin?task=abc",
            "distinctiv://user@portal?task=abc",
            "distinctiv://portal:80?task=abc",
            "distinctiv:portal?task=abc",
            "web+distinctiv://portal?task=abc",
            "https://distinctivmedia.com/portal/?task=abc",
        ] {
            assert_eq!(target(link), None, "{link}");
        }
    }

    #[test]
    fn finds_deep_link_in_arguments() {
        let hit = deep_link_in_args(&["app.exe", "--flag", "distinctiv://portal?task=abc"]);
        assert_eq!(hit.unwrap().as_str(), format!("{PORTAL_URL}?task=abc"));
        assert_eq!(deep_link_in_args(&["distinctiv://portal"]), None);
        assert_eq!(deep_link_in_args(&["app.exe", "C:\\x.txt"]), None);
        assert_eq!(deep_link_in_args::<&str>(&[]), None);
    }

    #[test]
    fn portal_and_login_stay_in_the_app() {
        for url in [
            "https://distinctivmedia.com/portal/?task=abc",
            "https://www.distinctivmedia.com/",
            "https://zxivqikfweldwldejavq.supabase.co/auth/v1/verify?token=x",
            "about:blank",
            "blob:https://distinctivmedia.com/0b1c",
        ] {
            assert_eq!(dest(url), Destination::App, "{url}");
        }
        assert_eq!(
            dest("http://distinctivmedia.com/portal/"),
            Destination::Upgrade(portal_url())
        );
    }

    #[test]
    fn everything_else_leaves_the_app() {
        for url in [
            "https://frame.io/x",
            "https://f.io/x",
            "https://drive.google.com/x",
            "https://youtu.be/x",
            "https://app.slack.com/x",
            "http://example.com/",
            "https://zxivqikfweldwldejavq.supabase.co/storage/v1/object/public/a.png",
            "https://other.supabase.co/auth/v1/verify",
            "https://evildistinctivmedia.com/",
            "https://distinctivmedia.com.evil.com/",
            "https://distinctivmedia.com@evil.com/",
            "https://distinctivmedia.com:8443/",
            "mailto:a@b.co",
            "slack://channel?id=1",
        ] {
            assert_eq!(dest(url), Destination::System, "{url}");
        }
    }

    #[test]
    fn unsafe_schemes_are_blocked() {
        for url in [
            "web+distinctiv://portal?task=abc",
            "distinctiv://portal?task=abc",
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "data:text/html,hi",
            "ms-settings:",
            "blob:https://evil.com/0b1c",
            "about:config",
        ] {
            assert_eq!(dest(url), Destination::Block, "{url}");
        }
    }
}
