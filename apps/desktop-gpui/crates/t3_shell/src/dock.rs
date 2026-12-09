//! Dock badge (macOS). Other platforms: no-op.

/// Shows `count` on the dock icon; zero clears it. Must run on the main thread.
#[cfg(target_os = "macos")]
pub fn set_badge(count: usize) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let Some(main_thread) = MainThreadMarker::new() else {
        tracing::warn!("dock badge set off the main thread");
        return;
    };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    NSApplication::sharedApplication(main_thread)
        .dockTile()
        .setBadgeLabel(label.as_deref());
}

/// The label the dock icon shows now (`None` when clear or off the main thread).
#[cfg(target_os = "macos")]
pub fn badge_label() -> Option<String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let main_thread = MainThreadMarker::new()?;
    NSApplication::sharedApplication(main_thread)
        .dockTile()
        .badgeLabel()
        .map(|label| label.to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn set_badge(_count: usize) {}

#[cfg(not(target_os = "macos"))]
pub fn badge_label() -> Option<String> {
    None
}
