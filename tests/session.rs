use std::{fs, process::Command};


#[test]
fn test_replay_session_publishes_empty_playlist_and_refuses_reuse() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("empty.sigmf-meta"), r#"{"global":{"core:datatype":"ci8","core:sample_rate":10000000},"captures":[{"core:sample_start":0,"core:frequency":145000000}]}"#).unwrap();
    fs::write(dir.path().join("empty.sigmf-data"), [0; 65536]).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_omniband"));
    cmd.current_dir(dir.path())
        .env("PATH", "")
        .env("RUST_LOG", "info")
        .args([
            "replay",
            "empty.sigmf-meta",
            "--speech",
            "--output-dir",
            "session",
        ]);
    assert!(cmd.output().unwrap().status.success());
    let root = dir.path().join("session");
    assert!(root.join("all").is_dir() && root.join("speech").is_dir());
    assert_eq!(
        fs::read_to_string(root.join("speech.m3u")).unwrap(),
        "#EXTM3U\n"
    );
    assert!(
        fs::read_to_string(root.join("scan.log"))
            .unwrap()
            .contains("selected=0 total=0")
    );
    assert!(!cmd.output().unwrap().status.success());
}
