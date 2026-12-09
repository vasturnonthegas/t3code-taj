//! Follow-the-bottom state machine, ported from the web timeline
//! (`apps/web/src/components/chat/timelineViewport.ts`). GPUI's own tail mode re-arms on any
//! return to the end; these rules are stricter.

/// Pixels from the content end that still count as "at the end"; reaching this band again after
/// leaving it re-arms following (`MessagesTimeline.logic.ts` `TIMELINE_FOLLOW_REARM_THRESHOLD_PX`).
pub const END_BAND: f32 = 40.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    Following,
    /// The user navigated away. `at_end` stays true until the list reports leaving the end band,
    /// so input at the end cannot re-arm following by itself.
    Released {
        at_end: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowEvent {
    Navigated,
    FollowEnd,
    ReachedEnd,
    LeftEnd,
}

/// One user attempt to move the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigation {
    Wheel { up: bool },
    Key { up: bool },
    Command { releases_follow: bool },
}

impl Follow {
    pub fn transition(self, event: FollowEvent) -> Self {
        match event {
            FollowEvent::Navigated => match self {
                Self::Released { .. } => self,
                Self::Following => Self::Released { at_end: true },
            },
            FollowEvent::FollowEnd => Self::Following,
            FollowEvent::ReachedEnd => match self {
                Self::Released { at_end: false } => Self::Following,
                _ => self,
            },
            // While following, every streamed chunk leaves the end for a frame before the follow
            // scroll catches up; only a released list records it.
            FollowEvent::LeftEnd => match self {
                Self::Released { at_end: true } => Self::Released { at_end: false },
                _ => self,
            },
        }
    }

    pub fn is_following(self) -> bool {
        self == Self::Following
    }

    /// The scroll-to-bottom pill is offered only once the list has left the end band.
    pub fn wants_pill(self) -> bool {
        self == Self::Released { at_end: false }
    }
}

/// Whether a navigation can carry the viewport away from the live end. Downward input counts only
/// outside the end band: streamed growth makes "at end" flicker false for a frame, and a gesture
/// then must not release follow.
pub fn navigation_releases_follow(
    navigation: Navigation,
    content_scrolls_up: bool,
    away_from_end: bool,
) -> bool {
    match navigation {
        Navigation::Wheel { up } => up && content_scrolls_up,
        Navigation::Key { up: true } => content_scrolls_up,
        Navigation::Key { up: false } => away_from_end,
        Navigation::Command { releases_follow } => releases_follow,
    }
}

pub fn at_end(distance_from_end: f32) -> bool {
    distance_from_end <= END_BAND
}

#[cfg(test)]
mod tests {
    use super::*;
    use FollowEvent::*;

    #[test]
    fn navigating_at_the_end_cannot_rearm_until_the_list_leaves_and_returns() {
        let released = Follow::Following.transition(Navigated);
        assert_eq!(released, Follow::Released { at_end: true });
        assert_eq!(released.transition(ReachedEnd), released);
        let away = released.transition(LeftEnd);
        assert!(away.wants_pill());
        assert_eq!(away.transition(ReachedEnd), Follow::Following);
    }

    #[test]
    fn following_ignores_end_flicker_and_follow_end_always_rearms() {
        assert_eq!(Follow::Following.transition(LeftEnd), Follow::Following);
        assert_eq!(Follow::Following.transition(ReachedEnd), Follow::Following);
        let away = Follow::Released { at_end: false };
        assert_eq!(away.transition(Navigated), away);
        assert_eq!(away.transition(FollowEnd), Follow::Following);
    }

    #[test]
    fn downward_input_inside_the_end_band_keeps_following() {
        let wheel_down = Navigation::Wheel { up: false };
        assert!(!navigation_releases_follow(wheel_down, false, false));
        assert!(!navigation_releases_follow(wheel_down, false, true));
        assert!(navigation_releases_follow(
            Navigation::Wheel { up: true },
            true,
            false
        ));
        assert!(!navigation_releases_follow(
            Navigation::Wheel { up: true },
            false,
            false
        ));
        assert!(!navigation_releases_follow(
            Navigation::Key { up: false },
            false,
            false
        ));
        assert!(navigation_releases_follow(
            Navigation::Key { up: false },
            false,
            true
        ));
        assert!(!at_end(END_BAND + 1.));
        assert!(at_end(END_BAND));
    }
}
