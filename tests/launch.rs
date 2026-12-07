use oxide_launcher::*;
use std::path::Path;

#[test]
fn offline_uuid_matches_vanilla() {
    // Known vanilla offline UUID for "Notch"
    assert_eq!(offline_uuid("Notch"), "b50ad385-829d-3141-a216-7e7d7539ba7f");
}

#[test]
fn builds_modern_and_legacy_args() {
    let dir = std::env::temp_dir().join("oxide-test");
    let vdir = dir.join("versions/t");
    std::fs::create_dir_all(&vdir).unwrap();
    std::fs::write(vdir.join("t.json"), r#"{
      "id":"t","mainClass":"net.minecraft.client.main.Main","type":"release",
      "assetIndex":{"id":"12","url":"x"},
      "downloads":{"client":{"url":"x","sha1":"a","size":1}},
      "libraries":[
        {"name":"a:b:1","downloads":{"artifact":{"path":"a/b/1/b-1.jar","url":"x"}}},
        {"name":"win:only:1","downloads":{"artifact":{"path":"w/w.jar","url":"x"}},"rules":[{"action":"allow","os":{"name":"windows"}}]}
      ],
      "arguments":{
        "jvm":["-Djava.library.path=${natives_directory}","-cp","${classpath}"],
        "game":["--username","${auth_player_name}","--uuid","${auth_uuid}",
                {"rules":[{"action":"allow","features":{"has_custom_resolution":true}}],"value":["--width","${resolution_width}"]}]
      }}"#).unwrap();
    let o = LaunchOptions { username: "Notch".into(), platform: Platform::android(), resolution: Some((854, 480)), ..Default::default() };
    let s = build_launch(&dir, "t", &o).unwrap();
    let j = s.args.join(" ");
    assert!(j.contains("a/b/1/b-1.jar"));
    assert!(!j.contains("w/w.jar"), "windows-only lib must be excluded on android");
    assert!(j.contains("--width 854"));
    assert!(j.contains("b50ad385-829d-3141-a216-7e7d7539ba7f"));
    assert!(s.args.contains(&"net.minecraft.client.main.Main".to_string()));
    let _ = Path::new(".");
}
