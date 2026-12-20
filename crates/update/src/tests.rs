// SPDX-License-Identifier: GPL-3.0-or-later
//! The fixture in `testdata/` was made with `cargo xtask update-keygen` (a
//! throwaway key, not the release key) and `cargo xtask update-manifest`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use semver::Version;

use super::*;

const MANIFEST: &[u8] = include_bytes!("../testdata/latest.json");
const SIGNATURE: &str = include_str!("../testdata/latest.json.minisig");
const FIXTURE_KEY: &str = include_str!("../testdata/fixture.pub");

fn config(current: &str, installation: Installation) -> UpdateConfig {
    UpdateConfig {
        endpoint: "http://127.0.0.1:1/latest.json".to_owned(),
        keys: vec![FIXTURE_KEY.trim().to_owned()],
        product: PRODUCT.to_owned(),
        current: Version::parse(current).unwrap_or_else(|_| Version::new(0, 0, 0)),
        platform: Some("macos-arm64"),
        installation,
        user_agent: "test".to_owned(),
    }
}

fn mac_app() -> Installation {
    Installation::MacApp {
        bundle: PathBuf::from("/Applications/FerroSchem.app"),
    }
}

#[test]
fn only_a_signed_manifest_offers_a_newer_version() -> Result<(), String> {
    let keys = vec![FIXTURE_KEY.trim().to_owned()];
    verify_manifest(MANIFEST, SIGNATURE, &keys)?;

    // One changed byte, or the release key in place of the fixture's, fails.
    let mut changed = MANIFEST.to_vec();
    if let Some(b) = changed.iter_mut().find(|b| **b == b'7') {
        *b = b'8';
    }
    assert!(verify_manifest(&changed, SIGNATURE, &keys).is_err());
    let release_keys: Vec<String> = keys::TRUSTED.iter().map(|k| (*k).to_owned()).collect();
    assert!(verify_manifest(MANIFEST, SIGNATURE, &release_keys).is_err());

    let manifest = Manifest::parse(MANIFEST, PRODUCT)?;
    match evaluate(manifest.clone(), &config("0.1.0", mac_app())) {
        CheckOutcome::Available(offer) => {
            assert_eq!(offer.version, Version::new(0, 2, 0));
            assert_eq!(offer.manual_reason, None);
            let file = offer.file.ok_or("no file offered")?;
            assert_eq!(file.kind, PackageKind::Dmg);
            assert_eq!(file.name, "FerroSchem_0.2.0_macos-arm64.dmg");
        }
        other => return Err(format!("expected an offer, got {other:?}")),
    }
    assert!(matches!(
        evaluate(manifest.clone(), &config("0.2.0", mac_app())),
        CheckOutcome::UpToDate { .. }
    ));
    // A copy that cannot update itself still hears of the release.
    let dev = Installation::Manual {
        reason: "dev build".to_owned(),
    };
    match evaluate(manifest, &config("0.1.0", dev)) {
        CheckOutcome::Available(offer) => {
            assert_eq!(offer.manual_reason.as_deref(), Some("dev build"));
        }
        other => return Err(format!("expected an offer, got {other:?}")),
    }
    Ok(())
}

#[test]
fn hostile_manifests_are_refused() {
    let with = |file: &str| {
        format!(r#"{{"format":1,"product":"ferroschem","version":"9.0.0","files":[{file}]}}"#)
    };
    let file = |name: &str, url: &str, size: u64| {
        format!(
            r#"{{"name":"{name}","platform":"linux-x64","kind":"deb","url":"{url}","size":{size},"sha256":"{}"}}"#,
            "a".repeat(64)
        )
    };
    let ok = "https://example.org/a.deb";
    for bad in [
        with(&file("../evil.deb", ok, 10)),
        with(&file("a.deb", "http://example.org/a.deb", 10)),
        with(&file("a.deb", "file:///etc/passwd", 10)),
        with(&file("a.deb", ok, 0)),
        with(&file("a.deb", ok, u64::MAX)),
    ] {
        assert!(Manifest::parse(bad.as_bytes(), PRODUCT).is_err(), "{bad}");
    }
    let other_product = r#"{"format":1,"product":"other","version":"9.0.0"}"#;
    assert!(Manifest::parse(other_product.as_bytes(), PRODUCT).is_err());
    let newer_format = r#"{"format":2,"product":"ferroschem","version":"9.0.0"}"#;
    assert!(Manifest::parse(newer_format.as_bytes(), PRODUCT).is_err());
    // A local test server may use plain http.
    let local = with(&file("a.deb", "http://127.0.0.1:8000/a.deb", 10));
    assert!(Manifest::parse(local.as_bytes(), PRODUCT).is_ok());
}

#[test]
fn installation_is_detected_from_where_the_program_runs() {
    let files = [
        "/opt/fs/NOTICE",
        "/opt/fs/LICENSE",
        "/home/a/Apps/FerroSchem.AppImage",
    ];
    let is_file = |p: &Path| files.iter().any(|f| Path::new(f) == p);
    let env = |os: &str| DetectEnv {
        os: os.to_owned(),
        appimage: None,
        program_dirs: vec![PathBuf::from("C:\\Program Files")],
    };
    let detect = |exe: &str, env: &DetectEnv| Installation::detect(Path::new(exe), env, is_file);

    let mac = env("macos");
    assert_eq!(
        detect(
            "/Applications/FerroSchem.app/Contents/MacOS/ferroschem-desktop",
            &mac
        ),
        Installation::MacApp {
            bundle: PathBuf::from("/Applications/FerroSchem.app")
        }
    );
    for exe in [
        "/Volumes/FerroSchem/FerroSchem.app/Contents/MacOS/ferroschem-desktop",
        "/private/var/folders/x/AppTranslocation/1/d/FerroSchem.app/Contents/MacOS/ferroschem-desktop",
        "/Users/a/src/ferroschem/target/release/ferroschem-desktop",
    ] {
        assert!(
            matches!(detect(exe, &mac), Installation::Manual { .. }),
            "{exe}"
        );
    }
    assert_eq!(
        detect("/opt/fs/ferroschem-desktop", &env("linux")),
        Installation::Portable {
            dir: PathBuf::from("/opt/fs"),
            exe_name: "ferroschem-desktop".to_owned()
        }
    );
    let appimage = DetectEnv {
        appimage: Some(PathBuf::from("/home/a/Apps/FerroSchem.AppImage")),
        ..env("linux")
    };
    assert_eq!(
        detect("/tmp/.mount_Ferro/usr/bin/ferroschem-desktop", &appimage),
        Installation::AppImage {
            file: PathBuf::from("/home/a/Apps/FerroSchem.AppImage")
        }
    );
    assert_eq!(
        detect("/usr/bin/ferroschem-desktop", &env("linux")),
        Installation::Deb
    );
    // A program folder matches however Windows spells the path (this bug
    // made installed copies look unknown on Windows).
    for exe in [
        "C:\\Program Files\\FerroSchem\\ferroschem-desktop.exe",
        "\\\\?\\C:\\Program Files\\FerroSchem\\ferroschem-desktop.exe",
        "c:\\program files\\FerroSchem\\ferroschem-desktop.exe",
    ] {
        assert!(
            matches!(
                detect(exe, &env("windows")),
                Installation::WindowsMsi { .. }
            ),
            "{exe}"
        );
    }
    assert!(matches!(
        detect("C:\\Program Files Extra\\x.exe", &env("windows")),
        Installation::Manual { .. }
    ));
}

/// Serve `body` once over plain HTTP on this computer.
fn serve_once(body: Vec<u8>) -> Result<String, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    Ok(format!("http://{addr}/file"))
}

#[test]
fn a_download_is_kept_only_when_it_matches_the_signed_list() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let manifest = Manifest::parse(MANIFEST, PRODUCT)?;
    let mut file = manifest
        .file_for("macos-arm64", PackageKind::Dmg)
        .cloned()
        .ok_or("fixture has no dmg")?;
    let cfg = config("0.1.0", mac_app());
    let cancel = AtomicBool::new(false);

    // Same size, other bytes: refused, and nothing is left behind.
    file.url = serve_once(b"bad app".to_vec())?;
    let refused = download(&cfg, &file, dir.path(), &|_, _| {}, &cancel);
    assert!(refused.is_err());
    assert!(!dir.path().join(&file.name).exists());
    assert!(!dir.path().join(format!("{}.part", file.name)).exists());

    file.url = serve_once(b"new app".to_vec())?;
    let got = download(&cfg, &file, dir.path(), &|_, _| {}, &cancel)?;
    assert_eq!(
        std::fs::read(&got.path).map_err(|e| e.to_string())?,
        b"new app"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_portable_folder_is_replaced_and_keeps_the_users_files() -> Result<(), String> {
    use std::process::Command;
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let write = |p: PathBuf, text: &str| -> Result<(), String> {
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, text).map_err(|e| e.to_string())
    };
    let install = root.path().join("FerroSchem");
    for (name, text) in [
        ("ferroschem-desktop", "old"),
        ("NOTICE", "n"),
        ("LICENSE", "l"),
        ("my-notes.txt", "mine"),
    ] {
        write(install.join(name), text)?;
    }
    let new = root.path().join("build/FerroSchem_0.2.0_linux-x64");
    for (name, text) in [
        ("ferroschem-desktop", "new"),
        ("NOTICE", "n2"),
        ("LICENSE", "l"),
    ] {
        write(new.join(name), text)?;
    }
    let archive = root.path().join("new.tar.gz");
    let made = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(root.path().join("build"))
        .arg("FerroSchem_0.2.0_linux-x64")
        .status()
        .map_err(|e| e.to_string())?;
    assert!(made.success());

    let installation = Installation::Portable {
        dir: install.clone(),
        exe_name: "ferroschem-desktop".to_owned(),
    };
    let downloaded = Downloaded {
        path: archive,
        file: ManifestFile {
            name: "FerroSchem_0.2.0_linux-x64.tar.gz".to_owned(),
            platform: "linux-x64".to_owned(),
            kind: PackageKind::TarGz,
            url: String::new(),
            size: 1,
            sha256: String::new(),
        },
    };
    let prepared = prepare(&installation, &downloaded)?;
    // Until the swap, the running copy is untouched.
    let read = |name: &str| std::fs::read_to_string(install.join(name)).unwrap_or_default();
    assert_eq!(read("ferroschem-desktop"), "old");
    let Prepared::Portable { dir, staged, .. } = &prepared else {
        return Err(format!("expected a portable update, got {prepared:?}"));
    };
    let old = apply::swap_portable_for_test(dir, staged)?;
    assert_eq!(read("ferroschem-desktop"), "new");
    assert_eq!(read("NOTICE"), "n2");
    assert_eq!(read("my-notes.txt"), "mine");
    assert_eq!(
        std::fs::read_to_string(old.join("ferroschem-desktop")).unwrap_or_default(),
        "old"
    );
    cleanup_leftovers(
        &installation,
        &root.path().join("downloads"),
        &Version::new(0, 2, 0),
    );
    assert!(!old.exists());
    Ok(())
}
