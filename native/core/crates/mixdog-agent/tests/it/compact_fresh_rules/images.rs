//! Images.

use super::*;

#[test]
fn the_note_for_a_resized_image_gives_both_sizes_and_the_factor_to_map_coordinates_back() {
    let note = superseding_metadata_text(ImageSize { width: 3000, height: 2000 }, ImageSize { width: 1500, height: 1000 });
    assert!(note.starts_with("[Image: 3000x2000, displayed at 1500x1000. Multiply coordinates by 2.00 to map to the original image.]"), "{note}");
    assert!(note.ends_with("These display dimensions supersede any earlier display-size annotation for the following image."));
}

#[tokio::test]
async fn a_small_image_is_kept_whatever_the_decoder_says_of_it_and_never_replaced_by_text() {
    let good = vec![1u8, 2, 3, 4, 5, 6];
    let compactor = ToolImageCompactor::new(Arc::new(Decodes { good: good.clone(), machine_down: false }));
    let ok = STANDARD.encode(&good);
    let broken = STANDARD.encode([9u8, 9, 9]);
    let outcome = |data: &str, mime: &str| {
        let compactor = &compactor;
        let (data, mime) = (data.to_owned(), mime.to_owned());
        async move { compactor.compact(&data, &mime, None).await }
    };
    assert!(matches!(outcome(&ok, "image/png").await, ImageOutcome::Keep));
    assert!(matches!(outcome(&ok, "image/png; charset=binary").await, ImageOutcome::Keep), "parameters are not part of the type");
    assert!(matches!(outcome(&ok, "").await, ImageOutcome::Keep), "a missing type reads as png");
    // The attachment store judges the picture and a send names a refused one; the compactor drops nothing.
    assert!(matches!(outcome(&broken, "image/jpeg").await, ImageOutcome::Keep));
    assert!(matches!(outcome(&ok, "IMAGE/SVG+XML").await, ImageOutcome::Keep));
    assert!(matches!(outcome("", "image/png").await, ImageOutcome::Keep), "nothing to judge");
    let down = ToolImageCompactor::new(Arc::new(Decodes { good, machine_down: true }));
    assert!(matches!(down.compact(&broken, "image/png", None).await, ImageOutcome::Keep), "a machine failure says nothing of the image: it stays for a retry");
}
