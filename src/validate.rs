//! Validation of parsed package data.
//!
//! The generation step (`blfs-dep gen`) turns parsed packages into build
//! scripts; a package whose download data is malformed (empty URL, wrong
//! checksum shape, basename that does not match the URL) would silently
//! produce a broken script. [`package_issues`] applies the validity rules
//! to one package; [`validate_packages`] collects them book-wide. The
//! pedantic tests compare the result against an explicit exception registry,
//! so any change in the book's data quality shows up as a test failure.

use std::collections::BTreeMap;

use crate::models::Package;

/// One validation issue, as a stable machine-readable token.
///
/// * `url-scheme` — download URL has no http(s)/ftp scheme.
/// * `url-not-archive` — download URL does not end in an archive extension
///   (the book sometimes points at a directory listing instead).
/// * `filename-mismatch` — the recorded basename is not the URL's last
///   path segment.
/// * `md5-invalid` — MD5 sum present but not 32 hex digits.
/// * `missing-version` — the package has a download but no version.
pub fn package_issues(pkg: &Package) -> Vec<String> {
    let mut issues = Vec::new();
    if let Some(dl) = &pkg.download {
        if let Some(url) = dl.url.as_deref() {
            let lower = url.to_ascii_lowercase();
            let scheme_ok = lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("ftp://");
            if !scheme_ok {
                issues.push("url-scheme".into());
            } else if !crate::entities::Entities::is_archive_url(url) {
                issues.push("url-not-archive".into());
            }
            match dl.filename.as_deref() {
                Some(name) => {
                    let base = url.rsplit('/').next().unwrap_or("");
                    if name != base {
                        issues.push("filename-mismatch".into());
                    }
                }
                // A directory-listing URL (trailing slash) has no basename
                // to record — `None` is consistent there.
                None => {
                    if !url.ends_with('/') {
                        issues.push("filename-mismatch".into());
                    }
                }
            }
        }
        if let Some(md5) = dl.md5sum.as_deref()
            && !crate::entities::Entities::is_md5(md5)
        {
            issues.push("md5-invalid".into());
        }
    }
    // A downloadable package without a version cannot produce a complete
    // script header; the book's Perl-module pages keep their versions under
    // the CPAN name (see the test registry).
    let has_version = pkg.version.as_deref().is_some_and(|v| !v.trim().is_empty());
    if pkg.download.is_some() && !has_version {
        issues.push("missing-version".into());
    }
    issues
}

/// Validate every package; returns `name -> issues` for the packages that
/// have at least one issue.
pub fn validate_packages(pkgs: &[Package]) -> BTreeMap<String, Vec<String>> {
    pkgs.iter()
        .filter_map(|p| {
            let issues = package_issues(p);
            (!issues.is_empty()).then(|| (p.name.clone(), issues))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{Expansion, parse_book_with};
    use std::collections::BTreeSet;
    use std::path::Path;

    /// Packages whose version the book does not expose under a
    /// `{pkg}-version` entity. Categories (book conventions, not bugs):
    ///   * `perl-*` — versions live under the CPAN name
    ///     (`Algorithm-Diff-version`), not the sect2 id.
    ///   * KDE / LXQt / Plasma apps — versions live under shared family
    ///     entities (`kf6apps-version`, `lxqt-version`, `plasma-version`).
    ///   * DocBook / SGML DTD pages — version entities named after the
    ///     release train, not the section id.
    ///   * misc — `glslc`, `libjpeg`, `opentimelineio`, kernel-helper
    ///     sections (`*-kernel`), `tl-installer`, `wireless_tools`.
    ///
    /// Any change here means the book's data changed — review on purpose.
    const VERSION_EXEMPT: &[&str] = &[
        "DocBook",
        "ark",
        "breeze-icons",
        "bridgeutils-kernel",
        "docbook-xsl-ns",
        "docbook5",
        "dolphin",
        "dolphin-plugins",
        "extra-cmake-modules",
        "falkon",
        "glslc",
        "gst-plugins-rs",
        "gwenview",
        "k3b",
        "kate",
        "kdenlive",
        "kea",
        "kea-dhcp-kernel",
        "khelpcenter",
        "kio-extras",
        "kmix",
        "konversation",
        "kwave",
        "libjpeg",
        "libkcddb",
        "libkdcraw",
        "libkexiv2",
        "lxqt-about",
        "lxqt-admin",
        "lxqt-globalkeys",
        "lxqt-kconfig",
        "lxqt-kidletime",
        "lxqt-kwayland",
        "lxqt-kwindowsystem",
        "lxqt-layer-shell-qt",
        "lxqt-libkscreen",
        "lxqt-menu-data",
        "lxqt-openssh-askpass",
        "lxqt-policykit",
        "lxqt-qtplugin",
        "lxqt-solid",
        "lxqt-sudo",
        "lxqt-themes",
        "okular",
        "opentimelineio",
        "perl-algorithm-diff",
        "perl-alien-build",
        "perl-alien-build-plugin-download-gitlab",
        "perl-alien-libxml2",
        "perl-archive-zip",
        "perl-autovivification",
        "perl-b-cow",
        "perl-b-hooks-endofscope",
        "perl-business-isbn",
        "perl-business-isbn-data",
        "perl-business-ismn",
        "perl-business-issn",
        "perl-capture-tiny",
        "perl-class-accessor",
        "perl-class-data-inheritable",
        "perl-class-inspector",
        "perl-class-singleton",
        "perl-class-tiny",
        "perl-clone",
        "perl-clone-pp",
        "perl-config-autoconf",
        "perl-cpan-meta-check",
        "perl-data-compare",
        "perl-data-dump",
        "perl-data-uniqid",
        "perl-datetime",
        "perl-datetime-calendar-julian",
        "perl-datetime-format-builder",
        "perl-datetime-format-strptime",
        "perl-datetime-locale",
        "perl-datetime-timezone",
        "perl-devel-stacktrace",
        "perl-dist-checkconflicts",
        "perl-encode-eucjpascii",
        "perl-encode-jis2k",
        "perl-encode-locale",
        "perl-eval-closure",
        "perl-exception-class",
        "perl-exporter-tiny",
        "perl-extutils-config",
        "perl-extutils-helpers",
        "perl-extutils-installpaths",
        "perl-extutils-libbuilder",
        "perl-ffi-checklib",
        "perl-file-chdir",
        "perl-file-copy-recursive",
        "perl-file-fcntllock",
        "perl-file-find-rule",
        "perl-file-listing",
        "perl-file-sharedir",
        "perl-file-sharedir-install",
        "perl-file-slurper",
        "perl-file-which",
        "perl-html-parser",
        "perl-html-tagset",
        "perl-http-cookiejar",
        "perl-http-cookies",
        "perl-http-daemon",
        "perl-http-date",
        "perl-http-message",
        "perl-http-negotiate",
        "perl-io-html",
        "perl-ipc-run3",
        "perl-ipc-system-simple",
        "perl-libwww-perl",
        "perl-lingua-translit",
        "perl-list-allutils",
        "perl-list-moreutils",
        "perl-list-moreutils-xs",
        "perl-list-someutils",
        "perl-list-someutils-xs",
        "perl-list-utilsby",
        "perl-log-log4perl",
        "perl-lwp-mediatypes",
        "perl-lwp-protocol-https",
        "perl-mime-base32",
        "perl-mime-charset",
        "perl-module-build",
        "perl-module-build-tiny",
        "perl-module-implementation",
        "perl-module-pluggable",
        "perl-module-runtime",
        "perl-mro-compat",
        "perl-namespace-autoclean",
        "perl-namespace-clean",
        "perl-net-dns",
        "perl-net-http",
        "perl-net-ssleay",
        "perl-number-compare",
        "perl-package-stash",
        "perl-params-validate",
        "perl-params-validationcompiler",
        "perl-parse-recdescent",
        "perl-path-tiny",
        "perl-perlio-utf8_strict",
        "perl-regexp-common",
        "perl-role-tiny",
        "perl-scope-guard",
        "perl-sgmlspm",
        "perl-sort-key",
        "perl-specio",
        "perl-sub-exporter-progressive",
        "perl-sub-quote",
        "perl-sub-uplevel",
        "perl-term-table",
        "perl-test-command",
        "perl-test-deep",
        "perl-test-differences",
        "perl-test-exception",
        "perl-test-fatal",
        "perl-test-file",
        "perl-test-file-sharedir",
        "perl-test-leaktrace",
        "perl-test-needs",
        "perl-test-requires",
        "perl-test-requiresinternet",
        "perl-test-simple",
        "perl-test-utf8",
        "perl-test-warnings",
        "perl-test-without-module",
        "perl-test2-plugin-nowarnings",
        "perl-text-bibtex",
        "perl-text-csv",
        "perl-text-csv_xs",
        "perl-text-diff",
        "perl-text-glob",
        "perl-text-roman",
        "perl-tie-cycle",
        "perl-timedate",
        "perl-try-tiny",
        "perl-unicode-collate",
        "perl-unicode-linebreak",
        "perl-uri",
        "perl-variable-magic",
        "perl-www-robotrules",
        "perl-xml-libxml",
        "perl-xml-libxml-simple",
        "perl-xml-libxslt",
        "perl-xml-namespacesupport",
        "perl-xml-parser",
        "perl-xml-sax",
        "perl-xml-sax-base",
        "perl-xml-simple",
        "perl-xml-writer",
        "plasma-activities",
        "plasma-activities-stats",
        "sane-kernel",
        "sgml-dtd",
        "sgml-dtd-3",
        "tl-installer",
        "wireless-tools-kernel",
        "wireless_tools",
    ];

    /// Packages whose download URL points at a directory listing instead of
    /// a single archive — the book's own convention for these projects
    /// (the upstream site publishes per-file directories, no checksums).
    const DIRECTORY_URL_EXEMPT: &[&str] = &[
        "alsa",
        "kf6-frameworks",
        "kf6-intro",
        "plasma-build",
        "xcb-utilities",
        "xorg7-app",
        "xorg7-font",
        "xorg7-legacy",
        "xorg7-lib",
    ];

    /// The pedantic book-wide validation: every package's URL / MD5 /
    /// VERSION / basename must be valid, except for the documented book
    /// conventions above. The registry is checked in both directions — an
    /// unregistered issue fails, and a stale registry entry fails too.
    fn dl(url: Option<&str>, md5: Option<&str>, filename: Option<&str>) -> crate::models::Download {
        crate::models::Download {
            url: url.map(String::from),
            md5sum: md5.map(String::from),
            filename: filename.map(String::from),
            size: None,
        }
    }

    fn pkg(download: Option<crate::models::Download>, version: Option<&str>) -> Package {
        Package {
            name: "test".into(),
            version: version.map(String::from),
            source: "t.xml".into(),
            dependencies: Vec::new(),
            installation: Vec::new(),
            download,
            extra_downloads: Vec::new(),
        }
    }

    #[test]
    fn well_formed_package_has_no_issues() {
        let p = pkg(
            Some(dl(
                Some("https://example.org/test-1.0.tar.gz"),
                Some("0123456789abcdef0123456789abcdef"),
                Some("test-1.0.tar.gz"),
            )),
            Some("1.0"),
        );
        assert!(package_issues(&p).is_empty());
        // No download at all (front matter, config sections): no issues.
        assert!(package_issues(&pkg(None, None)).is_empty());
    }

    #[test]
    fn each_issue_token_fires() {
        // url-scheme (a file:// URL is not a download scheme at all)
        let p = pkg(
            Some(dl(
                Some("file:///test-1.0.tar.gz"),
                None,
                Some("test-1.0.tar.gz"),
            )),
            Some("1.0"),
        );
        assert_eq!(package_issues(&p), vec!["url-scheme"]);
        // url-not-archive (directory listing)
        let p = pkg(
            Some(dl(Some("https://example.org/pub/"), None, None)),
            Some("1.0"),
        );
        assert_eq!(package_issues(&p), vec!["url-not-archive"]);
        // md5-invalid
        let p = pkg(
            Some(dl(
                Some("https://example.org/test-1.0.tar.gz"),
                Some("nothex"),
                Some("test-1.0.tar.gz"),
            )),
            Some("1.0"),
        );
        assert_eq!(package_issues(&p), vec!["md5-invalid"]);
        // filename-mismatch
        let p = pkg(
            Some(dl(
                Some("https://example.org/test-1.0.tar.gz"),
                Some("0123456789abcdef0123456789abcdef"),
                Some("other-2.0.tar.gz"),
            )),
            Some("1.0"),
        );
        assert_eq!(package_issues(&p), vec!["filename-mismatch"]);
        // missing-version: download present, version absent
        let p = pkg(
            Some(dl(
                Some("https://example.org/test-1.0.tar.gz"),
                Some("0123456789abcdef0123456789abcdef"),
                Some("test-1.0.tar.gz"),
            )),
            None,
        );
        assert_eq!(package_issues(&p), vec!["missing-version"]);
        // A version that is only whitespace counts as missing.
        let p = pkg(
            Some(dl(
                Some("https://example.org/test-1.0.tar.gz"),
                None,
                Some("test-1.0.tar.gz"),
            )),
            Some("  "),
        );
        assert_eq!(package_issues(&p), vec!["missing-version"]);
        // Multiple issues stack up: directory URL + bad md5 + mismatched
        // basename + missing version.
        let p = pkg(
            Some(dl(
                Some("https://example.org/pub/"),
                Some("zz"),
                Some("pub"),
            )),
            None,
        );
        let iss = package_issues(&p);
        assert!(iss.contains(&"url-not-archive".to_string()));
        assert!(iss.contains(&"md5-invalid".to_string()));
        assert!(iss.contains(&"filename-mismatch".to_string()));
        assert!(iss.contains(&"missing-version".to_string()));
        assert!(!iss.contains(&"url-scheme".to_string()));
    }

    #[test]
    fn real_book_download_data_is_valid() {
        let book = Path::new(env!("CARGO_MANIFEST_DIR")).join("blfs-git");
        if !book.is_dir() {
            return; // submodule not checked out
        }
        let pkgs = parse_book_with(&book, Expansion::Libxml2).unwrap();
        let issues = validate_packages(&pkgs);

        let version_exempt: BTreeSet<&str> = VERSION_EXEMPT.iter().copied().collect();
        let dir_exempt: BTreeSet<&str> = DIRECTORY_URL_EXEMPT.iter().copied().collect();
        let by_name: BTreeMap<&str, &Package> = pkgs.iter().map(|p| (p.name.as_str(), p)).collect();

        let mut unregistered: Vec<String> = Vec::new();
        let mut stale_version: Vec<&str> = Vec::new();
        let mut stale_dir: Vec<&str> = Vec::new();

        for (name, iss) in &issues {
            let only_missing_version = iss.iter().all(|i| i == "missing-version");
            let only_dir_url = iss.iter().all(|i| i == "url-not-archive");
            let ok_version = only_missing_version && version_exempt.contains(name.as_str());
            let ok_dir = only_dir_url && dir_exempt.contains(name.as_str());
            if !ok_version && !ok_dir {
                unregistered.push(format!("{name}: {iss:?}"));
            }
        }
        for name in VERSION_EXEMPT {
            match issues.get(*name) {
                Some(iss) if iss.iter().all(|i| i == "missing-version") => {}
                _ => stale_version.push(name),
            }
        }
        for name in DIRECTORY_URL_EXEMPT {
            match issues.get(*name) {
                Some(iss) if iss.iter().all(|i| i == "url-not-archive") => {}
                _ => stale_dir.push(name),
            }
        }

        assert!(
            unregistered.is_empty(),
            "packages with unregistered validation issues:\n{}",
            unregistered.join("\n")
        );
        assert!(
            stale_version.is_empty(),
            "VERSION_EXEMPT entries that no longer lack a version: {stale_version:?}"
        );
        assert!(
            stale_dir.is_empty(),
            "DIRECTORY_URL_EXEMPT entries that no longer have a directory URL: {stale_dir:?}"
        );

        // Sanity: the registry covers a real share of the book, and every
        // exempt package actually exists in it.
        assert!(VERSION_EXEMPT.len() > 100);
        assert!(DIRECTORY_URL_EXEMPT.len() >= 9);
        for name in VERSION_EXEMPT.iter().chain(DIRECTORY_URL_EXEMPT.iter()) {
            assert!(
                by_name.contains_key(name),
                "registry entry {name} is not a package of the book"
            );
        }
    }
}
