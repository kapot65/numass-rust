#![cfg(not(target_arch = "wasm32"))]

use numass_processing::storage::FSRepr;

#[tokio::test]
async fn direct_listing_accepts_absolute_paths() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("local.df");
    std::fs::write(&file, []).unwrap();
    let result = numass_viewer_api::list(root.path().to_owned()).await;
    let Ok(FSRepr::Directory { path, children, .. }) = &result else {
        panic!("expected a local directory: {result:?}");
    };
    assert_eq!(path, root.path());
    assert_eq!(children[0].as_ref().unwrap().to_filename(), file);
    assert!(numass_viewer_api::list(file.join("absent")).await.is_err());
}
