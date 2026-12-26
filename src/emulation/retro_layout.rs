//! Screen layouts shared by the built-in 3DS and Wii U renderers.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Top screen above the bottom one.
    Default,
    /// One screen only (the top, or the bottom when swapped).
    Single,
    /// The main screen large, the other small beside it.
    Large,
    SideBySide,
    /// AES composites the second screen independently of the main picture.
    Overlay,
}

impl Layout {
    pub const EMBEDDED: [Layout; 5] = [Layout::Default, Layout::Single, Layout::Large, Layout::SideBySide, Layout::Overlay];

    pub fn label(self) -> &'static str {
        match self {
            Layout::Default => "Top / Bottom",
            Layout::Single => "Single Screen",
            Layout::Large => "Large + Small Screen",
            Layout::SideBySide => "Side by Side",
            Layout::Overlay => "Subtle Overlay",
        }
    }
}

