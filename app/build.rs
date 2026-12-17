fn main() {
    // Only the glyphs the UI can show are stored, pre-rendered at the sizes it uses.
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent".into())
            .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer),
    )
    .expect("compile the Moondash UI");
}
