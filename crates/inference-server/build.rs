fn main() {
    topcoat::tailwind::BuildConfig::new()
        .input("styles.css")
        .render()
        .unwrap();
    // Feather is the only icon set the UI uses. The staged JSON is what
    // `topcoat::icon::iconify::include!` compiles into `IconData` constants.
    topcoat::icon::iconify::BuildConfig::new()
        .icon_set("feather")
        .stage()
        .unwrap();
}
