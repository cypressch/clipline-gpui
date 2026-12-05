//! 版本号来自工作区 Cargo.toml，经 Cargo 注入。

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CHANNEL: &str = if cfg!(debug_assertions) {
    "dev"
} else {
    "portable"
};

pub fn build_stamp() -> &'static str {
    option_env!("CLIPLINE_BUILD_STAMP").unwrap_or("dev")
}

pub fn parse(tag: &str) -> Option<semver::Version> {
    let tag = tag.trim();
    semver::Version::parse(tag.strip_prefix(['v', 'V']).unwrap_or(tag)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_tags_by_semver_precedence() {
        let v = |s| parse(s).unwrap();
        assert!(v("V2.1.0") > v("2.0.9"));
        assert!(v("2.1.0-rc.10") > v("2.1.0-rc.2"));
        assert!(v("2.1.0") > v("2.1.0-rc.10"));
        assert_eq!(
            v("2.1.0+build").cmp_precedence(&v("v2.1.0")),
            std::cmp::Ordering::Equal
        );
        assert!(parse("v2.01.0").is_none());
    }
}
