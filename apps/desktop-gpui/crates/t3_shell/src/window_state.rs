//! Main window placement: restored at launch (if it still lands on a display) and saved 500 ms
//! after the last move or resize, and once more at quit.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{
    App, Bounds, Context, Pixels, Size, Subscription, Task, Window, WindowBounds, point, px, size,
};

use crate::prefs::{self, SavedWindow};

pub const MIN_WIDTH: f32 = 720.;
pub const MIN_HEIGHT: f32 = 480.;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// The top band of the window that must stay on a display so the user can grab it.
const TITLE_STRIP: f32 = 32.;
const MIN_VISIBLE_WIDTH: f32 = 96.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn overlap(&self, other: &Rect) -> (f32, f32) {
        let width = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let height = (self.y + self.height).min(other.y + other.height) - self.y.max(other.y);
        (width.max(0.), height.max(0.))
    }
}

impl From<Bounds<Pixels>> for Rect {
    fn from(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
        }
    }
}

/// The saved placement fitted to the displays, or `None` when its title strip is on no display.
pub fn validate(saved: &SavedWindow, displays: &[Rect]) -> Option<SavedWindow> {
    let values = [saved.x, saved.y, saved.width, saved.height];
    if values.iter().any(|value| !value.is_finite()) || saved.width <= 0. || saved.height <= 0. {
        return None;
    }
    let strip = Rect {
        x: saved.x,
        y: saved.y,
        width: saved.width,
        height: TITLE_STRIP,
    };
    let display = displays.iter().find(|display| {
        let (width, height) = strip.overlap(display);
        width >= MIN_VISIBLE_WIDTH && height >= TITLE_STRIP / 2.
    })?;
    let width = saved.width.max(MIN_WIDTH).min(display.width);
    let height = saved.height.max(MIN_HEIGHT).min(display.height);
    let x = saved.x.clamp(
        display.x - width + MIN_VISIBLE_WIDTH,
        display.x + display.width - MIN_VISIBLE_WIDTH,
    );
    let y = saved
        .y
        .clamp(display.y, display.y + display.height - TITLE_STRIP);
    Some(SavedWindow {
        x,
        y,
        width,
        height,
        ..*saved
    })
}

pub fn to_window_bounds(saved: &SavedWindow) -> WindowBounds {
    let bounds = Bounds::new(
        point(px(saved.x), px(saved.y)),
        size(px(saved.width), px(saved.height)),
    );
    if saved.fullscreen {
        WindowBounds::Fullscreen(bounds)
    } else if saved.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

pub fn from_window_bounds(bounds: WindowBounds) -> SavedWindow {
    let (rect, maximized, fullscreen) = match bounds {
        WindowBounds::Windowed(bounds) => (Rect::from(bounds), false, false),
        WindowBounds::Maximized(bounds) => (Rect::from(bounds), true, false),
        WindowBounds::Fullscreen(bounds) => (Rect::from(bounds), false, true),
    };
    SavedWindow {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
        maximized,
        fullscreen,
    }
}

/// Where the main window opens: the saved placement if it is still valid, else centered.
pub fn initial_bounds(default_size: Size<Pixels>, cx: &App) -> WindowBounds {
    let displays: Vec<Rect> = cx
        .displays()
        .iter()
        .map(|display| display.visible_bounds().into())
        .collect();
    prefs::path()
        .and_then(|path| prefs::load(&path).window)
        .and_then(|saved| validate(&saved, &displays))
        .map(|saved| to_window_bounds(&saved))
        .unwrap_or_else(|| WindowBounds::Windowed(Bounds::centered(None, default_size, cx)))
}

/// Saves one window's placement into `shell.json`. Keep the entity alive as long as the window.
pub struct WindowTracker {
    path: PathBuf,
    pending: Option<SavedWindow>,
    save: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl WindowTracker {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let bounds = cx.observe_window_bounds(window, |this, window, cx| {
            this.pending = Some(from_window_bounds(window.window_bounds()));
            this.save = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SAVE_DEBOUNCE).await;
                this.update(cx, |this, _| this.flush()).ok();
            }));
        });
        let quit = cx.on_app_quit(|this, _| {
            this.flush();
            async {}
        });
        Self {
            path,
            pending: None,
            save: None,
            _subscriptions: [bounds, quit],
        }
    }

    pub fn flush(&mut self) {
        self.save = None;
        let Some(window) = self.pending.take() else {
            return;
        };
        let mut prefs = prefs::load(&self.path);
        prefs.window = Some(window);
        if let Err(error) = prefs::save(&self.path, &prefs) {
            tracing::warn!("saving window state to {}: {error}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: Rect = Rect {
        x: 0.,
        y: 25.,
        width: 1512.,
        height: 920.,
    };
    const RIGHT: Rect = Rect {
        x: 1512.,
        y: 0.,
        width: 2560.,
        height: 1440.,
    };

    fn saved(x: f32, y: f32, width: f32, height: f32) -> SavedWindow {
        SavedWindow {
            x,
            y,
            width,
            height,
            maximized: false,
            fullscreen: false,
        }
    }

    #[test]
    fn keeps_a_window_on_screen() {
        let window = saved(100., 80., 1000., 700.);
        assert_eq!(validate(&window, &[DISPLAY]), Some(window));
    }

    #[test]
    fn drops_a_window_on_a_missing_display() {
        let window = saved(2000., 100., 1200., 800.);
        assert_eq!(validate(&window, &[DISPLAY]), None);
        assert_eq!(validate(&window, &[DISPLAY, RIGHT]), Some(window));
    }

    #[test]
    fn needs_the_title_strip_visible() {
        // Only the bottom of the window is on screen: the title bar is above the display.
        assert_eq!(validate(&saved(100., -600., 1000., 700.), &[DISPLAY]), None);
        // A sliver of the title strip narrower than the grab minimum does not count.
        assert_eq!(validate(&saved(1450., 100., 800., 600.), &[DISPLAY]), None);
    }

    #[test]
    fn fits_size_to_the_display_and_minimum() {
        let fitted = validate(&saved(0., 25., 4000., 3000.), &[DISPLAY]).unwrap();
        assert_eq!(
            (fitted.width, fitted.height),
            (DISPLAY.width, DISPLAY.height)
        );
        let fitted = validate(&saved(10., 40., 200., 100.), &[DISPLAY]).unwrap();
        assert_eq!((fitted.width, fitted.height), (MIN_WIDTH, MIN_HEIGHT));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(validate(&saved(f32::NAN, 0., 900., 700.), &[DISPLAY]), None);
        assert_eq!(validate(&saved(0., 30., 0., 700.), &[DISPLAY]), None);
        assert_eq!(validate(&saved(0., 30., 900., 700.), &[]), None);
    }

    #[test]
    fn keeps_maximized_and_fullscreen() {
        let window = SavedWindow {
            maximized: true,
            ..saved(100., 80., 1000., 700.)
        };
        let restored = validate(&window, &[DISPLAY]).unwrap();
        assert!(matches!(
            to_window_bounds(&restored),
            WindowBounds::Maximized(_)
        ));
        assert_eq!(from_window_bounds(to_window_bounds(&restored)), restored);
    }
}
