// Installer version for a release (docs/PACKAGING.md §2).
//
// ZapCast uses plain Semantic Versioning, `major.minor.patch`, with no
// pre-release tag: the MSI and zapcast.exe carry exactly the same three numbers
// (zapcast.exe as `major.minor.patch.0`). Windows Installer only compares those
// three fields (major and minor at most 255, patch at most 65535), so every
// release must raise one of them to upgrade the previous one:
//
// - patch (0.2.0 → 0.2.1): fixes only;
// - minor (0.2.1 → 0.3.0): new features, or anything incompatible while still 0.x;
// - major (0.x → 1.0.0): first stable release, then incompatible changes.
//
// A pre-release such as `0.1.0-alpha.2` is refused: MSI can't tell alpha.1 and
// alpha.2 apart, which is why every alpha MSI used to read 0.1.0. Pre-1.0
// releases are marked as pre-releases on GitHub instead.
//
// This file has no dependencies: `zapcast-app`'s build script `include!`s it to
// stamp the version into zapcast.exe, and CI runs the `installer_version`
// example to get it for the MSI.

/// `(major, minor, patch)` for a version such as `0.2.0`.
/// Build metadata after `+` is ignored; a pre-release tag is an error.
pub fn installer_version(version: &str) -> Result<(u16, u16, u16), String> {
    let bad = |why: &str| {
        Err(format!(
            "cannot make an installer version from {version:?}: {why}"
        ))
    };
    let core = version.split('+').next().unwrap_or(version);
    if core.contains('-') {
        return bad("use plain major.minor.patch with no pre-release tag (MSI can't order them)");
    }
    let nums: Vec<&str> = core.split('.').collect();
    if nums.len() != 3 {
        return bad("expected major.minor.patch");
    }
    let num = |s: &str| -> Option<u32> {
        if s.is_empty()
            || !s.bytes().all(|b| b.is_ascii_digit())
            || (s.len() > 1 && s.starts_with('0'))
        {
            return None;
        }
        s.parse().ok()
    };
    let (Some(major), Some(minor), Some(patch)) = (num(nums[0]), num(nums[1]), num(nums[2])) else {
        return bad("major, minor and patch must be numbers without leading zeros");
    };
    if major > 255 || minor > 255 || patch > 65535 {
        return bad("major and minor must be at most 255, patch at most 65535");
    }
    Ok((major as u16, minor as u16, patch as u16))
}

/// The installer version as text, e.g. `0.2.0`.
pub fn installer_version_string(version: &str) -> Result<String, String> {
    installer_version(version).map(|(a, b, c)| format!("{a}.{b}.{c}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_numbers_as_the_version() {
        for (v, want) in [
            ("0.2.0", "0.2.0"),
            ("0.2.1", "0.2.1"),
            ("1.0.0", "1.0.0"),
            ("1.2.3+build.5", "1.2.3"),
            ("255.255.65535", "255.255.65535"),
        ] {
            assert_eq!(installer_version_string(v).unwrap(), want, "{v}");
        }
    }

    #[test]
    fn later_versions_sort_higher() {
        // Also above every MSI built before this scheme: 0.1.0 (alpha.1, alpha.2)
        // and 0.1.102 (develop CI builds of 2026-12-18).
        let order = [
            "0.1.0", "0.1.102", "0.2.0", "0.2.1", "0.2.10", "0.3.0", "1.0.0", "1.0.1", "1.1.0",
            "2.0.0",
        ];
        let v: Vec<_> = order
            .iter()
            .map(|s| installer_version(s).unwrap())
            .collect();
        for w in v.windows(2) {
            assert!(w[0] < w[1], "{w:?}");
        }
    }

    #[test]
    fn rejects_what_does_not_fit() {
        for v in [
            "0.1",
            "0.1.0.1",
            "0.1.x",
            "0.1.0-alpha.2",
            "0.2.0-rc.1",
            "01.2.0",
            "0.2.00",
            "256.0.0",
            "0.256.0",
            "0.1.65536",
            "",
        ] {
            assert!(installer_version(v).is_err(), "{v:?} should be rejected");
        }
    }

    #[test]
    fn workspace_version_fits() {
        installer_version(env!("CARGO_PKG_VERSION")).unwrap();
    }
}
