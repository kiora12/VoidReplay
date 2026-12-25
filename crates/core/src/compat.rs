//! What a given Windows build can do. Pure rules, no system calls.
use std::fmt;

/// `dwBuildNumber` as reported by the kernel. Zero means it is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct WindowsBuild(pub u32);

impl WindowsBuild {
    /// Windows 10 2004, the first build that can exclude a window from capture.
    pub const MINIMUM: Self = Self(19_041);

    /// An unknown build is allowed to try. Each API still reports its own failure.
    #[must_use]
    pub const fn supported(self) -> bool {
        self.0 == 0 || self.0 >= Self::MINIMUM.0
    }
}

impl fmt::Display for WindowsBuild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_builds_before_2004_are_refused() {
        for (build, supported) in
            [(0, true), (17_763, false), (18_363, false), (19_041, true), (26_100, true)]
        {
            assert_eq!(WindowsBuild(build).supported(), supported, "{build}");
        }
    }
}
