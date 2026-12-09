//! OS integration (lane S2): single instance, `tern://` links, window placement, notifications
//! and the dock badge. `t3_app` owns the windows, menus and key table and installs the router
//! that turns a [`link::Link`] into navigation.

pub mod alerts;
pub mod dock;
pub mod instance;
pub mod link;
pub mod prefs;
pub mod window_state;

use gpui_kit::{App, Global};
use t3_state::ThreadId;

use link::{Link, Target};

type RouteFn = Box<dyn Fn(Link, &mut App)>;

struct Router(RouteFn);

impl Global for Router {}

/// Installs the handler for in-app links and clicked notifications.
pub fn set_router(route: impl Fn(Link, &mut App) + 'static, cx: &mut App) {
    cx.set_global(Router(Box::new(route)));
}

pub fn route(link: Link, cx: &mut App) {
    // Taken out and put back so the handler may itself open links.
    if !cx.has_global::<Router>() {
        tracing::warn!(?link, "no link router installed");
        return;
    }
    let router = cx.remove_global::<Router>();
    (router.0)(link, cx);
    if !cx.has_global::<Router>() {
        cx.set_global(router);
    }
}

/// Opens a link from content or the OS: `tern://` routes in the app, http(s)/mailto go to the
/// default browser or mail app, anything else is refused.
pub fn open_url(url: &str, cx: &mut App) {
    match link::classify(url) {
        Target::App(link) => route(link, cx),
        Target::External(url) => cx.open_url(&url),
        Target::Refused => tracing::warn!(url, "refused to open link"),
    }
}

/// Clicking a thread notification opens that thread.
pub fn init(cx: &mut App) {
    cx.on_system_notification_response(|response, cx| {
        if let Some(id) = response.tag.strip_prefix(alerts::THREAD_TAG_PREFIX) {
            route(Link::Thread(ThreadId(id.to_owned())), cx);
        }
    });
}
