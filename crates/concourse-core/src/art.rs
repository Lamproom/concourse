//! The icons Concourse draws itself: one set on a 24 px grid with one line
//! weight, as SVG path data. The box strokes and fills them in the color CSS
//! gives their tone, so a palette change recolors them too.

/// The side of the square the paths are drawn on.
pub const GRID: f64 = 24.0;
/// The lines' width on that grid.
pub const LINE: f64 = 1.6;
/// How much of the color a `soft` shape takes.
pub const SOFT: f64 = 0.16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Art {
    Lock,
    ScreensOff,
    Hold,
    Saver,
    Suspend,
    LogOut,
    Reboot,
    ShutDown,
}

/// A drawing's layers, bottom first. An empty one is skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layers {
    /// Filled with a tint of the color.
    pub soft: &'static str,
    /// Stroked.
    pub line: &'static str,
    /// Filled with the color.
    pub solid: &'static str,
}

impl Art {
    pub const ALL: [Art; 8] = [
        Art::Lock,
        Art::ScreensOff,
        Art::Hold,
        Art::Saver,
        Art::Suspend,
        Art::LogOut,
        Art::Reboot,
        Art::ShutDown,
    ];

    pub fn layers(self) -> Layers {
        const SCREEN: &str = "M4.7 4 H19.3 A2.2 2.2 0 0 1 21.5 6.2 V14.8 A2.2 2.2 0 0 1 19.3 17 H4.7 A2.2 2.2 0 0 1 2.5 14.8 V6.2 A2.2 2.2 0 0 1 4.7 4 Z";
        const SCREEN_LINE: &str = "M4.7 4 H19.3 A2.2 2.2 0 0 1 21.5 6.2 V14.8 A2.2 2.2 0 0 1 19.3 17 H4.7 A2.2 2.2 0 0 1 2.5 14.8 V6.2 A2.2 2.2 0 0 1 4.7 4 Z M8.5 20.5 H15.5 M12 17 V20.5";
        match self {
            // A padlock whose keyhole is the arch in Concourse's mark.
            Art::Lock => Layers {
                soft: "M7 10.5 H17 A2.5 2.5 0 0 1 19.5 13 V18.5 A2.5 2.5 0 0 1 17 21 H7 A2.5 2.5 0 0 1 4.5 18.5 V13 A2.5 2.5 0 0 1 7 10.5 Z",
                line: "M7 10.5 H17 A2.5 2.5 0 0 1 19.5 13 V18.5 A2.5 2.5 0 0 1 17 21 H7 A2.5 2.5 0 0 1 4.5 18.5 V13 A2.5 2.5 0 0 1 7 10.5 Z M7.5 10.5 V8 A4.5 4.5 0 0 1 16.5 8 V10.5",
                solid: "M10.4 18.2 V15.8 A1.6 1.6 0 0 1 13.6 15.8 V18.2 Z",
            },
            // A dark monitor with a moon on it.
            Art::ScreensOff => Layers {
                soft: SCREEN,
                line: SCREEN_LINE,
                solid: "M15.46 10.7 A3.24 3.24 0 1 1 11.94 7.18 A2.52 2.52 0 0 0 15.46 10.7 Z",
            },
            // A cup of something that keeps you awake.
            Art::Hold => Layers {
                soft: "M4 9 H17 V15.5 A4 4 0 0 1 13 19.5 H8 A4 4 0 0 1 4 15.5 Z",
                line: "M4 9 H17 V15.5 A4 4 0 0 1 13 19.5 H8 A4 4 0 0 1 4 15.5 Z M17 10.5 H18.2 A2.8 2.8 0 0 1 18.2 16.1 H17 M8.2 3 V5.6 M12.8 3 V5.6",
                solid: "",
            },
            // A monitor with a spark on it.
            Art::Saver => Layers {
                soft: SCREEN,
                line: SCREEN_LINE,
                solid: "M12 6.3 C12.4 9 13.5 10.1 16.2 10.5 C13.5 10.9 12.4 12 12 14.7 C11.6 12 10.5 10.9 7.8 10.5 C10.5 10.1 11.6 9 12 6.3 Z",
            },
            // A moon, asleep.
            Art::Suspend => Layers {
                soft: "M21 12.79 A9 9 0 1 1 11.21 3 A7 7 0 0 0 21 12.79 Z",
                line: "M21 12.79 A9 9 0 1 1 11.21 3 A7 7 0 0 0 21 12.79 Z M16 3 H20.2 L16 7.8 H20.2",
                solid: "",
            },
            // An arched door and the way out of it.
            Art::LogOut => Layers {
                soft: "M15.5 20.5 H4 V10 A5.75 5.75 0 0 1 15.5 10 Z",
                line: "M15.5 10.4 V10 A5.75 5.75 0 0 0 4 10 V20.5 H15.5 V17.5 M10.5 14 H21.5 M18 10.5 L21.5 14 L18 17.5",
                solid: "",
            },
            Art::Reboot => Layers {
                soft: "M20 12 A8 8 0 1 1 4 12 A8 8 0 0 1 20 12 Z",
                line: "M19.6 14.8 A8 8 0 1 1 17.7 6.5 L21 9.5 M21 4.5 V9.5 H16",
                solid: "",
            },
            Art::ShutDown => Layers {
                soft: "M20 12.4 A8 8 0 1 1 4 12.4 A8 8 0 0 1 20 12.4 Z",
                line: "M12 2.8 V11.2 M17.7 6.8 A8 8 0 1 1 6.3 6.8",
                solid: "",
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawing_has_lines_and_no_two_are_alike() {
        for (i, a) in Art::ALL.iter().enumerate() {
            assert!(!a.layers().line.is_empty(), "{a:?}");
            for b in &Art::ALL[i + 1..] {
                assert_ne!(a.layers(), b.layers(), "{a:?} and {b:?}");
            }
        }
    }
}
