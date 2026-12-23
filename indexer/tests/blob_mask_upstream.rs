//! LEARN-1 (plan.md Design update 2): our copy of the stock blob mask (src/blob.rs MASK) must not
//! drift from sui-checkpoint-blob-indexer at the pinned sui rev. Offline: compares against a
//! vendored copy of the upstream block, no network and no checkout at test time.

const CARGO_TOML: &str = include_str!("../Cargo.toml");
const BLOB_RS: &str = include_str!("../src/blob.rs");
const UPSTREAM: &str = include_str!("fixtures/upstream_checkpoint_blob_mask.rs.txt");

/// The 40-hex rev after `rev` in `text`.
fn rev_after(text: &str, marker: &str) -> Option<String> {
    let rest = &text[text.find(marker)? + marker.len()..];
    let rev: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
    (rev.len() == 40).then_some(rev)
}

/// Text from `FieldMask::from_paths([` to the closing `.into()` after `static MASK`, without
/// whitespace and the `sui_rpc::field::` qualifier.
fn mask_paths(src: &str) -> String {
    let from = src.find("static MASK").expect("no static MASK");
    let src = &src[from..];
    let start = src
        .find("FieldMask::from_paths([")
        .expect("no FieldMask::from_paths([");
    let end = start
        + src[start..]
            .find(".into()")
            .expect("no .into() after the mask");
    src[start..end + ".into()".len()]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .replace("sui_rpc::field::", "")
}

#[test]
fn vendored_mask_is_from_the_pinned_sui_rev() {
    let pinned = CARGO_TOML
        .lines()
        .find(|l| l.trim_start().starts_with("sui-indexer-alt-framework"))
        .and_then(|l| rev_after(l, "rev = \""))
        .expect("indexer/Cargo.toml has no sui-indexer-alt-framework rev");
    let header = UPSTREAM.lines().next().unwrap_or_default();
    let vendored = rev_after(header, " rev ").expect("fixture header has no rev");
    assert_eq!(
        pinned, vendored,
        "Cargo.toml pins sui {pinned} but the vendored mask is from {vendored}: re-vendor the block \
         (command in the fixture header's second line), diff it against indexer/src/blob.rs MASK, \
         update the header"
    );
}

#[test]
fn blob_mask_equals_stock_at_the_pinned_rev() {
    assert_eq!(
        mask_paths(BLOB_RS),
        mask_paths(UPSTREAM),
        "indexer/src/blob.rs MASK differs from stock at the pinned rev: copy the paths from \
         tests/fixtures/upstream_checkpoint_blob_mask.rs.txt into blob.rs in the same order. \
         Order matters: it changes the stored bytes."
    );
}
