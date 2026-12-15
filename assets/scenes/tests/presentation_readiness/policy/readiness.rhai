// This Twin runs without its probe datasets; everything else on screen is
// required.
fn presentation_requirement(ctx) {
    if ctx.kind == "dataset" && ctx.detail.contains("probe") {
        "optional"
    } else {
        "required"
    }
}
