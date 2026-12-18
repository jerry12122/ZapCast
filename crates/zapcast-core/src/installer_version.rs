// Numeric installer version for a SemVer release (docs/plan/auto-update.md §3).
//
// MSI versions must be numeric `major.minor.build`, and Windows Installer only
// compares those three fields (major and minor ≤ 255, build ≤ 65535). Dropping the
// pre-release tag made every `0.1.0-alpha.N` MSI read as `0.1.0`, so a newer alpha
// never upgraded an older one. The pre-release goes into the third field instead:
//
// build = patch × 1000 + stage × 100 + number,
// with stage alpha = 1, beta = 2, rc = 3, release = 9 and number 1–99.
//
// | version          | installer version |
// |------------------|-------------------|
// | 0.1.0-alpha.2    | 0.1.102           |
// | 0.1.0-rc.1       | 0.1.301           |
// | 0.1.0            | 0.1.900           |
// | 0.1.1-alpha.1    | 0.1.1101          |
//
// This file has no dependencies: `zapcast-app`'s build script `include!`s it to
// stamp the same numbers into zapcast.exe, and CI runs the `installer_version`
// example to get them for the MSI.

/// `(major, minor, build)` for a version such as `0.1.0-alpha.2`.
/// Build metadata after `+` is ignored.
pub fn installer_version(version: &str) -> Result<(u16, u16, u16), String> {
    let bad = |why: &str| {
        Err(format!(
            "cannot make an installer version from {version:?}: {why}"
        ))
    };
    let core_pre = version.split('+').next().unwrap_or(version);
    let (core, pre) = match core_pre.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (core_pre, None),
    };
    let nums: Vec<&str> = core.split('.').collect();
    if nums.len() != 3 {
        return bad("expected major.minor.patch");
    }
    let num = |s: &str| -> Option<u32> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let (Some(major), Some(minor), Some(patch)) = (num(nums[0]), num(nums[1]), num(nums[2])) else {
        return bad("major, minor and patch must be numbers");
    };
    if major > 255 || minor > 255 {
        return bad("major and minor must be at most 255");
    }
    if patch > 64 {
        return bad("patch must be at most 64 (the build field tops out at 65535)");
    }
    let (stage, number) = match pre {
        None => (9, 0),
        Some(pre) => {
            let Some((label, n)) = pre.split_once('.') else {
                return bad("pre-release must look like alpha.N, beta.N or rc.N");
            };
            let stage = match label {
                "alpha" => 1,
                "beta" => 2,
                "rc" => 3,
                _ => return bad("pre-release must be alpha, beta or rc"),
            };
            match num(n) {
                Some(n @ 1..=99) => (stage, n),
                _ => return bad("pre-release number must be 1 to 99"),
            }
        }
    };
    let build = patch * 1000 + stage * 100 + number;
    Ok((major as u16, minor as u16, build as u16))
}

/// The installer version as text, e.g. `0.1.102`.
pub fn installer_version_string(version: &str) -> Result<String, String> {
    installer_version(version).map(|(a, b, c)| format!("{a}.{b}.{c}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_table() {
        for (v, want) in [
            ("0.1.0-alpha.1", "0.1.101"),
            ("0.1.0-alpha.2", "0.1.102"),
            ("0.1.0-beta.1", "0.1.201"),
            ("0.1.0-rc.1", "0.1.301"),
            ("0.1.0", "0.1.900"),
            ("0.1.1-alpha.1", "0.1.1101"),
            ("1.2.3-rc.12+build.5", "1.2.3312"),
            ("255.255.64", "255.255.64900"),
        ] {
            assert_eq!(installer_version_string(v).unwrap(), want, "{v}");
        }
    }

    #[test]
    fn later_versions_sort_higher() {
        let order = [
            "0.1.0-alpha.1",
            "0.1.0-alpha.2",
            "0.1.0-alpha.99",
            "0.1.0-beta.1",
            "0.1.0-rc.1",
            "0.1.0",
            "0.1.1-alpha.1",
            "0.1.1",
            "0.2.0-alpha.1",
            "1.0.0",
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
            "0.1.0-alpha",
            "0.1.0-alpha.0",
            "0.1.0-alpha.100",
            "0.1.0-dev.1",
            "0.1.65",
            "256.0.0",
            "0.1.0-alpha.+1",
        ] {
            assert!(installer_version(v).is_err(), "{v} should be rejected");
        }
    }

    #[test]
    fn workspace_version_fits() {
        installer_version(env!("CARGO_PKG_VERSION")).unwrap();
    }
}
