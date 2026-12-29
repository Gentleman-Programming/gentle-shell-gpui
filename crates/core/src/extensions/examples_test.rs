//! The example extensions in `docs/extensions/examples/` stay packages the
//! app accepts: each manifest parses and its folder carries its id.

use super::{Manifest, validate_folder};

const EXAMPLES: [(&str, &str); 3] = [
    (
        "hello",
        include_str!("../../../../docs/extensions/examples/hello/extension.json"),
    ),
    (
        "water",
        include_str!("../../../../docs/extensions/examples/water/extension.json"),
    ),
    (
        "runaway",
        include_str!("../../../../docs/extensions/examples/runaway/extension.json"),
    ),
];

#[test]
fn every_example_manifest_is_valid_and_named_after_its_folder() {
    for (folder, source) in EXAMPLES {
        let manifest =
            Manifest::parse(source).unwrap_or_else(|errors| panic!("{folder}: {errors:?}"));
        assert_eq!(validate_folder(folder, &manifest), Ok(()), "{folder}");
    }
}
