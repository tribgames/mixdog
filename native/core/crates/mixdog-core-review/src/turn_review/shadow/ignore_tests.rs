use super::gitignore_blobs_in_tree_listing;

#[test]
fn tree_listing_yields_only_gitignore_blobs_root_and_nested() {
    let mut listing = Vec::new();
    for entry in [
        b"100644 blob aaa\t.gitignore".as_slice(),
        b"100644 blob bbb\tsub/deep/.gitignore",
        b"100644 blob ccc\tsrc/main.rs",
        b"100644 blob ddd\tnot.gitignore",
        b"040000 tree eee\tdir/.gitignore",
        b"160000 commit fff\tmodule/.gitignore",
        b"100644 blob ggg\tbad/\xff/.gitignore",
        b"no tab here .gitignore",
        b"100644 blob\tshort/.gitignore",
    ] {
        listing.extend_from_slice(entry);
        listing.push(0);
    }

    assert_eq!(gitignore_blobs_in_tree_listing(&listing), [(".gitignore".to_owned(), "aaa".to_owned()), ("sub/deep/.gitignore".to_owned(), "bbb".to_owned())]);
    assert!(gitignore_blobs_in_tree_listing(b"").is_empty());
}
