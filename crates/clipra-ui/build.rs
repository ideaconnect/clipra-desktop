use slint_build::DefaultTranslationContext;

fn main() {
    // English is the source; `lang/<locale>/LC_MESSAGES/clipra-ui.po` are bundled and the
    // language follows the system (spec section 23). Strings carry no context, so one English
    // string has one translation everywhere.
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_bundled_translations("lang")
        .with_default_translation_context(DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("compile the Slint UI");
}
